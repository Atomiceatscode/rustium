//! Perlin noise with the generator and tables that Filter Effects 1 gives for
//! `feTurbulence`.

use crate::canvas::Rect;

pub struct Noise {
    lattice: Vec<usize>,
    gradient: Vec<Vec<[f64; 2]>>,
}
const CELLS: usize = 256;
/// Moves everything into positive numbers.
const FAR: i64 = 4096;

impl Noise {
    pub fn new(seed: i64) -> Noise {
        const M: i64 = 2147483647;
        let mut s = if seed <= 0 { -(seed % (M - 1)) + 1 } else { seed.min(M - 1) };
        let mut random = || {
            s = 16807 * (s % 127773) - 2836 * (s / 127773);
            if s <= 0 {
                s += M;
            }
            s
        };
        let mut lattice: Vec<usize> = (0..CELLS).collect();
        let mut gradient = Vec::new();
        let size = CELLS as i64;
        for _ in 0..4 {
            let mut g: Vec<[f64; 2]> = Vec::with_capacity(CELLS * 2 + 2);
            for _ in 0..CELLS {
                let mut one = || (random() % (2 * size) - size) as f64 / CELLS as f64;
                let v = [one(), one()];
                let l = v[0].hypot(v[1]);
                g.push(if l > 0.0 { [v[0] / l, v[1] / l] } else { v });
            }
            gradient.push(g);
        }
        for i in (1..CELLS).rev() {
            lattice.swap(i, (random() % size) as usize);
        }
        for i in 0..CELLS + 2 {
            lattice.push(lattice[i]);
            gradient.iter_mut().for_each(|g| g.push(g[i]));
        }
        Noise { lattice, gradient }
    }

    /// `wrap` is where the tile ends, and its size, in cells.
    fn at(&self, channel: usize, x: f64, y: f64, wrap: Option<[i64; 4]>) -> f64 {
        let (tx, ty) = (x + FAR as f64, y + FAR as f64);
        let (mut bx0, mut by0) = (tx.floor() as i64, ty.floor() as i64);
        let (mut bx1, mut by1) = (bx0 + 1, by0 + 1);
        let (rx0, ry0) = (tx - tx.floor(), ty - ty.floor());
        let (rx1, ry1) = (rx0 - 1.0, ry0 - 1.0);
        if let Some([ex, ey, w, h]) = wrap {
            for (b, e, n) in [(&mut bx0, ex, w), (&mut bx1, ex, w), (&mut by0, ey, h), (&mut by1, ey, h)] {
                if *b >= e {
                    *b -= n;
                }
            }
        }
        let cell = |v: i64| (v & (CELLS as i64 - 1)) as usize;
        let (i, j) = (self.lattice[cell(bx0)], self.lattice[cell(bx1)]);
        let (by0, by1) = (cell(by0), cell(by1));
        let dot = |k: usize, x: f64, y: f64| {
            let q = self.gradient[channel][self.lattice[k]];
            x * q[0] + y * q[1]
        };
        let curve = |t: f64| t * t * (3.0 - 2.0 * t);
        let mix = |t: f64, a: f64, b: f64| a + t * (b - a);
        let sx = curve(rx0);
        let a = mix(sx, dot(i + by0, rx0, ry0), dot(j + by0, rx1, ry0));
        let b = mix(sx, dot(i + by1, rx0, ry1), dot(j + by1, rx1, ry1));
        mix(curve(ry0), a, b)
    }

    /// Several layers of noise, each twice as fine as the one before.
    pub fn turbulence(&self, channel: usize, p: (f32, f32), f: (f32, f32), octaves: i32, fractal: bool, tile: Option<Rect>) -> f32 {
        let (mut fx, mut fy) = (f.0 as f64, f.1 as f64);
        let mut wrap = None;
        if let Some(t) = tile {
            // Whole numbers of cells fit into the tile.
            let fit = |f: f64, len: f64| {
                if f == 0.0 || len <= 0.0 {
                    return f;
                }
                let (lo, hi) = ((len * f).floor() / len, (len * f).ceil() / len);
                if lo > 0.0 && f / lo < hi / f { lo } else { hi }
            };
            (fx, fy) = (fit(fx, t.w() as f64), fit(fy, t.h() as f64));
            let (w, h) = ((t.w() as f64 * fx + 0.5) as i64, (t.h() as f64 * fy + 0.5) as i64);
            wrap = Some([(t.x0 as f64 * fx) as i64 + FAR + w, (t.y0 as f64 * fy) as i64 + FAR + h, w, h]);
        }
        let (mut u, mut v) = (p.0 as f64 * fx, p.1 as f64 * fy);
        let (mut sum, mut ratio) = (0.0, 1.0);
        for _ in 0..octaves {
            let n = self.at(channel, u, v, wrap);
            sum += if fractal { n } else { n.abs() } / ratio;
            (u, v, ratio) = (u * 2.0, v * 2.0, ratio * 2.0);
            if let Some([ex, ey, w, h]) = &mut wrap {
                (*w, *h) = (*w * 2, *h * 2);
                (*ex, *ey) = (*ex * 2 - FAR, *ey * 2 - FAR);
            }
        }
        sum as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_fit_together() {
        let n = Noise::new(5);
        let tile = Some(Rect::new(0.0, 0.0, 100.0, 100.0));
        let at = |x: f32| n.turbulence(0, (x, 30.0), (0.05, 0.05), 2, true, tile);
        assert!((at(0.0) - at(99.999)).abs() < 0.01);
        assert!((at(7.0) - at(12.0)).abs() > 0.001);
    }
}
