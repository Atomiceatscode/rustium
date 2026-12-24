//! Which faces of a family fit a style best (CSS Fonts 4 §5.2).

use rustium_css::fonts::Slant;

/// What a style asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wish {
    pub weight: f32,
    /// A percentage.
    pub stretch: f32,
    pub slant: Slant,
}

/// What a face offers; what is not given is the usual.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Offer {
    pub weight: Option<(f32, f32)>,
    pub stretch: Option<(f32, f32)>,
    pub slant: Option<Slant>,
}

/// Orders the faces of a family by how badly they fit.
pub fn face_distance(want: &Wish, have: &Offer) -> [u32; 3] {
    let whole = |d: f32| (d * 1000.0) as u32;
    [
        whole(stretch_distance(want.stretch, have.stretch.unwrap_or((100.0, 100.0)))),
        whole(slant_distance(want.slant, have.slant.unwrap_or(Slant::Oblique(0.0, 0.0)))),
        whole(weight_distance(want.weight, have.weight.unwrap_or((400.0, 400.0)))),
    ]
}

/// A distance that is larger than those on the preferred side.
const FAR: f32 = 10_000.0;

fn stretch_distance(want: f32, (lo, hi): (f32, f32)) -> f32 {
    let narrow_first = want <= 100.0;
    match () {
        _ if lo > want => lo.min(FAR) - want + if narrow_first { FAR } else { 0.0 },
        _ if hi < want => want.min(FAR) - hi + if narrow_first { 0.0 } else { FAR },
        _ => 0.0,
    }
}

fn weight_distance(want: f32, (lo, hi): (f32, f32)) -> f32 {
    let middle = (400.0..=500.0).contains(&want);
    match () {
        _ if lo > want && middle && lo <= 500.0 => lo - want,
        _ if lo > want && middle => 2.0 * FAR + lo - want,
        _ if lo > want => lo - want + if want < 400.0 { FAR } else { 0.0 },
        _ if hi < want => want - hi + if want < 400.0 { 0.0 } else { FAR },
        _ => 0.0,
    }
}

fn slant_distance(want: Slant, have: Slant) -> f32 {
    let (a, italic) = match want {
        Slant::Italic => (14.0, true),
        Slant::Oblique(a, _) => (a, false),
    };
    let Slant::Oblique(mut lo, mut hi) = have else { return if italic { 0.0 } else { FAR } };
    if a < 0.0 {
        (lo, hi) = (-hi, -lo);
    }
    let a = a.abs();
    let d = match () {
        _ if lo <= a && hi >= a => 0.0,
        _ if a >= 11.0 && lo > a => lo - a,
        _ if a >= 11.0 => 200.0 + a - hi,
        _ if hi > 0.0 && hi < a => a - hi,
        _ if lo > a => 200.0 + lo - a,
        _ => 400.0 + a - hi,
    };
    if italic { d + 1.0 } else { d }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights() {
        let best = |want: f32, have: &[f32]| *have.iter().min_by(|a, b| weight_distance(want, (**a, **a)).total_cmp(&weight_distance(want, (**b, **b)))).unwrap();
        assert_eq!(best(400.0, &[300.0, 500.0, 700.0]), 500.0);
        assert_eq!(best(400.0, &[300.0, 700.0]), 300.0);
        assert_eq!(best(500.0, &[400.0, 600.0]), 400.0);
        assert_eq!(best(700.0, &[400.0, 600.0]), 600.0);
        assert_eq!(best(600.0, &[400.0, 900.0]), 900.0);
        assert_eq!(best(300.0, &[100.0, 400.0]), 100.0);
        assert_eq!(weight_distance(650.0, (100.0, 900.0)), 0.0);
    }

    #[test]
    fn slants() {
        let o = Slant::Oblique;
        let sorted = |want, l: &[Slant]| l.windows(2).all(|w| slant_distance(want, w[0]) < slant_distance(want, w[1]));
        assert!(sorted(Slant::Italic, &[Slant::Italic, o(20.0, 20.0), o(30.0, 60.0), o(5.0, 10.0), o(0.0, 0.0), o(-60.0, -30.0)]));
        assert!(sorted(o(10.0, 10.0), &[o(10.0, 10.0), o(5.0, 5.0), o(15.0, 20.0), o(0.0, 0.0), o(-50.0, -20.0), Slant::Italic]));
        assert!(sorted(o(-20.0, -20.0), &[o(-20.0, -20.0), o(-60.0, -40.0), o(-10.0, -10.0), o(0.0, 0.0), o(30.0, 60.0)]));
    }
}
