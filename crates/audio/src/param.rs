//! `AudioParam`: a value and what is planned for it.

use crate::Q;

#[derive(Clone, Debug)]
enum What {
    /// Jumps to a value; without one it stays where it is.
    Set(Option<f64>),
    Line(f64),
    Curve(f64),
    /// Comes closer to a value, by a time constant in frames.
    Near(f64, f64),
    /// Follows a list of values for as many frames.
    List(std::sync::Arc<[f32]>, f64),
}
#[derive(Clone, Debug)]
struct Event {
    /// In frames.
    at: f64,
    what: What,
    /// The value when it begins, once that is known.
    from: Option<f64>,
}

/// A plan that a script makes. Times are in seconds.
pub enum Plan {
    Set(f32, f64),
    Line(f32, f64),
    Curve(f32, f64),
    Near(f32, f64, f64),
    List(Vec<f32>, f64, f64),
    Cancel(f64),
    Hold(f64),
}

/// The plan would overlap one that follows a list.
#[derive(Debug, PartialEq)]
pub struct Overlaps;

pub struct Param {
    value: f32,
    usual: f32,
    low: f32,
    high: f32,
    /// One value for each frame, or one for all of a quantum.
    pub fine: bool,
    plan: Vec<Event>,
    /// The nodes that add to it, with the number of their output.
    pub inputs: Vec<(u32, u32)>,
}

/// The values for one quantum.
#[derive(Clone)]
pub enum Values {
    One(f32),
    Each(Box<[f32; Q]>),
}
impl Values {
    #[inline]
    pub fn at(&self, i: usize) -> f32 {
        match self {
            Values::One(v) => *v,
            Values::Each(l) => l[i],
        }
    }
    pub fn steady(&self) -> Option<f32> {
        match self {
            Values::One(v) => Some(*v),
            Values::Each(_) => None,
        }
    }
    pub fn first(&self) -> f32 {
        self.at(0)
    }
}

/// Times that come from frames get back to them exactly.
pub fn frames(seconds: f64, rate: f64) -> f64 {
    let f = seconds * rate;
    // Nothing gets lost with such a rate.
    if rate.fract() == 0.0 && (rate as u64).is_power_of_two() {
        return f;
    }
    let near = f.round();
    if (f - near).abs() < 1e-5 { near } else { f }
}

impl Param {
    pub fn new(usual: f32, low: f32, high: f32, fine: bool) -> Param {
        Param { value: usual, usual, low, high, fine, plan: Vec::new(), inputs: Vec::new() }
    }
    pub fn starting(mut self, value: f32) -> Param {
        self.value = value;
        self
    }
    pub fn value(&self) -> f32 {
        self.value
    }
    /// A script sets the value itself.
    pub fn set(&mut self, v: f32, now: u64, rate: f64) -> Result<(), Overlaps> {
        if self.plan.is_empty() {
            self.value = v;
            return Ok(());
        }
        self.plan(Plan::Set(v, now as f64 / rate), now, rate)?;
        self.value = v;
        Ok(())
    }

    pub fn plan(&mut self, p: Plan, now: u64, rate: f64) -> Result<(), Overlaps> {
        let clock = now as f64;
        let time = |t: f64| frames(t, rate).max(clock);
        let (at, what) = match p {
            Plan::Set(v, t) => (time(t), What::Set(Some(v as f64))),
            Plan::Line(v, t) => (time(t), What::Line(v as f64)),
            Plan::Curve(v, t) => (time(t), What::Curve(v as f64)),
            Plan::Near(v, t, tau) => (time(t), What::Near(v as f64, tau * rate)),
            Plan::List(l, t, d) => (time(t), What::List(l.into(), frames(d, rate))),
            Plan::Cancel(t) => {
                let t = time(t);
                self.plan.retain(|e| match &e.what {
                    What::List(_, d) => e.at + d <= t || e.at < t && e.at + d <= t,
                    _ => e.at < t,
                });
                return Ok(());
            }
            Plan::Hold(t) => {
                self.hold(time(t));
                return Ok(());
            }
        };
        let end = if let What::List(_, d) = &what { at + d } else { at };
        for e in &self.plan {
            let ends = if let What::List(_, d) = &e.what { e.at + d } else { e.at };
            let apart = match (&e.what, &what) {
                (What::List(..), What::List(..)) => end <= e.at || at >= ends,
                (What::List(..), _) => at < e.at || at >= ends,
                (_, What::List(..)) => e.at <= at || e.at >= end,
                _ => true,
            };
            if !apart {
                return Err(Overlaps);
            }
        }
        let i = self.plan.partition_point(|e| e.at <= at);
        if matches!(what, What::Line(_) | What::Curve(_)) {
            // It has to start somewhere.
            match self.plan[..i].last() {
                None => {
                    self.insert(0, clock, What::Set(Some(self.value as f64)));
                    return self.add(1, at, what);
                }
                Some(Event { what: What::Near(..), at: t, .. }) => {
                    if *t > clock {
                        self.plan[i - 1].what = What::Set(None);
                        self.forget();
                    } else {
                        let v = self.value_at(clock);
                        self.insert(i, clock, What::Set(Some(v)));
                        return self.add(i + 1, at, what);
                    }
                }
                _ => {}
            }
        }
        self.add(i, at, what)
    }
    fn insert(&mut self, i: usize, at: f64, what: What) {
        self.plan.insert(i, Event { at, what, from: None });
        self.forget();
    }
    fn add(&mut self, i: usize, at: f64, what: What) -> Result<(), Overlaps> {
        self.insert(i, at, what);
        Ok(())
    }
    /// What later events begin with has to be found again. The first knows it.
    fn forget(&mut self) {
        self.plan.iter_mut().skip(1).for_each(|e| e.from = None);
    }
    /// `cancelAndHoldAtTime`
    fn hold(&mut self, t: f64) {
        let i = self.plan.partition_point(|e| e.at <= t);
        let next = self.plan.get(i).map(|e| e.what.clone());
        let v = self.value_at(t);
        match next {
            Some(What::Line(_)) => {
                self.plan.truncate(i);
                self.insert(i, t, What::Line(v));
            }
            Some(What::Curve(_)) => {
                self.plan.truncate(i);
                self.insert(i, t, What::Curve(v));
            }
            _ => {
                self.plan.truncate(i);
                match self.plan.last() {
                    Some(Event { what: What::Near(..), .. }) => self.insert(i, t, What::Set(Some(v))),
                    Some(Event { what: What::List(l, d), at, .. }) if at + d > t => {
                        // The part of the list until then.
                        let (l, d, at) = (l.clone(), *d, *at);
                        let e = &mut self.plan[i - 1];
                        e.what = What::Set(Some(v));
                        e.at = t;
                        e.from = None;
                        if t > at {
                            let n = 1 + ((t - at) / d * (l.len() - 1) as f64).ceil().max(1.0) as usize;
                            // Lines between the points, the last of them cut.
                            let mut part = Vec::new();
                            for k in 0..n - 1 {
                                let x = at + k as f64 * d / (l.len() - 1) as f64;
                                part.push(Event { at: x, what: if k == 0 { What::Set(Some(l[0] as f64)) } else { What::Line(l[k] as f64) }, from: None });
                            }
                            part.push(Event { at: t, what: What::Line(v), from: None });
                            self.plan.splice(i - 1..i, part);
                        }
                        self.forget();
                    }
                    _ => {}
                }
            }
        }
    }

    /// What the value is just before an event.
    fn begins(&mut self, i: usize) -> f64 {
        if let Some(v) = self.plan[i].from {
            return v;
        }
        // From the last one that is known.
        let mut k = i;
        while k > 0 && self.plan[k].from.is_none() {
            k -= 1;
        }
        if self.plan[k].from.is_none() {
            self.plan[k].from = Some(self.value as f64);
        }
        for j in k + 1..=i {
            let v = self.part(j - 1, self.plan[j].at);
            self.plan[j].from = Some(v);
        }
        self.plan[i].from.unwrap_or(0.0)
    }
    /// The value at a time from an event up to the next.
    fn part(&mut self, i: usize, t: f64) -> f64 {
        let begin = match self.plan[i].what {
            What::Near(..) | What::Set(None) => self.begins(i),
            _ => 0.0,
        };
        let e = &self.plan[i];
        let mut t0 = e.at;
        let v0;
        match &e.what {
            What::Set(Some(v)) | What::Line(v) | What::Curve(v) => v0 = *v,
            What::Set(None) => v0 = begin,
            What::Near(v, tau) => return if *tau > 0.0 { v + (begin - v) * (-(t - e.at) / tau).exp() } else { *v },
            What::List(l, d) => {
                let last = l.len() - 1;
                if t < e.at + d {
                    let x = (t - e.at) * last as f64 / d;
                    let k = (x as usize).min(last);
                    let (a, b) = (l[k] as f64, l[(k + 1).min(last)] as f64);
                    return a + (b - a) * (x - k as f64);
                }
                t0 = e.at + d;
                v0 = l[last] as f64;
            }
        }
        match self.plan.get(i + 1) {
            Some(Event { at, what: What::Line(v), .. }) if *at > t0 && t < *at => v0 + (v - v0) * ((t - t0) / (at - t0)),
            Some(Event { at, what: What::Curve(v), .. }) if *at > t0 && t < *at => if v0 == 0.0 || v0 * v < 0.0 { v0 } else { v0 * (v / v0).powf((t - t0) / (at - t0)) },
            Some(Event { at, what: What::Line(v) | What::Curve(v), .. }) if t >= *at => *v,
            _ => v0,
        }
    }
    fn value_at(&mut self, t: f64) -> f64 {
        match self.plan.partition_point(|e| e.at <= t) {
            0 => self.value as f64,
            i => self.part(i - 1, t),
        }
    }

    /// Whether it is the same all through a quantum.
    fn rests(&self, end: f64) -> bool {
        match self.plan.first() {
            None => true,
            Some(e) if e.at >= end => true,
            Some(_) if !self.plan.get(1).is_none_or(|n| n.at >= end && !matches!(n.what, What::Line(_) | What::Curve(_))) => false,
            Some(e) => e.at <= end - Q as f64 && matches!(e.what, What::Set(Some(_)) | What::Line(_) | What::Curve(_)),
        }
    }
    /// The values of a quantum, with what other nodes add.
    pub fn quantum(&mut self, now: u64, added: Option<&[f32; Q]>) -> Values {
        let start = now as f64;
        // What is over is not needed any more, except for the last.
        let past = self.plan.partition_point(|e| e.at <= start);
        if past > 1 {
            self.begins(past - 1);
            self.plan.drain(..past - 1);
        }
        if !self.fine || self.rests(start + Q as f64) {
            let v = self.value_at(start);
            let (usual, low, high) = (self.usual, self.low, self.high);
            let clean = |v: f64, plus: f32| {
                let x = v as f32 + plus;
                if x.is_nan() { usual } else { x }.clamp(low, high)
            };
            self.value = v as f32;
            return match added {
                Some(a) if self.fine => {
                    let mut out = Box::new([0.0; Q]);
                    out.iter_mut().zip(a).for_each(|(o, &a)| *o = clean(v, a));
                    Values::Each(out)
                }
                a => Values::One(clean(v, a.map_or(0.0, |a| a[0]))),
            };
        }
        let mut out = Box::new([0.0; Q]);
        let first = self.value_at(start);
        for (i, o) in out.iter_mut().enumerate() {
            let v = self.value_at(start + i as f64) as f32 + added.map_or(0.0, |a| a[i]);
            *o = if v.is_nan() { self.usual } else { v }.clamp(self.low, self.high);
        }
        if self.plan.first().is_some_and(|e| e.at <= start) {
            // Later events begin with what has been reached.
            self.begins(0);
        }
        self.value = first as f32;
        Values::Each(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: &mut Param, n: usize) -> Vec<f32> {
        (0..n).flat_map(|q| { let v = p.quantum((q * Q) as u64, None); (0..Q).map(|i| v.at(i)).collect::<Vec<_>>() }).collect()
    }
    #[test]
    fn plans() {
        let mut p = Param::new(1.0, f32::MIN, f32::MAX, true);
        p.plan(Plan::Set(0.0, 0.0), 0, 128.0).unwrap();
        p.plan(Plan::Line(2.0, 1.0), 0, 128.0).unwrap();
        p.plan(Plan::Near(0.0, 1.5, 0.25), 0, 128.0).unwrap();
        let v = run(&mut p, 3);
        assert_eq!((v[0], v[64], v[128], v[191]), (0.0, 1.0, 2.0, 2.0));
        assert!((v[192 + 32] - 2.0 * (-1.0f32).exp()).abs() < 1e-5);
        assert_eq!(p.plan(Plan::List(vec![0.0, 1.0], 4.0, 2.0), 384, 128.0), Ok(()));
        assert_eq!(p.plan(Plan::Set(0.0, 5.0), 384, 128.0), Err(Overlaps));
    }
}
