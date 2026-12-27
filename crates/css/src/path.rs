//! Path data as a list of commands (SVG 2 §9.3).

use crate::cssom::num;

/// A command letter with its arguments.
pub type Segment = (char, Vec<f32>);

fn arguments(kind: char) -> usize {
    match kind.to_ascii_uppercase() {
        'M' | 'L' | 'T' => 2,
        'H' | 'V' => 1,
        'C' => 6,
        'S' | 'Q' => 4,
        'A' => 7,
        _ => 0,
    }
}

struct Scanner<'a>(&'a [u8]);

impl Scanner<'_> {
    fn space(&mut self) {
        while let [b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b',', rest @ ..] = self.0 {
            self.0 = rest;
        }
    }
    fn flag(&mut self) -> Option<f32> {
        self.space();
        let [c @ (b'0' | b'1'), rest @ ..] = self.0 else { return None };
        self.0 = rest;
        Some((c - b'0') as f32)
    }
    fn number(&mut self) -> Option<f32> {
        self.space();
        let s = self.0;
        let digits = |mut i: usize| {
            while s.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            i
        };
        let mut i = digits(matches!(s.first(), Some(b'+' | b'-')) as usize);
        // A point has digits after it.
        if s.get(i) == Some(&b'.') {
            let end = digits(i + 1);
            if end == i + 1 {
                return None;
            }
            i = end;
        }
        if matches!(s.get(i), Some(b'e' | b'E')) {
            let from = i + 1 + matches!(s.get(i + 1), Some(b'+' | b'-')) as usize;
            let end = digits(from);
            if end > from {
                i = end;
            }
        }
        let v = std::str::from_utf8(&s[..i]).ok()?.parse().ok()?;
        self.0 = &s[i..];
        Some(v)
    }
}

/// The commands up to the first error.
pub fn parse(d: &str) -> Vec<Segment> {
    scan(d).0
}

/// Whether all of the data is understood.
pub fn is_whole(d: &str) -> bool {
    scan(d).1
}

fn scan(d: &str) -> (Vec<Segment>, bool) {
    let mut s = Scanner(d.as_bytes());
    let mut out: Vec<Segment> = Vec::new();
    loop {
        s.space();
        let Some(&c) = s.0.first() else { return (out, true) };
        let kind = match (c.is_ascii_alphabetic(), out.last()) {
            (true, _) => {
                s.0 = &s.0[1..];
                c as char
            }
            (false, Some(('M', _))) => 'L',
            (false, Some(('m', _))) => 'l',
            (false, Some((k, _))) if arguments(*k) > 0 => *k,
            _ => return (out, false),
        };
        let known = "MmLlHhVvCcSsQqTtAaZz".contains(kind);
        if !known || out.is_empty() && !matches!(kind, 'M' | 'm') {
            return (out, false);
        }
        let is_flag = |i: usize| matches!(kind, 'A' | 'a') && matches!(i, 3 | 4);
        let args = (0..arguments(kind)).map(|i| if is_flag(i) { s.flag() } else { s.number() }).collect();
        match args {
            Some(a) => out.push((kind, a)),
            None => return (out, false),
        }
    }
}

/// The same path without relative commands.
pub fn absolute(path: &[Segment]) -> Vec<Segment> {
    let (mut cur, mut start) = ((0.0, 0.0), (0.0, 0.0));
    let one = |(kind, args): &Segment| {
        let upper = kind.to_ascii_uppercase();
        let base = if kind.is_ascii_lowercase() { cur } else { (0.0, 0.0) };
        let mut a = args.clone();
        match upper {
            'H' => a[0] += base.0,
            'V' => a[0] += base.1,
            'A' => (a[5], a[6]) = (a[5] + base.0, a[6] + base.1),
            _ => a.chunks_exact_mut(2).for_each(|p| (p[0], p[1]) = (p[0] + base.0, p[1] + base.1)),
        }
        cur = match upper {
            'H' => (a[0], cur.1),
            'V' => (cur.0, a[0]),
            'Z' => start,
            _ => (a[a.len() - 2], a[a.len() - 1]),
        };
        if upper == 'M' {
            start = cur;
        }
        (upper, a)
    };
    path.iter().map(one).collect()
}

pub fn text(path: &[Segment]) -> String {
    let mut out = String::new();
    for (kind, args) in path {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push(if *kind == 'z' { 'Z' } else { *kind });
        for a in args {
            out.push(' ');
            out.push_str(&num(*a));
        }
    }
    out
}

/// Mixes path data that has the same commands in the same order.
pub fn blend(a: &str, b: &str, x: f32, y: f32) -> Option<String> {
    let (a, b) = (parse(a), parse(b));
    let same = a.len() == b.len() && a.iter().zip(&b).all(|(p, q)| p.0.eq_ignore_ascii_case(&q.0));
    if !same {
        return None;
    }
    let one = |(p, q): (&Segment, &Segment)| {
        let mut v: Vec<f32> = p.1.iter().zip(&q.1).map(|(p, q)| ((p * x + q * y) as f64 * 1e4).round() as f32 / 1e4).collect();
        if p.0 == 'A' {
            v[3..5].iter_mut().for_each(|f| *f = (*f > 0.0) as u8 as f32);
        }
        (p.0, v)
    };
    Some(text(&absolute(&a).iter().zip(&absolute(&b)).map(one).collect::<Vec<_>>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(text(&parse("M1 2 3 4l.5.5-1e1,2z X")), "M 1 2 L 3 4 l 0.5 0.5 l -10 2 Z");
        assert_eq!(text(&absolute(&parse("m1 2 3 4h1a1 1 0 01 5 5zm1 1"))), "M 1 2 L 4 6 H 5 A 1 1 0 0 1 10 11 Z M 2 3");
        assert_eq!(blend("M0 0l10 0", "M0 0L20 20", 0.5, 0.5).as_deref(), Some("M 0 0 L 15 10"));
        assert_eq!(blend("M0 0", "M0 0L20 20", 0.5, 0.5), None);
    }
}
