//! Small image helpers: float planes, resampling, blurs. All loops run in parallel.

use rayon::prelude::*;

/// Single-channel float image.
#[derive(Clone)]
pub struct Plane {
    pub w: usize,
    pub h: usize,
    pub d: Vec<f32>,
}

/// Three-channel float image, sRGB-encoded values in 0..1.
#[derive(Clone)]
pub struct Rgb {
    pub w: usize,
    pub h: usize,
    pub d: Vec<[f32; 3]>,
}

#[inline]
fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

impl Plane {
    pub fn new(w: usize, h: usize, v: f32) -> Self {
        Self { w, h, d: vec![v; w * h] }
    }

    #[inline]
    pub fn at(&self, x: isize, y: isize) -> f32 {
        let x = x.clamp(0, self.w as isize - 1) as usize;
        let y = y.clamp(0, self.h as isize - 1) as usize;
        self.d[y * self.w + x]
    }

    /// Bilinear sample at pixel-centre coordinates.
    #[inline]
    pub fn bilinear(&self, x: f32, y: f32) -> f32 {
        let (x, y) = (x - 0.5, y - 0.5);
        let (xf, yf) = (x.floor(), y.floor());
        let (tx, ty) = (x - xf, y - yf);
        let (xi, yi) = (xf as isize, yf as isize);
        let a = self.at(xi, yi) * (1.0 - tx) + self.at(xi + 1, yi) * tx;
        let b = self.at(xi, yi + 1) * (1.0 - tx) + self.at(xi + 1, yi + 1) * tx;
        a * (1.0 - ty) + b * ty
    }

    pub fn resize(&self, w: usize, h: usize) -> Plane {
        let (sx, sy) = (self.w as f32 / w as f32, self.h as f32 / h as f32);
        let mut out = Plane::new(w, h, 0.0);
        out.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, v) in row.iter_mut().enumerate() {
                *v = self.bilinear((x as f32 + 0.5) * sx, (y as f32 + 0.5) * sy);
            }
        });
        out
    }

    pub fn transpose(&self) -> Plane {
        let mut out = Plane::new(self.h, self.w, 0.0);
        out.d.par_chunks_mut(self.h).enumerate().for_each(|(x, col)| {
            for (y, v) in col.iter_mut().enumerate() {
                *v = self.d[y * self.w + x];
            }
        });
        out
    }

    /// Approximate Gaussian: three box passes in each direction.
    pub fn blur(&self, sigma: f32) -> Plane {
        let r = (((4.0 * sigma * sigma + 1.0).sqrt() - 1.0) / 2.0).round().max(1.0) as usize;
        let pass = |p: &Plane| {
            let mut out = p.clone();
            out.d.par_chunks_mut(p.w).for_each(|row| {
                let mut tmp = row.to_vec();
                for _ in 0..3 {
                    box_row(&tmp, row, r);
                    tmp.copy_from_slice(row);
                }
            });
            out
        };
        pass(&pass(self).transpose()).transpose()
    }

    /// Minimum (`max == false`) or maximum over a square of the given radius.
    pub fn extremum(&self, r: usize, max: bool) -> Plane {
        let pass = |p: &Plane| {
            let mut out = p.clone();
            // Extrema from the start and from the end of blocks as long as the window: any
            // window is covered by two of them, so its size does not matter.
            let (n, w) = (2 * r + 1, p.w);
            let pick = |a: f32, b: f32| if max { a.max(b) } else { a.min(b) };
            out.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
                let src = &p.d[y * w..(y + 1) * w];
                let (mut ahead, mut back) = (src.to_vec(), src.to_vec());
                for x in 1..w {
                    if x % n != 0 {
                        ahead[x] = pick(ahead[x - 1], src[x]);
                    }
                }
                for x in (0..w - 1).rev() {
                    if (x + 1) % n != 0 {
                        back[x] = pick(back[x + 1], src[x]);
                    }
                }
                for (x, v) in row.iter_mut().enumerate() {
                    let (a, b) = (x.saturating_sub(r), (x + r).min(w - 1));
                    *v = if a / n == b / n {
                        // Cut off by the picture edge and inside one block.
                        if a % n == 0 { ahead[b] } else if (b + 1) % n == 0 || b == w - 1 { back[a] } else {
                            src[a..=b].iter().copied().reduce(pick).unwrap()
                        }
                    } else {
                        pick(back[a], ahead[b])
                    };
                }
            });
            out
        };
        pass(&pass(self).transpose()).transpose()
    }

    pub fn zip(&self, o: &Plane, f: impl Fn(f32, f32) -> f32 + Sync) -> Plane {
        let d = self.d.par_iter().zip(&o.d).map(|(a, b)| f(*a, *b)).collect();
        Plane { w: self.w, h: self.h, d }
    }

    /// Value below which the given share of (subsampled) pixels falls.
    pub fn percentile(&self, q: f32) -> f32 {
        let mut v: Vec<f32> = self.d.iter().step_by((self.d.len() / 200_000).max(1)).copied().collect();
        v.sort_by(f32::total_cmp);
        v[((v.len() - 1) as f32 * q) as usize]
    }

    pub fn save_png(&self, path: &std::path::Path) -> anyhow::Result<()> {
        let px: Vec<u8> = self.d.iter().map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8).collect();
        image::save_buffer(path, &px, self.w as u32, self.h as u32, image::ColorType::L8)?;
        Ok(())
    }
}

fn box_row(src: &[f32], dst: &mut [f32], r: usize) {
    let n = src.len() as isize;
    let r = r as isize;
    let at = |i: isize| src[i.clamp(0, n - 1) as usize];
    let norm = 1.0 / (2 * r + 1) as f32;
    let mut sum: f64 = (-r..=r).map(|i| at(i) as f64).sum();
    for i in 0..n {
        dst[i as usize] = sum as f32 * norm;
        sum += at(i + r + 1) as f64 - at(i - r) as f64;
    }
}

impl Rgb {
    pub fn new(w: usize, h: usize) -> Self {
        Self { w, h, d: vec![[0.0; 3]; w * h] }
    }

    pub fn from_image(im: &image::RgbImage) -> Self {
        let d = im.pixels().map(|p| p.0.map(|v| v as f32 / 255.0)).collect();
        Self { w: im.width() as usize, h: im.height() as usize, d }
    }

    #[inline]
    pub fn at(&self, x: isize, y: isize) -> [f32; 3] {
        let x = x.clamp(0, self.w as isize - 1) as usize;
        let y = y.clamp(0, self.h as isize - 1) as usize;
        self.d[y * self.w + x]
    }

    #[inline]
    pub fn bilinear(&self, x: f32, y: f32) -> [f32; 3] {
        let (x, y) = (x - 0.5, y - 0.5);
        let (xf, yf) = (x.floor(), y.floor());
        let (tx, ty) = (x - xf, y - yf);
        let (xi, yi) = (xf as isize, yf as isize);
        let a = mix3(self.at(xi, yi), self.at(xi + 1, yi), tx);
        let b = mix3(self.at(xi, yi + 1), self.at(xi + 1, yi + 1), tx);
        mix3(a, b, ty)
    }

    /// Resamples the source rectangle to a new size. Averages when shrinking.
    pub fn resample(&self, rect: [f32; 4], w: usize, h: usize) -> Rgb {
        let [x0, y0, rw, rh] = rect;
        let (sx, sy) = (rw / w as f32, rh / h as f32);
        let (nx, ny) = (sx.ceil().max(1.0) as usize, sy.ceil().max(1.0) as usize);
        let k = 1.0 / (nx * ny) as f32;
        let mut out = Rgb::new(w, h);
        out.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, v) in row.iter_mut().enumerate() {
                let mut acc = [0.0f32; 3];
                for j in 0..ny {
                    for i in 0..nx {
                        let px = x0 + (x as f32 + (i as f32 + 0.5) / nx as f32) * sx;
                        let py = y0 + (y as f32 + (j as f32 + 0.5) / ny as f32) * sy;
                        let c = self.bilinear(px, py);
                        acc[0] += c[0];
                        acc[1] += c[1];
                        acc[2] += c[2];
                    }
                }
                *v = acc.map(|a| a * k);
            }
        });
        out
    }

    pub fn resize(&self, w: usize, h: usize) -> Rgb {
        self.resample([0.0, 0.0, self.w as f32, self.h as f32], w, h)
    }

    /// 8-bit RGBA with the given plane as alpha (opaque when `None`).
    pub fn to_rgba8(&self, alpha: Option<&Plane>) -> Vec<u8> {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let mut out = vec![255u8; self.w * self.h * 4];
        out.par_chunks_mut(4).enumerate().for_each(|(i, p)| {
            let c = self.d[i];
            p[0] = q(c[0]);
            p[1] = q(c[1]);
            p[2] = q(c[2]);
            if let Some(a) = alpha {
                p[3] = q(a.d[i]);
            }
        });
        out
    }

    pub fn save_png(&self, path: &std::path::Path) -> anyhow::Result<()> {
        let px = self.to_rgba8(None);
        image::save_buffer(path, &px, self.w as u32, self.h as u32, image::ColorType::Rgba8)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extremum_equals_the_plain_search() {
        let mut seed = 5u32;
        let mut p = Plane::new(97, 41, 0.0);
        for v in &mut p.d {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = (seed >> 12) as f32;
        }
        for r in [1usize, 3, 8, 30, 60] {
            for max in [true, false] {
                let fast = p.extremum(r, max);
                for y in 0..p.h {
                    for x in 0..p.w {
                        let mut best = p.d[y * p.w + x];
                        for v in y.saturating_sub(r)..=(y + r).min(p.h - 1) {
                            for u in x.saturating_sub(r)..=(x + r).min(p.w - 1) {
                                let q = p.d[v * p.w + u];
                                best = if max { best.max(q) } else { best.min(q) };
                            }
                        }
                        assert_eq!(fast.d[y * p.w + x], best, "r {r} at {x},{y}");
                    }
                }
            }
        }
    }
}
