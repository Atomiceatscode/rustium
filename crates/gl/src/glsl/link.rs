//! Whether two shaders go together.

use super::{Limits, Outer, Shader, Storage};

/// Packs variables into rows of four numbers as GLSL ES 1.00 says in its
/// appendix A.7, and tells whether they fit.
fn packs<'a>(list: impl Iterator<Item = &'a Outer>, rows: usize) -> bool {
    let mut all = Vec::new();
    for v in list {
        let mut flat = Vec::new();
        v.ty.flat(&mut flat);
        for t in flat {
            let n = t.array.unwrap_or(1) as usize;
            // Those of two columns take whole rows, as the appendix has it.
            all.push((if t.is_matrix() && t.rows == 2 { 4 } else { t.rows as usize }, t.columns as usize * n));
        }
    }
    all.sort_by(|a, b| b.cmp(a));
    let total: usize = all.iter().map(|v| v.1).sum();
    if total > rows * 4 {
        return false;
    }
    let mut used = vec![[false; 4]; rows];
    for (wide, high) in all {
        // The first place where a column of rows is free, trying the right
        // side for pairs last, and the tightest column for single numbers.
        let starts: Vec<usize> = match wide {
            4 | 3 => vec![0],
            2 => vec![0, 2],
            _ => vec![0, 1, 2, 3],
        };
        let fits = |used: &[[bool; 4]], c: usize| {
            let mut run = 0;
            for r in 0..rows {
                run = if used[r][c..c + wide].iter().any(|u| *u) { 0 } else { run + 1 };
                if run == high {
                    return Some(r + 1 - high);
                }
            }
            None
        };
        let room = |c: usize| used.iter().filter(|r| !r[c]).count();
        let mut found: Vec<_> = starts.iter().filter_map(|&c| Some((if wide == 1 { room(c) } else { c }, c, fits(&used, c)?))).collect();
        found.sort();
        let Some(&(_, c, r)) = found.first() else { return false };
        used[r..r + high].iter_mut().for_each(|u| u[c..c + wide].fill(true));
    }
    true
}

pub fn link(v: &Shader, f: &Shader, limits: &Limits, bound: &[(String, u32)]) -> Result<(), String> {
    let say = |s: String| Err(s);
    if v.three != f.three {
        return say("Versions of linked shaders have to match.".into());
    }
    if v.views != f.views && f.own.contains(&"gl_ViewID_OVR") {
        return say("The number of views does not match.".into());
    }
    let outer = |s: &Shader, st: Storage| -> Vec<Outer> { s.outer.iter().filter(|o| o.storage == st).cloned().collect() };
    let (outs, ins) = (outer(v, Storage::Out), outer(f, Storage::In));
    for i in &ins {
        let Some(o) = outs.iter().find(|o| o.name == i.name) else {
            if i.used {
                return say(format!("Fragment varying {} does not match any vertex varying", i.name));
            }
            continue;
        };
        if !o.ty.alike(&i.ty, false) {
            return say(format!("Types of varying '{}' differ between VERTEX and FRAGMENT shaders.", i.name));
        }
        if o.flat != i.flat {
            return say(format!("Interpolation types of varying '{}' differ between VERTEX and FRAGMENT shaders.", i.name));
        }
        if !v.three && o.invariant != i.invariant {
            return say(format!("Invariance of varying '{}' differs between VERTEX and FRAGMENT shaders.", i.name));
        }
    }
    if !v.three {
        let has = |s: &Shader, n: &str| s.invariant.iter().any(|x| x == n);
        for (a, b) in [("gl_FragCoord", "gl_Position"), ("gl_PointCoord", "gl_PointSize")] {
            if has(f, a) && !has(v, b) {
                return say(format!("{b} can only be declared invariant if and only if {a} is declared invariant."));
            }
        }
    }
    if !packs(outs.iter().filter(|o| ins.iter().any(|i| i.used && i.name == o.name)), limits.varyings.max(0) as usize) {
        return say("Varyings do not fit into the available registers.".into());
    }

    let (vu, fu) = (outer(v, Storage::Uniform), outer(f, Storage::Uniform));
    for a in &vu {
        let Some(b) = fu.iter().find(|b| b.name == a.name) else { continue };
        if !(a.used && b.used) {
            continue;
        }
        if !a.ty.alike(&b.ty, false) {
            return say(format!("Types of uniform '{}' differ between VERTEX and FRAGMENT shaders.", a.name));
        }
        if !a.ty.alike(&b.ty, true) {
            return say(format!("Precisions of uniform '{}' differ between VERTEX and FRAGMENT shaders.", a.name));
        }
    }
    for (l, s, max) in [(&vu, "vertex", limits.vertex_uniforms), (&fu, "fragment", limits.fragment_uniforms)] {
        if !packs(l.iter().filter(|u| u.used && !u.ty.has_sampler()), max.max(0) as usize) {
            return say(format!("Static {s} uniforms do not fit into the available registers."));
        }
    }
    for a in &v.blocks {
        // Fields without the name of an instance are seen like other uniforms.
        if a.instance.is_none() && a.fields.iter().any(|x| fu.iter().any(|u| u.name == x.0)) {
            return say(format!("Name conflicts between a uniform block '{}' and a uniform.", a.name));
        }
        let Some(b) = f.blocks.iter().find(|b| b.name == a.name) else { continue };
        let fields = a.fields.len() == b.fields.len() && a.fields.iter().zip(&b.fields).all(|(x, y)| x.0 == y.0 && x.2 == y.2 && x.1.alike(&y.1, true));
        if !fields || a.array != b.array || a.layout != b.layout || a.instance.is_some() != b.instance.is_some() {
            return say(format!("Interface block '{}' differs between VERTEX and FRAGMENT shaders.", a.name));
        }
    }
    for b in &f.blocks {
        if b.instance.is_none() && b.fields.iter().any(|x| vu.iter().any(|u| u.name == x.0)) {
            return say(format!("Name conflicts between a uniform block '{}' and a uniform.", b.name));
        }
    }

    let given = outer(v, Storage::In);
    let max = limits.attributes.max(0) as u32;
    let mut taken = vec![false; max as usize];
    let mut open = Vec::new();
    for a in given.iter().filter(|a| a.used || a.location.is_some()) {
        let place = a.location.or_else(|| bound.iter().find(|b| b.0 == a.name).map(|b| b.1));
        let n = a.ty.slots();
        let Some(p) = place else {
            open.push(n);
            continue;
        };
        if p + n > max {
            return say(format!("Too many attributes ({})", a.name));
        }
        for t in &mut taken[p as usize..(p + n) as usize] {
            if std::mem::replace(t, true) {
                return say(format!("Attribute '{}' aliases another attribute", a.name));
            }
        }
    }
    open.sort_by(|a, b| b.cmp(a));
    for n in open {
        let Some(p) = (0..(max + 1).saturating_sub(n)).find(|&p| taken[p as usize..(p + n) as usize].iter().all(|t| !t)) else { return say("Too many attributes".into()) };
        taken[p as usize..(p + n) as usize].fill(true);
    }
    Ok(())
}
