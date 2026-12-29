//! The samples of one quantum, for any number of channels.

use crate::zeros;

pub type Block = Vec<f32>;

/// Without channels nothing is connected, which counts as silence.
#[derive(Clone, Default)]
pub struct Bus(pub Vec<Block>);

/// `channelInterpretation`
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Meaning {
    Speakers,
    Discrete,
}

impl Bus {
    pub fn silent(channels: usize) -> Bus {
        Bus(vec![zeros(); channels])
    }
    pub fn is_silent(&self) -> bool {
        self.0.iter().all(|c| c.iter().all(|&x| x == 0.0))
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// Adds another with as many or fewer channels, or more.
    pub fn add(&mut self, from: &Bus, how: Meaning) {
        let (n, m) = (from.len(), self.len());
        if n == 0 || m == 0 {
            return;
        }
        let to = &mut self.0;
        let f = &from.0;
        let mut put = |t: usize, s: usize, k: f32| to[t].iter_mut().zip(&f[s]).for_each(|(a, b)| *a += b * k);
        const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;
        // From, to, and how much.
        let ways: &[(usize, usize, f32)] = match (how, n, m) {
            (Meaning::Speakers, 1, 2 | 4) => &[(0, 0, 1.0), (0, 1, 1.0)],
            (Meaning::Speakers, 1, 6) => &[(0, 2, 1.0)],
            (Meaning::Speakers, 4, 6) => &[(0, 0, 1.0), (1, 1, 1.0), (2, 4, 1.0), (3, 5, 1.0)],
            (Meaning::Speakers, 2, 1) => &[(0, 0, 0.5), (1, 0, 0.5)],
            (Meaning::Speakers, 4, 1) => &[(0, 0, 0.25), (1, 0, 0.25), (2, 0, 0.25), (3, 0, 0.25)],
            (Meaning::Speakers, 6, 1) => &[(0, 0, HALF), (1, 0, HALF), (2, 0, 1.0), (4, 0, 0.5), (5, 0, 0.5)],
            (Meaning::Speakers, 4, 2) => &[(0, 0, 0.5), (2, 0, 0.5), (1, 1, 0.5), (3, 1, 0.5)],
            (Meaning::Speakers, 6, 2) => &[(0, 0, 1.0), (2, 0, HALF), (4, 0, HALF), (1, 1, 1.0), (2, 1, HALF), (5, 1, HALF)],
            (Meaning::Speakers, 6, 4) => &[(0, 0, 1.0), (2, 0, HALF), (1, 1, 1.0), (2, 1, HALF), (4, 2, 1.0), (5, 3, 1.0)],
            _ => {
                (0..n.min(m)).for_each(|c| put(c, c, 1.0));
                return;
            }
        };
        ways.iter().for_each(|&(s, t, k)| put(t, s, k));
    }
    /// The same with another number of channels.
    pub fn mixed(&self, channels: usize, how: Meaning) -> Bus {
        if channels == self.len() {
            return self.clone();
        }
        let mut b = Bus::silent(channels);
        b.add(self, how);
        b
    }
}
