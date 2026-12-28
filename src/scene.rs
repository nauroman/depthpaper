//! Turns one photo into a layered 3D scene.
//!
//! The scene has two layers. The front layer is the photo itself plus a nearness map
//! (0 = farthest, 1 = nearest). The back layer continues the background underneath
//! foreground objects, so that something plausible appears when the viewer looks
//! around an edge. Both layers are larger than the screen: the extra margin is what
//! becomes visible past the screen border.

use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, bail, ensure};
use half::f16;
use ndarray::Array4;
use ort::session::Session;
use ort::value::TensorRef;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::img::{Plane, Rgb};
use crate::nn;
use crate::progress::{self, Step};

const DEPTH_MODEL: &str = "da-v3-mono-large_fp16_opset21_optimized.onnx";
const LAMA_MODEL: &str = "lama_fp32.onnx";
const MIGAN_MODEL: &str = "migan_pipeline_v2.onnx";

/// Bump when the build algorithm changes, so that cached scenes are rebuilt.
pub const SCENE_VERSION: u32 = 7;

/// Nearness jump that counts as an object edge.
const EDGE: f32 = 0.045;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BuildOptions {
    pub screen_w: usize,
    pub screen_h: usize,
    /// Extra pixels on each side of the screen.
    pub margin_x: usize,
    pub margin_y: usize,
    /// How far the background continues under foreground objects, in pixels.
    pub reach: usize,
    pub painter: Painter,
}

/// Which network paints the parts that the photo does not show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Painter {
    /// Best quality, runs on the CPU only.
    Lama,
    /// Small and fast, runs on the GPU.
    Migan,
    /// Paints nothing; for quick looks at depth and edges.
    None,
}

impl BuildOptions {
    pub fn for_screen(w: usize, h: usize) -> Self {
        Self::for_screens(w, h, w)
    }

    /// Several screens that show one scene together; `one`: width of a single one.
    pub fn for_screens(w: usize, h: usize, one: usize) -> Self {
        let m = |v: f32| (v / 8.0).round() as usize * 8;
        Self {
            screen_w: w,
            screen_h: h,
            margin_x: m(one as f32 * 0.067),
            margin_y: m(one as f32 * 0.05),
            reach: m(one as f32 * 0.07),
            painter: Painter::Lama,
        }
    }
}

pub struct Scene {
    pub w: usize,
    pub h: usize,
    pub margin_x: usize,
    pub margin_y: usize,
    pub front: Rgb,
    pub front_near: Plane,
    /// 1 where a background pixel sits next to a foreground edge and carries its colour.
    pub halo: Plane,
    pub back: Rgb,
    pub back_near: Plane,
}

struct Clock(Instant);
impl Clock {
    fn lap(&mut self, what: &str) {
        eprintln!("  {what}: {:.2} s", self.0.elapsed().as_secs_f32());
        self.0 = Instant::now();
    }
}

/// A Mac reads its own wallpapers, which are often HEIC, with its own means.
#[cfg(target_os = "macos")]
use crate::photo::read;

#[cfg(not(target_os = "macos"))]
fn read(photo: &Path) -> Result<image::RgbImage> {
    Ok(image::open(photo)?.to_rgb8())
}

pub fn build(photo: &Path, o: BuildOptions, debug: Option<&Path>) -> Result<Scene> {
    let started = Instant::now();
    let mut t = Clock(started);
    let im = read(photo).with_context(|| format!("cannot read {}", photo.display()))?;
    let src = Rgb::from_image(&im);
    let (canvas, outside, known) = place(&src, &o);
    t.lap("load photo");

    // Depth uses the GPU and painting uses the CPU, so they run side by side.
    let (painted, relief) = std::thread::scope(|s| {
        let painting = s.spawn(|| -> Result<(Vec<Brush>, Rgb)> {
            let mut t = Clock(Instant::now());
            let mut brushes = Brush::open_set(o.painter)?;
            t.lap("load inpainting model");
            let front = if outside.d.par_iter().any(|v| *v > 0.5) {
                // Far from the photo only a soft continuation is needed: a quarter of the size is enough.
                inpaint(&mut brushes, &canvas, &outside, 4, Step::Border)?
            } else {
                progress::plan_tiles(Step::Border, 0);
                canvas.clone()
            };
            t.lap("extend photo past the screen border");
            Ok((brushes, front))
        });
        let relief = (|| -> Result<_> {
            let mut t = Clock(Instant::now());
            let file = nn::model_path(DEPTH_MODEL);
            let (mut da, device) = nn::open_prefer_gpu(&file)?;
            t.lap("load depth model");
            let raw = match depth(&mut da, device, &canvas, known) {
                // Usually a graphics card with too little memory: slower, but it works.
                Err(e) if device == nn::Device::Gpu => {
                    eprintln!("depth on the GPU failed, using CPU: {e:#}");
                    drop(da);
                    depth(&mut nn::open(&file, nn::cpu())?, nn::cpu(), &canvas, known)?
                }
                raw => {
                    drop(da);
                    raw?
                }
            };
            t.lap("depth");
            let coarse = relief(&raw, &o);
            let front_near = flatten_thin(&sharpen(&coarse, &canvas), &canvas);
            let (front_near, glow) = carry_glow(&front_near, &canvas, &outside);
            let (back_near, hidden) = extend_background(&front_near, o.reach);
            t.lap("depth edges and hidden background");
            Ok((coarse, front_near, back_near, hidden, glow))
        })();
        (painting.join().expect("painting thread"), relief)
    });
    let (mut brushes, front) = painted?;
    let (coarse, front_near, back_near, hidden, glow) = relief?;

    t.0 = Instant::now();
    let grow = hidden.extremum(5, true);
    // Background pixels touching a nearer object carry some of its colour.
    let halo = front_near
        .extremum(4, true)
        .zip(&front_near, |max, v| ((max - v - EDGE) / EDGE).clamp(0.0, 1.0))
        .zip(&grow, |a, b| a * b)
        .blur(0.8)
        .zip(&glow, f32::max);
    let back = inpaint(&mut brushes, &front, &grow, 2, Step::Hidden)?;
    t.lap("paint hidden background");

    if let Some(dir) = debug {
        std::fs::create_dir_all(dir)?;
        let small = |r: &Rgb| r.resize(r.w / 2, r.h / 2);
        rayon::scope(|s| {
            s.spawn(|_| drop(small(&front).save_png(&dir.join("front.png"))));
            s.spawn(|_| drop(small(&back).save_png(&dir.join("back.png"))));
            s.spawn(|_| drop(coarse.save_png(&dir.join("depth_coarse.png"))));
            s.spawn(|_| drop(front_near.save_png(&dir.join("depth_front.png"))));
            s.spawn(|_| drop(back_near.save_png(&dir.join("depth_back.png"))));
            s.spawn(|_| drop(hidden.save_png(&dir.join("hidden.png"))));
            s.spawn(|_| drop(glow.zip(&glow, |a, _| if a > 0.0 { 0.2 + 0.8 * a } else { 0.0 }).save_png(&dir.join("glow.png"))));
        });
        t.lap("debug images");
    }

    Ok(Scene {
        w: front.w,
        h: front.h,
        margin_x: o.margin_x,
        margin_y: o.margin_y,
        front,
        front_near,
        halo,
        back,
        back_near,
    })
}

/// Scales the photo to fill the screen, centred. Cropped parts go into the margin,
/// and the returned mask marks what is still empty. The rectangle is the photo's part
/// of the canvas: left, top, width, height.
fn place(src: &Rgb, o: &BuildOptions) -> (Rgb, Plane, [usize; 4]) {
    let (w, h) = (o.screen_w + 2 * o.margin_x, o.screen_h + 2 * o.margin_y);
    let scale = (src.w as f32 / o.screen_w as f32).min(src.h as f32 / o.screen_h as f32);
    let (vw, vh) = (w as f32 * scale, h as f32 * scale);
    let (x0, y0) = ((src.w as f32 - vw) / 2.0, (src.h as f32 - vh) / 2.0);
    let canvas = src.resample([x0, y0, vw, vh], w, h);
    let mut mask = Plane::new(w, h, 0.0);
    mask.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let sy = y0 + (y as f32 + 0.5) * scale;
        for (x, m) in row.iter_mut().enumerate() {
            let sx = x0 + (x as f32 + 0.5) * scale;
            if sx < 0.0 || sy < 0.0 || sx > src.w as f32 || sy > src.h as f32 {
                *m = 1.0;
            }
        }
    });
    let span = |start: f32, len: usize, n: usize| {
        let a = (-start / scale).ceil().max(0.0) as usize;
        let b = ((len as f32 - start) / scale).floor().min(n as f32) as usize;
        (a, b - a)
    };
    let ((x, kw), (y, kh)) = (span(x0, src.w, w), span(y0, src.h, h));
    (canvas, mask, [x, y, kw, kh])
}

// ---------------------------------------------------------------- depth

const DS: usize = 1036;

fn run_depth(s: &mut Session, im: &Rgb, rect: [f32; 4]) -> Result<Plane> {
    let small = im.resample(rect, DS, DS);
    let (mean, std) = ([0.485, 0.456, 0.406], [0.229, 0.224, 0.225]);
    let mut input = Array4::<f16>::from_elem((1, 3, DS, DS), f16::ZERO);
    for (i, v) in input.as_slice_mut().unwrap().iter_mut().enumerate() {
        let (c, p) = (i / (DS * DS), i % (DS * DS));
        *v = f16::from_f32((small.d[p][c] - mean[c]) / std[c]);
    }
    let out = s.run(ort::inputs![TensorRef::from_array_view(&input)?])?;
    let (shape, data) = out[0].try_extract_tensor::<f16>()?;
    ensure!(data.len() == DS * DS, "unexpected depth output {shape:?}");
    let d: Vec<f32> = data.iter().map(|v| v.to_f32()).collect();
    ensure!(d.iter().all(|v| v.is_finite()), "depth output contains invalid values");
    progress::done(Step::Depth);
    Ok(Plane { w: DS, h: DS, d })
}

/// Whole-image depth for the overall layout plus overlapping close-ups for detail.
/// Only the real photo is measured; past its border the nearest value continues.
/// The result is raw nearness at half canvas resolution.
fn depth(s: &mut Session, device: nn::Device, im: &Rgb, known: [usize; 4]) -> Result<Plane> {
    let [kx, ky, kw, kh] = known;
    let (w, h) = (kw / 2, kh / 2);
    let (ox, oy) = (kx as f32, ky as f32);
    // Close-ups: first quarters of the picture, then sixteenths near full resolution. The
    // latter see too little to judge distances but show thin things such as poles. A processor
    // would need many minutes for them.
    let steps = [(2, 0.55f32, 0.02), (4, 0.3, 0.008)];
    // The variable is for tests that need a scene quickly and no fine depth.
    let given = std::env::var("DEPTHPAPER_CLOSE_UPS").ok().and_then(|v| v.parse().ok());
    let usual = if device == nn::Device::Gpu { 2 } else { 1 };
    let steps = &steps[..given.unwrap_or(usual).min(steps.len())];
    progress::plan_depth(1 + steps.iter().map(|s| s.0 * s.0).sum::<usize>(), device == nn::Device::Gpu);
    let mut inner = run_depth(s, im, [ox, oy, kw as f32, kh as f32])?.resize(w, h);
    for &(n, part, sigma) in steps {
        inner = closer(s, im, &inner, [ox, oy], n, part, w as f32 * sigma)?;
    }

    let (cw, ch) = (im.w / 2, im.h / 2);
    let (hx, hy) = ((kx / 2) as isize, (ky / 2) as isize);
    let mut out = Plane::new(cw, ch, 0.0);
    out.d.par_chunks_mut(cw).enumerate().for_each(|(y, row)| {
        for (x, v) in row.iter_mut().enumerate() {
            *v = inner.at(x as isize - hx, y as isize - hy);
        }
    });
    let soft = out.blur(24.0);
    out.d.par_chunks_mut(cw).enumerate().for_each(|(y, row)| {
        for (x, v) in row.iter_mut().enumerate() {
            let past = |p: isize, o: isize, n: usize| (o - p).max(p - (o + n as isize - 1)).max(0) as f32;
            let d = past(x as isize, hx, w).max(past(y as isize, hy, h));
            *v += (soft.d[y * cw + x] - *v) * (d / 40.0).min(1.0);
        }
    });
    Ok(out)
}

/// Measures `n` x `n` overlapping parts of the picture and adds their detail to `known`.
fn closer(s: &mut Session, im: &Rgb, known: &Plane, at: [f32; 2], n: usize, part: f32, sigma: f32) -> Result<Plane> {
    let (w, h) = (known.w, known.h);
    let (tw, th) = ((w as f32 * part) as usize, (h as f32 * part) as usize);
    let base = known.blur(sigma);
    let mut sum = Plane::new(w, h, 0.0);
    let mut weight = Plane::new(w, h, 1e-4);
    for iy in 0..n {
        for ix in 0..n {
            let (x0, y0) = (ix * (w - tw) / (n - 1), iy * (h - th) / (n - 1));
            let rect = [at[0] + x0 as f32 * 2.0, at[1] + y0 as f32 * 2.0, tw as f32 * 2.0, th as f32 * 2.0];
            let mut tile = run_depth(s, im, rect)?.resize(tw, th);
            fit(&mut tile, known, x0, y0);
            let low = tile.blur(sigma);
            let edge = |p: usize, size: usize, first: bool, last: bool| {
                let a = if first { 1.0 } else { p as f32 / (size as f32 * 0.15) };
                let b = if last { 1.0 } else { (size - 1 - p) as f32 / (size as f32 * 0.15) };
                a.min(b).clamp(0.0, 1.0)
            };
            for y in 0..th {
                for x in 0..tw {
                    let k = edge(x, tw, ix == 0, ix == n - 1) * edge(y, th, iy == 0, iy == n - 1);
                    let (i, j) = ((y + y0) * w + x + x0, y * tw + x);
                    sum.d[i] += k * (base.d[i] + tile.d[j] - low.d[j]);
                    weight.d[i] += k;
                }
            }
        }
    }
    Ok(sum.zip(&weight, |a, b| a / b))
}

/// Normalises nearness to 0..1 using only the visible part of the canvas. Empty ranges
/// between objects (such as sky to building) are compressed, so that the relief budget
/// goes to depth differences that are actually in the picture.
fn relief(raw: &Plane, o: &BuildOptions) -> Plane {
    const BINS: usize = 512;
    let (mx, my) = (o.margin_x / 2, o.margin_y / 2);
    let mut seen = Plane::new(raw.w - 2 * mx, raw.h - 2 * my, 0.0);
    for y in 0..seen.h {
        let i = (y + my) * raw.w + mx;
        let w = seen.w;
        seen.d[y * w..(y + 1) * w].copy_from_slice(&raw.d[i..i + w]);
    }
    let (lo, hi) = (seen.percentile(0.002), seen.percentile(0.998));
    let k = 1.0 / (hi - lo).max(1e-6);
    let mut hist = vec![0f32; BINS];
    for v in seen.d.iter().step_by(5) {
        hist[(((v - lo) * k).clamp(0.0, 1.0) * (BINS - 1) as f32) as usize] += 1.0;
    }
    let mut hist = Plane { w: BINS, h: 1, d: hist };
    let total: f32 = hist.d.iter().sum();
    hist.d.iter_mut().for_each(|v| *v = (*v / total * BINS as f32).min(8.0).powf(0.45));
    let mut smooth = hist.d.clone();
    for (i, v) in smooth.iter_mut().enumerate() {
        let r = i.saturating_sub(8)..(i + 9).min(BINS);
        let n = r.len() as f32;
        // The constant keeps true distances partly in place.
        *v = 0.35 + hist.d[r].iter().sum::<f32>() / n;
    }
    let mut curve = vec![0f32; BINS + 1];
    for i in 0..BINS {
        curve[i + 1] = curve[i] + smooth[i];
    }
    let top = curve[BINS];
    let mut out = raw.clone();
    out.d.par_iter_mut().for_each(|v| {
        let p = ((*v - lo) * k).clamp(0.0, 1.0) * BINS as f32;
        let i = (p as usize).min(BINS - 1);
        *v = (curve[i] + (curve[i + 1] - curve[i]) * (p - i as f32)) / top;
    });
    out
}

/// Least-squares scale and offset that bring a close-up in line with the whole image.
fn fit(tile: &mut Plane, whole: &Plane, x0: usize, y0: usize) {
    let (mut n, mut sa, mut sb, mut saa, mut sab) = (0f64, 0f64, 0f64, 0f64, 0f64);
    for y in (0..tile.h).step_by(3) {
        for x in (0..tile.w).step_by(3) {
            let a = tile.d[y * tile.w + x] as f64;
            let b = whole.d[(y + y0) * whole.w + x + x0] as f64;
            n += 1.0;
            sa += a;
            sb += b;
            saa += a * a;
            sab += a * b;
        }
    }
    let det = n * saa - sa * sa;
    let (k, c) = if det.abs() < 1e-9 {
        (0.0, sb / n)
    } else {
        let k = ((n * sab - sa * sb) / det).max(0.0);
        (k, (sb - k * sa) / n)
    };
    tile.d.iter_mut().for_each(|v| *v = (*v as f64 * k + c) as f32);
}

/// Upsamples nearness to full resolution. Along object edges every pixel is assigned
/// to the near or the far side by colour, so silhouettes follow the photo exactly
/// instead of forming a stretched ramp.
fn sharpen(coarse: &Plane, im: &Rgb) -> Plane {
    let up = coarse.resize(im.w, im.h);
    let lo = coarse.extremum(4, false);
    let hi = coarse.extremum(4, true);
    let steep = coarse
        .extremum(1, true)
        .zip(&coarse.extremum(1, false), |a, b| a - b);
    let small = im.resize(coarse.w, coarse.h);
    let (cw, w) = (coarse.w, im.w);

    // Side score at full resolution: positive = near side, NaN-free, 0 away from edges.
    let mut score = Plane::new(im.w, im.h, 0.0);
    score.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let cy = (y / 2).min(coarse.h - 1);
        for (x, out) in row.iter_mut().enumerate() {
            let cx = (x / 2).min(cw - 1);
            let (l, h) = (lo.d[cy * cw + cx], hi.d[cy * cw + cx]);
            if h - l < EDGE {
                continue;
            }
            let mid = 0.5 * (l + h);
            let c = im.d[y * w + x];
            let (mut near, mut far) = (1e-6f32, 1e-6f32);
            for dy in -6isize..=6 {
                for dx in -6isize..=6 {
                    let (qx, qy) = (cx as isize + dx, cy as isize + dy);
                    if qx < 0 || qy < 0 || qx >= cw as isize || qy >= coarse.h as isize {
                        continue;
                    }
                    let i = qy as usize * cw + qx as usize;
                    let d = small.d[i];
                    let dc = (c[0] - d[0]).powi(2) + (c[1] - d[1]).powi(2) + (c[2] - d[2]).powi(2);
                    // Pixels on the ramp itself are unreliable witnesses.
                    let sure = (1.0 - steep.d[i] / (0.35 * (h - l))).clamp(0.05, 1.0);
                    let k = sure * (-dc * 60.0 - (dx * dx + dy * dy) as f32 / 22.0).exp();
                    if coarse.d[i] > mid { near += k } else { far += k }
                }
            }
            let prior = ((up.d[y * w + x] - mid) / (h - l)) * 1.2;
            *out = (near - far) / (near + far) + prior;
        }
    });
    let score = score.blur(1.2);

    let mut out = up;
    out.d.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let cy = (y / 2).min(coarse.h - 1);
        for (x, v) in row.iter_mut().enumerate() {
            let cx = (x / 2).min(cw - 1);
            let (l, h) = (lo.d[cy * cw + cx], hi.d[cy * cw + cx]);
            if h - l < EDGE {
                continue;
            }
            // Move to the nearest reliable value of the chosen side.
            let want_near = score.d[y * w + x] > 0.0;
            let mid = 0.5 * (l + h);
            let (mut acc, mut sum) = (0.0f32, 0.0f32);
            for dy in -4isize..=4 {
                for dx in -4isize..=4 {
                    let q = coarse.at(cx as isize + dx, cy as isize + dy);
                    if (q > mid) == want_near {
                        let off = if want_near { h - q } else { q - l } / (h - l);
                        let k = (-(dx * dx + dy * dy) as f32 / 12.0 - off * off * 24.0).exp();
                        acc += k * q;
                        sum += k;
                    }
                }
            }
            let snapped = if sum > 1e-6 { acc / sum } else if want_near { h } else { l };
            // Fade in, so that weak edges stay smooth.
            let t = ((h - l - EDGE) / EDGE).clamp(0.0, 1.0);
            *v += (snapped - *v) * t;
        }
    });
    out
}

/// Poles, wires and railings that hardly differ from what is behind them cannot be cut
/// out cleanly: they would bend and tear. Such things are laid flat onto their background if
/// it is close behind them.
fn flatten_thin(near: &Plane, im: &Rgb) -> Plane {
    /// Things up to twice this many pixels wide are thin.
    const HALF: usize = 9;
    let (w, h) = (near.w, near.h);
    let opened = near.extremum(HALF, false).extremum(HALF, true);
    let thin = near.zip(&opened, |a, b| if a - b > EDGE { 1.0 } else { 0.0 });
    let ground = thin.extremum(2, true).zip(&thin, |a, _| 1.0 - a);

    // Colour of the thing and of its surroundings, and how restless the surroundings are.
    let part = |c: usize| Plane { w, h, d: im.d.par_iter().map(|v| v[c]).collect() };
    let mean = |v: &Plane, of: &Plane, sigma: f32| {
        v.zip(of, |a, b| a * b).blur(sigma).zip(&of.blur(sigma), |a, b| a / b.max(1e-3))
    };
    let (mut apart, mut noise) = (Plane::new(w, h, 0.0), Plane::new(w, h, 0.0));
    for c in 0..3 {
        let v = part(c);
        let (inside, around) = (mean(&v, &thin, 3.0), mean(&v, &ground, 7.0));
        let spread = mean(&v.zip(&around, |a, b| (a - b).powi(2)), &ground, 7.0);
        apart = apart.zip(&inside.zip(&around, |a, b| (a - b).powi(2)), |a, b| a + b);
        noise = noise.zip(&spread, |a, b| a + b);
    }
    let clear = apart.zip(&noise, |a, n| if a > 0.02 && a > 2.5 * n { 1.0 } else { 0.0 });

    // Decide for every connected thing as a whole, also when small gaps divide it.
    const GAP: usize = 12;
    let joined = thin.extremum(GAP, true);
    let mut out = near.clone();
    let mut seen = vec![false; w * h];
    let mut area = vec![];
    for start in 0..w * h {
        if seen[start] || joined.d[start] < 0.5 {
            continue;
        }
        area.clear();
        area.push(start);
        seen[start] = true;
        let mut k = 0;
        while k < area.len() {
            let i = area[k];
            k += 1;
            let (x, y) = (i % w, i / w);
            for (ok, j) in [(x > 0, i.wrapping_sub(1)), (x + 1 < w, i + 1), (y > 0, i.wrapping_sub(w)), (y + 1 < h, i + w)] {
                if ok && !seen[j] && joined.d[j] > 0.5 {
                    seen[j] = true;
                    area.push(j);
                }
            }
        }
        area.retain(|i| thin.d[*i] > 0.5);
        let good = area.iter().filter(|i| clear.d[**i] > 0.5).count();
        let gap = area.iter().map(|i| near.d[*i] - opened.d[*i]).sum::<f32>() / area.len() as f32;
        // Far in front of its background a thing would visibly come off whatever it is fixed to.
        if (good as f32) < 0.85 * area.len() as f32 && gap < 0.115 {
            for i in &area {
                out.d[*i] = opened.d[*i];
            }
        }
    }
    out
}

/// Lamps and brightly lit walls throw a glow over the darkness behind them. It belongs to
/// the object: left on the background it would stay behind as a pale twin when the object
/// moves. So a bright object takes along a strip of the background next to it.
/// Returns the new nearness and how far the strip has faded into the painted background:
/// 0 = the photo, 1 = its end.
fn carry_glow(near: &Plane, im: &Rgb, outside: &Plane) -> (Plane, Plane) {
    /// Width of the strip in pixels.
    const REACH: usize = 30;
    /// The silhouette itself is uncertain by this many pixels.
    const RIM: usize = 3;
    let (w, h) = (near.w, near.h);
    let ramp = |v: f32, a: f32, b: f32| ((v - a) / (b - a)).clamp(0.0, 1.0);
    let (_, object) = extend_background(near, REACH);
    let luma = Plane { w, h, d: im.d.par_iter().map(|c| 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]).collect() };
    let without = |p: &Plane| p.zip(outside, |z, o| if z > 0.5 || o > 0.5 { 0.0 } else { 1.0 });
    let mean = |v: &Plane, of: &Plane, sigma: f32| {
        v.zip(of, |a, b| a * b).blur(sigma).zip(&of.blur(sigma), |a, b| if b > 0.002 { a / b } else { -1.0 })
    };
    // Brightness of the object, of the background next to it and further away.
    let lit = mean(&luma, &object, 6.0);
    let beyond = without(&object.extremum(RIM, true));
    let close = mean(&luma, &beyond, 6.0);
    let usual = mean(&luma, &without(&object.extremum(REACH, true)), REACH as f32);
    let glow = lit.zip(&close, |l, c| if l < 0.0 || c < 0.0 { 0.0 } else { ramp(l - c, 0.06, 0.16) }).zip(
        &close.zip(&usual, |c, u| if c < 0.0 || u < 0.0 { 0.0 } else { ramp(c - u, 0.01, 0.04) }),
        |a, b| a * b,
    );
    // Only lamps and what they light up brightly glow; a pale boat does not.
    let peak = luma.zip(&object, |l, o| l * o).extremum(24, true).blur(4.0);
    let glow = glow.zip(&peak, |g, p| g * ramp(p, 0.9, 0.97));
    // Even along the edge, so that the strip does not break into patches.
    let glow = mean(&glow, &object.extremum(12, true).zip(&beyond, |z, b| z * b), 12.0);

    // Grow outwards from the objects.
    let mut out = near.clone();
    let mut taken: Vec<bool> = object.d.iter().map(|v| *v > 0.5).collect();
    let mut faded = Plane::new(w, h, 0.0);
    for n in 1..=REACH {
        let found: Vec<(usize, f32)> = (0..w * h)
            .into_par_iter()
            .filter_map(|i| {
                if taken[i] || outside.d[i] > 0.5 || glow.d[i] < 0.3 {
                    return None;
                }
                let (x, y) = (i % w, i / w);
                let best = [(x > 0, i.wrapping_sub(1)), (x + 1 < w, i + 1), (y > 0, i.wrapping_sub(w)), (y + 1 < h, i + w)]
                    .into_iter()
                    .filter(|(ok, j)| *ok && taken[*j])
                    .fold(f32::MIN, |b, (_, j)| b.max(out.d[j]));
                (best > near.d[i] + EDGE * 0.6).then_some((i, best))
            })
            .collect();
        for (i, v) in found {
            out.d[i] = v;
            taken[i] = true;
            let end = ramp(n as f32 / REACH as f32, 0.25, 0.95);
            faded.d[i] = end.max(1.0 - ramp(glow.d[i], 0.3, 0.6)).max(0.004);
        }
    }
    (out, faded)
}

// ---------------------------------------------------------------- hidden background

/// Continues the far side of every object edge underneath the near side.
/// Returns the back layer nearness and the mask of pixels that were covered.
fn extend_background(near: &Plane, reach: usize) -> (Plane, Plane) {
    // Sweeps in four directions; each gives a candidate value and a distance.
    let horizontal = |p: &Plane| -> (Vec<[f32; 2]>, usize) {
        let w = p.w;
        let mut acc = vec![[0.0f32; 2]; w * p.h];
        acc.par_chunks_mut(w).enumerate().for_each(|(y, out)| {
            let row = &p.d[y * w..(y + 1) * w];
            for rev in [false, true] {
                let at = |i: usize| if rev { w - 1 - i } else { i };
                let mut held: Option<(f32, usize)> = None;
                for i in 2..w {
                    let v = row[at(i)];
                    let before = row[at(i - 2)];
                    if let Some((h, start)) = held {
                        if v <= h + EDGE * 0.6 || i - start > reach {
                            held = None;
                        } else if before < h && v - before > EDGE {
                            held = Some((before, i - 1));
                        }
                    }
                    if held.is_none() && v - before > EDGE {
                        held = Some((before, i - 1));
                    }
                    if let Some((h, start)) = held {
                        let k = 1.0 / (1.0 + (i - start) as f32).powi(2);
                        let o = &mut out[at(i)];
                        o[0] += k * h;
                        o[1] += k;
                        // The pixel right before the jump may belong to the near side too.
                        if i - start == 1 && row[at(i - 1)] > h + EDGE * 0.6 {
                            let o = &mut out[at(i - 1)];
                            o[0] += h;
                            o[1] += 1.0;
                        }
                    }
                }
            }
        });
        (acc, w)
    };
    let (a, w) = horizontal(near);
    let turned = near.transpose();
    let (b, bw) = horizontal(&turned);

    let mut back = near.clone();
    let mut mask = Plane::new(near.w, near.h, 0.0);
    back.d
        .par_chunks_mut(w)
        .zip(mask.d.par_chunks_mut(w))
        .enumerate()
        .for_each(|(y, (row, m))| {
            for x in 0..w {
                let (p, q) = (a[y * w + x], b[x * bw + y]);
                let k = p[1] + q[1];
                if k > 0.0 {
                    row[x] = row[x].min((p[0] + q[0]) / k);
                    m[x] = 1.0;
                }
            }
        });
    // Hide the streaks that directional sweeps leave.
    let soft = back.blur(6.0);
    let inside = mask.blur(3.0);
    let back = Plane {
        w: back.w,
        h: back.h,
        d: (0..back.d.len())
            .into_par_iter()
            .map(|i| {
                let t = mask.d[i] * ((inside.d[i] - 0.5) * 2.0).clamp(0.0, 1.0);
                (back.d[i] + (soft.d[i] - back.d[i]) * t).min(near.d[i])
            })
            .collect(),
    };
    (back, mask)
}

// ---------------------------------------------------------------- inpainting

const LS: usize = 512;

struct Brush {
    session: Session,
    painter: Painter,
}

impl Brush {
    /// Several copies for painting independent tiles at the same time.
    fn open_set(painter: Painter) -> Result<Vec<Self>> {
        if painter == Painter::None {
            return Ok(vec![]);
        }
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        let copies = if painter == Painter::Lama { (threads / 8).clamp(1, 3) } else { 1 };
        // A Mac has no threads to spare for: its fast cores do the painting, each with one.
        #[cfg(target_os = "macos")]
        let threads = crate::desktop::fast_cores() * 4 / copies;
        let (n, device) = (copies, nn::Device::Cpu((threads / 4).clamp(2, 8)));
        std::thread::scope(|s| {
            let jobs: Vec<_> = (0..n).map(|_| s.spawn(move || Self::open(painter, device))).collect();
            jobs.into_iter().map(|j| j.join().expect("model loading thread")).collect()
        })
    }

    fn open(painter: Painter, cpu: nn::Device) -> Result<Self> {
        let session = match painter {
            Painter::None => bail!("this painter paints nothing"),
            // DirectML cannot run the Fourier blocks of this model.
            Painter::Lama => nn::open(&nn::model_path(LAMA_MODEL), cpu)?,
            Painter::Migan => nn::open_prefer_gpu(&nn::model_path(MIGAN_MODEL))?.0,
        };
        Ok(Self { session, painter })
    }

    /// Paints one tile. `hole` marks pixels to invent; the result covers the whole tile.
    fn paint(&mut self, tile: &[[f32; 3]], hole: &[bool]) -> Result<Vec<[f32; 3]>> {
        const N: usize = LS * LS;
        let pick = |d: &[f32], k: f32| -> Vec<[f32; 3]> {
            (0..N).map(|p| [0, 1, 2].map(|c| (d[c * N + p] * k).clamp(0.0, 1.0))).collect()
        };
        match self.painter {
            Painter::None => bail!("this painter paints nothing"),
            Painter::Lama => {
                let mut image = Array4::<f32>::zeros((1, 3, LS, LS));
                for (i, v) in image.as_slice_mut().unwrap().iter_mut().enumerate() {
                    *v = if hole[i % N] { 0.0 } else { tile[i % N][i / N] };
                }
                let mask = Array4::from_shape_fn((1, 1, LS, LS), |(_, _, y, x)| hole[y * LS + x] as u8 as f32);
                let out = self
                    .session
                    .run(ort::inputs![TensorRef::from_array_view(&image)?, TensorRef::from_array_view(&mask)?])?;
                let (_, d) = out[0].try_extract_tensor::<f32>()?;
                ensure!(d.len() == 3 * N, "unexpected inpainting output");
                let peak = d.iter().copied().fold(0.0f32, f32::max);
                Ok(pick(d, if peak > 2.0 { 1.0 / 255.0 } else { 1.0 }))
            }
            Painter::Migan => {
                let mut image = Array4::<u8>::zeros((1, 3, LS, LS));
                for (i, v) in image.as_slice_mut().unwrap().iter_mut().enumerate() {
                    *v = if hole[i % N] { 0 } else { (tile[i % N][i / N] * 255.0 + 0.5) as u8 };
                }
                // This model expects 255 where the picture is known.
                let mask = Array4::from_shape_fn((1, 1, LS, LS), |(_, _, y, x)| if hole[y * LS + x] { 0u8 } else { 255 });
                let out = self
                    .session
                    .run(ort::inputs![TensorRef::from_array_view(&image)?, TensorRef::from_array_view(&mask)?])?;
                let (_, d) = out[0].try_extract_tensor::<u8>()?;
                ensure!(d.len() == 3 * N, "unexpected inpainting output");
                let d: Vec<f32> = d.iter().map(|v| *v as f32).collect();
                Ok(pick(&d, 1.0 / 255.0))
            }
        }
    }
}

/// The wanted reduction, or less on small screens: one tile must fit into the result.
fn fitting(w: usize, h: usize, shrink: usize) -> Option<usize> {
    let most = w.min(h) / LS;
    (most > 0).then(|| shrink.min(most))
}

/// Fills the masked area. Works at reduced resolution in overlapping tiles. Tiles that
/// do not touch each other are painted in parallel; every later tile sees what earlier
/// ones have painted, so the fill stays consistent.
fn inpaint(brushes: &mut [Brush], im: &Rgb, mask: &Plane, shrink: usize, step: Step) -> Result<Rgb> {
    if brushes.is_empty() {
        progress::plan_tiles(step, 0);
        return Ok(im.clone());
    }
    let hard_edge = shrink > 2;
    let shrink = fitting(im.w, im.h, shrink).context("screen is too small for inpainting")?;
    let (w, h) = (im.w / shrink, im.h / shrink);
    let mut small = im.resize(w, h);
    let hole = mask.extremum(shrink / 2, true).resize(w, h);
    let mut todo: Vec<bool> = hole.d.iter().map(|v| *v > 0.01).collect();
    let painted: Vec<f32> = todo.iter().map(|b| *b as u8 as f32).collect();

    let stops = |n: usize| -> Vec<usize> {
        let count = (n - LS).div_ceil(LS - 160) + 1;
        (0..count).map(|i| if count == 1 { 0 } else { i * (n - LS) / (count - 1) }).collect()
    };
    let (xs, ys) = (stops(w), stops(h));
    // Four rounds in a checkerboard; within a round tiles never overlap by more than
    // the discarded border.
    let mut rounds: Vec<Vec<(usize, usize)>> = vec![vec![]; 4];
    for (j, y) in ys.iter().enumerate() {
        for (i, x) in xs.iter().enumerate() {
            // Those without a hole need nothing.
            if (*y..*y + LS).any(|row| todo[row * w + x..][..LS].contains(&true)) {
                rounds[(j % 2) * 2 + i % 2].push((*x, *y));
            }
        }
    }
    progress::plan_tiles(step, rounds.iter().map(Vec::len).sum());
    for round in rounds {
        let tiles = round.len();
        let jobs: Vec<_> = round
            .into_iter()
            .filter_map(|(x0, y0)| {
                let mut tile = Vec::with_capacity(LS * LS);
                let mut gap = Vec::with_capacity(LS * LS);
                for j in 0..LS {
                    let k = (y0 + j) * w + x0;
                    tile.extend_from_slice(&small.d[k..k + LS]);
                    gap.extend_from_slice(&todo[k..k + LS]);
                }
                gap.contains(&true).then_some((x0, y0, tile, gap))
            })
            .collect();
        // Earlier rounds have filled the others.
        progress::skip(step, tiles - jobs.len());
        let next = std::sync::atomic::AtomicUsize::new(0);
        let done = std::thread::scope(|s| -> Result<Vec<_>> {
            let workers: Vec<_> = brushes
                .iter_mut()
                .map(|b| {
                    let (jobs, next) = (&jobs, &next);
                    s.spawn(move || -> Result<Vec<(usize, Vec<[f32; 3]>)>> {
                        let mut out = vec![];
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some((_, _, tile, gap)) = jobs.get(i) else { return Ok(out) };
                            out.push((i, b.paint(tile, gap)?));
                            progress::done(step);
                        }
                    })
                })
                .collect();
            let mut all = vec![];
            for w in workers {
                all.extend(w.join().expect("painting worker")?);
            }
            Ok(all)
        })?;
        // Keep only the part with enough context, unless the tile touches the border.
        let keep = |p: usize, o: usize, n: usize| (p >= 48 || o == 0) && (p < LS - 48 || o + LS == n);
        for (n, out) in done {
            let (x0, y0, ..) = jobs[n];
            for j in 0..LS {
                for i in 0..LS {
                    let k = (y0 + j) * w + x0 + i;
                    if todo[k] && keep(i, x0, w) && keep(j, y0, h) {
                        small.d[k] = out[j * LS + i];
                        todo[k] = false;
                    }
                }
            }
        }
    }

    // Put the painted part back into the full-resolution photo with a soft seam.
    let blend = Plane { w, h, d: painted }.blur(0.8);
    let k = 1.0 / shrink as f32;
    let mut full = im.clone();
    full.d.par_chunks_mut(im.w).enumerate().for_each(|(y, row)| {
        for (x, v) in row.iter_mut().enumerate() {
            let hard = mask.d[y * im.w + x];
            let (px, py) = ((x as f32 + 0.5) * k, (y as f32 + 0.5) * k);
            // Outside the hidden layer's mask the photo itself must stay untouched.
            let t = if hard_edge { hard } else { blend.bilinear(px, py).max(hard) };
            if t > 0.004 {
                let c = small.bilinear(px, py);
                for i in 0..3 {
                    v[i] += (c[i] - v[i]) * t;
                }
            }
        }
    });
    Ok(full)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn painting_works_on_every_usual_screen() {
        let shrink = |w, h, wanted| {
            let o = BuildOptions::for_screen(w, h);
            let (w, h) = (w + 2 * o.margin_x, h + 2 * o.margin_y);
            let s = fitting(w, h, wanted)?;
            assert!(w / s >= LS && h / s >= LS);
            Some(s)
        };
        // Large screens are painted at a quarter of the size, small ones closer to full size.
        assert_eq!([4, 2].map(|s| shrink(3840, 2160, s)), [Some(4), Some(2)]);
        assert_eq!([4, 2].map(|s| shrink(2560, 1440, s)), [Some(3), Some(2)]);
        assert_eq!([4, 2].map(|s| shrink(1920, 1080, s)), [Some(2), Some(2)]);
        for (w, h) in [(1366, 768), (1280, 720), (1024, 768), (1080, 1920), (3440, 1440), (800, 600)] {
            assert!(shrink(w, h, 4).is_some(), "{w}x{h}");
        }
        assert_eq!(fitting(500, 900, 4), None);
    }
}
