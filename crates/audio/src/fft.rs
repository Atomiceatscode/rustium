//! The fast Fourier transform, for sizes that are powers of two.

use std::f64::consts::PI;

pub struct Fft {
    size: usize,
    /// The roots of unity of the first half.
    cos: Vec<f32>,
    sin: Vec<f32>,
    order: Vec<u32>,
}

impl Fft {
    pub fn new(size: usize) -> Fft {
        debug_assert!(size.is_power_of_two());
        let bits = size.trailing_zeros();
        let turn = |i: usize| -2.0 * PI * i as f64 / size as f64;
        Fft {
            size,
            cos: (0..size / 2).map(|i| turn(i).cos() as f32).collect(),
            sin: (0..size / 2).map(|i| turn(i).sin() as f32).collect(),
            order: (0..size as u32).map(|i| if bits == 0 { 0 } else { i.reverse_bits() >> (32 - bits) }).collect(),
        }
    }
    pub fn size(&self) -> usize {
        self.size
    }
    /// Transforms in place. `inverse` leaves out the division by the size.
    pub fn run(&self, re: &mut [f32], im: &mut [f32], inverse: bool) {
        let n = self.size;
        let (re, im) = (&mut re[..n], &mut im[..n]);
        for (i, &j) in self.order.iter().enumerate() {
            let j = j as usize;
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let sign = if inverse { -1.0 } else { 1.0 };
        let mut half = 1;
        while half < n {
            let step = n / (2 * half);
            for start in (0..n).step_by(2 * half) {
                let (ar, br) = re[start..start + 2 * half].split_at_mut(half);
                let (ai, bi) = im[start..start + 2 * half].split_at_mut(half);
                for k in 0..half {
                    let (c, s) = (self.cos[k * step], self.sin[k * step] * sign);
                    let (x, y) = (br[k] * c - bi[k] * s, br[k] * s + bi[k] * c);
                    (br[k], bi[k]) = (ar[k] - x, ai[k] - y);
                    (ar[k], ai[k]) = (ar[k] + x, ai[k] + y);
                }
            }
            half *= 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        let f = Fft::new(64);
        let x: Vec<f32> = (0..64).map(|i| (i as f32 * 0.7).sin() + i as f32 * 0.01).collect();
        let (mut re, mut im) = (x.clone(), vec![0.0; 64]);
        f.run(&mut re, &mut im, false);
        assert!((re[0] - x.iter().sum::<f32>()).abs() < 1e-4);
        f.run(&mut re, &mut im, true);
        for (a, b) in x.iter().zip(&re) {
            assert!((a - b / 64.0).abs() < 1e-5);
        }
    }
}
