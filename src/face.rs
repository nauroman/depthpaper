//! Finds the viewer's eyes in a camera frame and converts them to millimetres.

use anyhow::{Result, ensure};
use ndarray::Array4;
use ort::session::Session;
use ort::value::TensorRef;

use crate::nn::{self, Device};
use crate::render::Eye;

const DETECT_MODEL: &str = "face_detection_yunet_2023mar.onnx";
const LANDMARK_MODEL: &str = "face_landmarks.onnx";

/// Average diameter of the human iris; it varies by only a few percent between people.
const IRIS_MM: f32 = 11.7;

/// Camera picture in NV12 layout.
pub struct Frame<'a> {
    pub w: usize,
    pub h: usize,
    pub stride: usize,
    pub y: &'a [u8],
    pub uv: &'a [u8],
    /// Seconds since the camera took the picture, if the driver reports it.
    pub age: Option<f64>,
}

impl Frame<'_> {
    /// Bilinear brightness with nearest colour, as RGB in 0..1. Black outside the picture.
    fn rgb(&self, x: f32, y: f32) -> [f32; 3] {
        let (fx, fy) = (x - 0.5, y - 0.5);
        if fx < 0.0 || fy < 0.0 || fx >= (self.w - 1) as f32 || fy >= (self.h - 1) as f32 {
            return [0.0; 3];
        }
        let (xi, yi) = (fx as usize, fy as usize);
        let (tx, ty) = (fx - xi as f32, fy - yi as f32);
        let p = |x: usize, y: usize| self.y[y * self.stride + x] as f32;
        let a = p(xi, yi) * (1.0 - tx) + p(xi + 1, yi) * tx;
        let b = p(xi, yi + 1) * (1.0 - tx) + p(xi + 1, yi + 1) * tx;
        let l = (a * (1.0 - ty) + b * ty - 16.0) * 1.164;
        let c = (y as usize / 2).min(self.h / 2 - 1) * self.stride + (x as usize / 2).min(self.w / 2 - 1) * 2;
        let (u, v) = (self.uv[c] as f32 - 128.0, self.uv[c + 1] as f32 - 128.0);
        [l + 1.793 * v, l - 0.213 * u - 0.533 * v, l + 2.112 * u].map(|c| (c / 255.0).clamp(0.0, 1.0))
    }
}

/// Rotated square around the face, in camera pixels.
#[derive(Clone, Copy, Debug)]
struct Roi {
    cx: f32,
    cy: f32,
    size: f32,
    sin: f32,
    cos: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Eyes {
    /// Point between the eyes, camera pixels. Follows the head, not the eyelids or the gaze.
    pub mid: [f32; 2],
    /// Point between the irises as seen in this picture; jumps when the eyes blink or look away.
    pub irises: [f32; 2],
    /// Height of the eye openings as a share of their width.
    pub lids: f32,
    /// The eyes are open as usual, so that the iris can be measured.
    pub open: bool,
    /// A blink is distorting the face right now.
    pub blink: bool,
    /// Iris diameter, camera pixels.
    pub iris: f32,
    /// Size of the rigid part of the face, camera pixels, independent of head rotation.
    pub scale: f32,
    pub confidence: f32,
}

pub struct FaceTracker {
    detect: Session,
    landmark: Session,
    roi: Option<Roi>,
    head: Head,
    /// Pictures in a row without a face.
    absent: u32,
    input: Array4<f32>,
    big: Array4<f32>,
    /// Time spent cutting out the face, in ms; for diagnostics.
    pub sampling: f32,
}

/// Threads for the landmark network. Four would save 1 ms and cost half as much load again.
fn threads() -> usize {
    std::env::var("DEPTHPAPER_THREADS").ok().and_then(|v| v.parse().ok()).unwrap_or(2)
}

const N: usize = 256;
const D: usize = 640;
/// So many numbers at the start of the picture for the face search are always the same. On a Mac
/// with an M4 or newer, ONNX Runtime 1.24.3 keeps a table of 7 MB for every picture it has not seen
/// before, for ever, and tells pictures apart by just these numbers (`LhsPackImageDataSme` in its
/// convolve_kleidiai.cpp; the switch `mlas.disable_kleidiai` came later). They are the blue of a
/// few points in the upper left corner. The network for the landmarks has no such layer.
const SAME: usize = 16;

/// Points that stay in place on the skull when a face blinks, talks or looks around:
/// forehead, temples, cheekbones and nose.
const RIGID: [usize; 25] = [
    10, 109, 338, 67, 297, 103, 332, 54, 284, 21, 251, 162, 389, 127, 356, 234, 454, 93, 323, 168, 6, 197, 195, 5, 4,
];

type P3 = [f32; 3];

/// Shape of the viewer's head, learned while tracking, and where the eyes sit in it.
struct Head {
    points: [P3; RIGID.len()],
    eyes: P3,
    lids: f32,
    /// Pictures learned from so far.
    seen: u32,
    /// Pictures in a row with closed eyes.
    closed: u32,
}

/// Position of the learned head in one picture: `at + size * turn * point`.
struct Pose {
    at: P3,
    size: f32,
    turn: [P3; 3],
}

impl Pose {
    fn place(&self, p: P3) -> P3 {
        [0, 1, 2].map(|i| self.at[i] + self.size * (0..3).map(|j| self.turn[i][j] * p[j]).sum::<f32>())
    }

    fn back(&self, p: P3) -> P3 {
        let d = [0, 1, 2].map(|i| (p[i] - self.at[i]) / self.size);
        [0, 1, 2].map(|j| (0..3).map(|i| self.turn[i][j] * d[i]).sum())
    }
}

impl Head {
    fn new() -> Self {
        Self { points: [[0.0; 3]; RIGID.len()], eyes: [0.0; 3], lids: 0.0, seen: 0, closed: 0 }
    }

    /// Finds the head in the picture and refines the learned shape.
    fn follow(&mut self, now: &[P3; RIGID.len()], irises: P3, lids: f32) -> (Pose, bool) {
        if self.seen == 0 {
            // The first picture defines the shape: centred, with a mean radius of 1.
            let at = centre(now);
            let size = (now.iter().map(|p| square(sub(*p, at))).sum::<f32>() / now.len() as f32).sqrt().max(1e-3);
            let pose = Pose { at, size, turn: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] };
            self.points = now.map(|p| pose.back(p));
            self.eyes = pose.back(irises);
            self.lids = lids;
        }
        let pose = fit(&self.points, now);
        let open = lids > 0.75 * self.lids;
        self.closed = if open { 0 } else { self.closed + 1 };
        // A blink takes four to eight pictures. Its distorted shape must not be learned.
        if !open && self.closed <= 12 {
            return (pose, open);
        }
        // Learn quickly at first, then slowly, so that single pictures do not matter.
        self.seen += 1;
        let k = (1.0 / self.seen as f32).max(0.005);
        for (p, n) in self.points.iter_mut().zip(now) {
            let n = pose.back(*n);
            for i in 0..3 {
                p[i] += (n[i] - p[i]) * k;
            }
        }
        self.lids += (lids - self.lids) * k;
        if open {
            let n = pose.back(irises);
            for i in 0..3 {
                self.eyes[i] += (n[i] - self.eyes[i]) * k;
            }
        }
        (pose, open)
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn square(a: P3) -> f32 {
    a.iter().map(|v| v * v).sum()
}

fn centre(p: &[P3]) -> P3 {
    [0, 1, 2].map(|i| p.iter().map(|p| p[i]).sum::<f32>() / p.len() as f32)
}

/// Best position, size and rotation that bring `from` onto `to` (Horn's quaternion method).
fn fit(from: &[P3], to: &[P3]) -> Pose {
    let (ca, cb) = (centre(from), centre(to));
    let mut m = [[0f32; 3]; 3];
    let mut size_from = 0f32;
    for (a, b) in from.iter().zip(to) {
        let (a, b) = (sub(*a, ca), sub(*b, cb));
        size_from += square(a);
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] += a[i] * b[j];
            }
        }
    }
    let [[xx, xy, xz], [yx, yy, yz], [zx, zy, zz]] = m;
    let n = [
        [xx + yy + zz, yz - zy, zx - xz, xy - yx],
        [yz - zy, xx - yy - zz, xy + yx, zx + xz],
        [zx - xz, xy + yx, yy - xx - zz, yz + zy],
        [xy - yx, zx + xz, yz + zy, zz - xx - yy],
    ];
    // The wanted quaternion is the eigenvector with the largest value.
    let shift = n.iter().flatten().map(|v| v * v).sum::<f32>().sqrt();
    let mut q = [1.0f32, 0.0, 0.0, 0.0];
    for _ in 0..80 {
        let r = [0, 1, 2, 3].map(|i| shift * q[i] + (0..4).map(|j| n[i][j] * q[j]).sum::<f32>());
        let len = r.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-12);
        q = r.map(|v| v / len);
    }
    let [w, x, y, z] = q;
    let turn = [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - w * z), 2.0 * (x * z + w * y)],
        [2.0 * (x * y + w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - w * x)],
        [2.0 * (x * z - w * y), 2.0 * (y * z + w * x), 1.0 - 2.0 * (x * x + y * y)],
    ];
    let along: f32 = (0..3).flat_map(|i| (0..3).map(move |j| (i, j))).map(|(i, j)| turn[i][j] * m[j][i]).sum();
    let size = along / size_from.max(1e-9);
    let moved = [0, 1, 2].map(|i| (0..3).map(|j| turn[i][j] * ca[j]).sum::<f32>());
    Pose { at: [0, 1, 2].map(|i| cb[i] - size * moved[i]), size, turn }
}

impl FaceTracker {
    pub fn new() -> Result<Self> {
        Ok(Self {
            detect: nn::open(&nn::model_path(DETECT_MODEL), Device::Calm(2))?,
            landmark: nn::open(&nn::model_path(LANDMARK_MODEL), Device::Calm(threads()))?,
            roi: None,
            head: Head::new(),
            absent: 0,
            input: Array4::zeros((1, N, N, 3)),
            big: Array4::zeros((1, 3, D, D)),
            sampling: 0.0,
        })
    }

    pub fn track(&mut self, f: &Frame) -> Result<Option<Eyes>> {
        let roi = match self.roi {
            Some(r) => r,
            None => {
                // Nobody there for two seconds: looking five times a second is enough.
                self.absent = self.absent.saturating_add(1);
                if self.absent > 60 && self.absent % 6 != 0 {
                    return Ok(None);
                }
                match self.find(f)? {
                    Some(r) => {
                        // Possibly another person: be ready to learn again.
                        self.head.seen = self.head.seen.min(15);
                        r
                    }
                    None => return Ok(None),
                }
            }
        };
        let found = self.landmarks(f, roi)?;
        self.roi = found.map(|(_, r)| r);
        if found.is_some() {
            self.absent = 0;
        }
        Ok(found.map(|(e, _)| e))
    }

    /// Full-frame face search. Picks the largest face, which is the nearest viewer.
    fn find(&mut self, f: &Frame) -> Result<Option<Roi>> {
        let k = f.w.max(f.h) as f32 / D as f32;
        let d = self.big.as_slice_mut().unwrap();
        for y in 0..D {
            for x in 0..D {
                let c = f.rgb((x as f32 + 0.5) * k, (y as f32 + 0.5) * k);
                // This network expects BGR in 0..255.
                for i in 0..3 {
                    d[i * D * D + y * D + x] = c[2 - i] * 255.0;
                }
            }
        }
        d[..SAME].fill(0.0);
        let out = self.detect.run(ort::inputs![TensorRef::from_array_view(&self.big)?])?;
        let mut best: Option<(f32, Roi)> = None;
        for s in [8usize, 16, 32] {
            let get = |n: &str| out[format!("{n}_{s}").as_str()].try_extract_tensor::<f32>().map(|t| t.1);
            let (cls, obj, bbox, kps) = (get("cls")?, get("obj")?, get("bbox")?, get("kps")?);
            let cols = D / s;
            ensure!(cls.len() == cols * cols && kps.len() == cols * cols * 10, "unexpected detector output");
            for i in 0..cls.len() {
                let score = (cls[i].clamp(0.0, 1.0) * obj[i].clamp(0.0, 1.0)).sqrt();
                if score < 0.7 {
                    continue;
                }
                let (c, r) = ((i % cols) as f32, (i / cols) as f32);
                let st = s as f32 * k;
                let (w, h) = (bbox[i * 4 + 2].exp() * st, bbox[i * 4 + 3].exp() * st);
                let area = w * h * score;
                if best.is_none_or(|b| area > b.0) {
                    let p = |n: usize| [(kps[i * 10 + n * 2] + c) * st, (kps[i * 10 + n * 2 + 1] + r) * st];
                    let (a, b) = (p(0), p(1));
                    let len = (b[0] - a[0]).hypot(b[1] - a[1]).max(1.0);
                    best = Some((
                        area,
                        Roi {
                            cx: (bbox[i * 4] + c) * st,
                            cy: (bbox[i * 4 + 1] + r) * st,
                            size: w.max(h) * 1.5,
                            sin: (b[1] - a[1]) / len,
                            cos: (b[0] - a[0]) / len,
                        },
                    ));
                }
            }
        }
        Ok(best.map(|b| b.1))
    }

    fn landmarks(&mut self, f: &Frame, r: Roi) -> Result<Option<(Eyes, Roi)>> {
        let t0 = std::time::Instant::now();
        let k = r.size / N as f32;
        let to_frame = |x: f32, y: f32| {
            let (dx, dy) = ((x - N as f32 / 2.0) * k, (y - N as f32 / 2.0) * k);
            [r.cx + dx * r.cos - dy * r.sin, r.cy + dx * r.sin + dy * r.cos]
        };
        let d = self.input.as_slice_mut().unwrap();
        for y in 0..N {
            for x in 0..N {
                let p = to_frame(x as f32 + 0.5, y as f32 + 0.5);
                d[(y * N + x) * 3..][..3].copy_from_slice(&f.rgb(p[0], p[1]));
            }
        }
        self.sampling = t0.elapsed().as_secs_f32() * 1000.0;
        let out = self.landmark.run(ort::inputs![TensorRef::from_array_view(&self.input)?])?;
        let mut points: Option<Vec<f32>> = None;
        let mut presence: Option<f32> = None;
        for (_, v) in out.iter() {
            let (_, t) = v.try_extract_tensor::<f32>()?;
            match t.len() {
                1434 => points = Some(t.to_vec()),
                // The first single number is the face presence logit; the second one is something else.
                1 => presence = presence.or(Some(t[0])),
                _ => {}
            }
        }
        let (Some(t), Some(presence)) = (points, presence) else { anyhow::bail!("unexpected landmark output") };
        let confidence = 1.0 / (1.0 + (-presence).exp());
        if confidence < 0.5 {
            return Ok(None);
        }
        let p3 = |i: usize| [t[i * 3], t[i * 3 + 1], t[i * 3 + 2]];
        let dist = |a: usize, b: usize| {
            let (a, b) = (p3(a), p3(b));
            ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
        };

        let (l, rr) = (p3(468), p3(473));
        let between = [0, 1, 2].map(|c| (l[c] + rr[c]) / 2.0);
        let irises = to_frame(between[0], between[1]);
        let iris = (dist(469, 471) + dist(474, 476)) / 2.0 * k;
        let lids = (dist(159, 145) + dist(386, 374)) / (dist(33, 133) + dist(362, 263)).max(1e-3);
        // Distances in space do not depend on how the region was rotated and cut out, so
        // the learned head fits every picture.
        let (pose, open) = self.head.follow(&RIGID.map(p3), between, lids);
        let eyes = pose.place(self.head.eyes);
        let mid = to_frame(eyes[0], eyes[1]);
        let scale = pose.size * k;

        // Region for the next frame.
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        for i in 0..468 {
            let p = p3(i);
            for c in 0..2 {
                lo[c] = lo[c].min(p[c]);
                hi[c] = hi[c].max(p[c]);
            }
        }
        let c = to_frame((lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0);
        let (a, b) = (to_frame(p3(33)[0], p3(33)[1]), to_frame(p3(263)[0], p3(263)[1]));
        let len = (b[0] - a[0]).hypot(b[1] - a[1]).max(1.0);
        let next = Roi {
            cx: c[0],
            cy: c[1],
            size: (hi[0] - lo[0]).max(hi[1] - lo[1]) * k * 1.5,
            sin: (b[1] - a[1]) / len,
            cos: (b[0] - a[0]) / len,
        };
        let inside = c[0] > 0.0 && c[1] > 0.0 && c[0] < f.w as f32 && c[1] < f.h as f32;
        if !inside || next.size < 40.0 || iris <= 0.0 || scale <= 0.0 {
            return Ok(None);
        }
        Ok(Some((Eyes { mid, irises, lids, open, blink: (1..=12).contains(&self.head.closed), iris, scale, confidence }, next)))
    }
}

/// Converts eyes in the picture to a position in front of the screen.
///
/// Distance comes from the size of the whole face, which is measured far more steadily
/// than the tiny iris. The iris only tells how large this particular face really is.
pub struct Locator {
    /// Focal length as a share of the picture width.
    focal: f32,
    face_mm: f32,
    samples: u32,
}

impl Locator {
    pub fn new(fov_degrees: f32) -> Self {
        Self { focal: 0.5 / (fov_degrees.to_radians() / 2.0).tan(), face_mm: 0.0, samples: 0 }
    }

    pub fn locate(&mut self, e: &Eyes, w: usize, h: usize) -> Eye {
        // Half-closed lids hide part of the iris and would make it look smaller.
        if e.open || self.samples == 0 {
            let face_mm = e.scale / e.iris * IRIS_MM;
            self.samples += 1;
            // Average quickly at first, then keep refining slowly.
            let k = (1.0 / self.samples as f32).max(0.002);
            self.face_mm += (face_mm - self.face_mm) * k;
        }
        let f = self.focal * w as f32;
        let z = f * self.face_mm / e.scale;
        // The camera looks at the viewer, so its left is the viewer's right.
        Eye {
            x: -(e.mid[0] - w as f32 / 2.0) / f * z,
            y: (e.mid[1] - h as f32 / 2.0) / f * z,
            z,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_known_position() {
        let mut l = Locator::new(70.0);
        let f = 0.5 / 35f32.to_radians().tan() * 1920.0;
        // Iris and face as seen from 600 mm, 100 mm to the viewer's right.
        let px = f / 600.0;
        let mid = [960.0 - 100.0 * px, 540.0];
        let e = Eyes { mid, irises: mid, lids: 0.3, open: true, blink: false, iris: 11.7 * px, scale: 50.0 * px, confidence: 1.0 };
        let p = l.locate(&e, 1920, 1080);
        assert!((p.x - 100.0).abs() < 0.5 && p.y.abs() < 0.5 && (p.z - 600.0).abs() < 1.0, "{p:?}");
    }

    #[test]
    fn empty_picture_has_no_face() {
        let (y, uv) = (vec![90u8; 1280 * 720], vec![128u8; 1280 * 360]);
        let f = Frame { w: 1280, h: 720, stride: 1280, y: &y, uv: &uv, age: None };
        assert!(FaceTracker::new().unwrap().track(&f).unwrap().is_none());
    }

    /// Camera picture of a portrait placed at a known position and size, with sensor noise.
    /// Bytes of memory this process holds.
    #[cfg(target_os = "macos")]
    fn memory() -> u64 {
        unsafe {
            let mut u: libc::rusage_info_v2 = std::mem::zeroed();
            assert_eq!(libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, (&raw mut u).cast()), 0);
            u.ri_phys_footprint
        }
    }

    /// Says something only on a Mac with an M4 or newer, see `SAME`; GitHub's Macs are older.
    #[test]
    #[cfg(target_os = "macos")]
    fn looking_for_a_face_keeps_no_memory() {
        let mut t = FaceTracker::new().unwrap();
        let uv = vec![128u8; 1280 * 360];
        let mut look = |n: std::ops::Range<usize>| {
            for i in n {
                // As with a real camera, no picture is like another one.
                let y: Vec<u8> = (0..1280 * 720).map(|p| 60 + ((p * 7 + i * 13) % 61) as u8).collect();
                let f = Frame { w: 1280, h: 720, stride: 1280, y: &y, uv: &uv, age: None };
                t.find(&f).unwrap();
            }
        };
        look(0..10);
        let before = memory();
        look(10..70);
        let more = memory().saturating_sub(before) / 1_000_000;
        println!("60 pictures: {more} MB more");
        // It was 440 MB.
        assert!(more < 100, "{more} MB more after 60 pictures");
    }

    fn picture(im: &image::RgbImage, x: f32, y: f32, scale: f32, noise: f32, seed: u64) -> (Vec<u8>, Vec<u8>) {
        let (w, h) = (1920usize, 1080usize);
        let src = crate::img::Rgb::from_image(im);
        let at = |px: f32, py: f32| {
            let (sx, sy) = ((px - x) / scale, (py - y) / scale);
            if sx < 0.0 || sy < 0.0 || sx > src.w as f32 || sy > src.h as f32 {
                [0.35; 3]
            } else {
                src.bilinear(sx, sy)
            }
        };
        let mut rng = seed;
        let (mut luma, mut chroma) = (vec![0u8; w * h], vec![0u8; w * h / 2]);
        for j in 0..h {
            for i in 0..w {
                let [r, g, b] = at(i as f32 + 0.5, j as f32 + 0.5);
                rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let n = ((rng >> 40) as f32 / (1u32 << 24) as f32 - 0.5) * 3.46 * noise;
                luma[j * w + i] = (16.0 + 219.0 * (0.2126 * r + 0.7152 * g + 0.0722 * b) + n).clamp(0.0, 255.0) as u8;
                if i % 2 == 0 && j % 2 == 0 {
                    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                    chroma[j / 2 * w + i] = (128.0 + 224.0 * (b - y) / 1.8556) as u8;
                    chroma[j / 2 * w + i + 1] = (128.0 + 224.0 * (r - y) / 1.5748) as u8;
                }
            }
        }
        (luma, chroma)
    }

    #[test]
    fn measures_a_real_face() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/astronaut.png");
        let im = image::open(path).unwrap().to_rgb8();
        let mut t = FaceTracker::new().unwrap();
        let mut l = Locator::new(78.0);
        let mut see = |x: f32, scale: f32, seed: u64| {
            let (y, uv) = picture(&im, x, 40.0, scale, 3.0, seed);
            let f = Frame { w: 1920, h: 1080, stride: 1920, y: &y, uv: &uv, age: None };
            let e = t.track(&f).unwrap().expect("face not found");
            (e, l.locate(&e, 1920, 1080))
        };
        // Let the face size settle, collecting the tremble of a motionless face.
        let still: Vec<_> = (0..24).map(|i| see(400.0, 2.0, i)).collect();
        let tail = &still[4..];
        let spread = |f: &dyn Fn(&Eye) -> f32| {
            let m = tail.iter().map(|v| f(&v.1)).sum::<f32>() / tail.len() as f32;
            (tail.iter().map(|v| (f(&v.1) - m).powi(2)).sum::<f32>() / tail.len() as f32).sqrt()
        };
        let (sx, sy, sz) = (spread(&|e| e.x), spread(&|e| e.y), spread(&|e| e.z));
        let (e0, p0) = still[23];
        println!("face: iris {:.1} px, position {p0:.0?}, noise x {sx:.2} y {sy:.2} z {sz:.2} mm", e0.iris);

        // Sideways in steps, as a moving head would.
        let mut worst = 0f32;
        for i in 1..=10 {
            let (e, _) = see(400.0 + 20.0 * i as f32, 2.0, 100 + i);
            worst = worst.max((e.mid[0] - e0.mid[0] - 20.0 * i as f32).abs());
        }
        println!("sideways 200 px: largest error {worst:.2} px");
        assert!(worst < 3.0);

        // Closer: a face that is 20% larger is 1/1.2 of the distance away.
        let mut p = p0;
        for i in 1..=10 {
            p = see(600.0 - 15.0 * i as f32, 2.0 + 0.04 * i as f32, 200 + i).1;
        }
        println!("closer by 1.2: distance changed by {:.3}, expected 0.833", p.z / p0.z);
        assert!((p.z / p0.z - 0.833).abs() < 0.02);
        assert!(sx < 0.6 && sy < 0.6 && sz < 4.0);
    }

    #[test]
    fn head_is_found_in_any_position() {
        let shape: Vec<P3> = (0..25).map(|i| { let a = i as f32; [(a * 1.3).sin(), (a * 0.7).cos(), (a * 2.1).sin() * 0.5] }).collect();
        let (s, c) = 0.5f32.sin_cos();
        let (s2, c2) = 0.3f32.sin_cos();
        // Turned around two axes, 80 times as large, moved.
        let turn = [[c * c2, -s * c2, s2], [s, c, 0.0], [-c * s2, s * s2, c2]];
        let real = Pose { at: [120.0, 90.0, -8.0], size: 80.0, turn };
        let seen: Vec<P3> = shape.iter().map(|p| real.place(*p)).collect();
        let found = fit(&shape, &seen);
        assert!((found.size - 80.0).abs() < 0.05, "{}", found.size);
        let (a, b) = (real.place([0.2, -0.4, 0.9]), found.place([0.2, -0.4, 0.9]));
        assert!(square(sub(a, b)).sqrt() < 0.05, "{a:?} {b:?}");
    }

    /// Closes the eyes of the portrait with painted lids and compares both ways to find them.
    #[test]
    fn blinking_does_not_move_the_viewer() {
        let mut im = image::open(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/astronaut.png")).unwrap().to_rgb8();
        let mut t = FaceTracker::new().unwrap();
        let mut see = |im: &image::RgbImage, seed: u64| {
            let (y, uv) = picture(im, 400.0, 40.0, 2.0, 3.0, seed);
            t.track(&Frame { w: 1920, h: 1080, stride: 1920, y: &y, uv: &uv, age: None }).unwrap().expect("face")
        };
        let before: Vec<Eyes> = (0..30).map(|i| see(&im, i)).collect();
        let e = before[29];
        // Lids: skin taken from below each eye, drawn over the opening.
        let to_photo = |p: f32, o: f32| (p - o) / 2.0;
        let (mx, my) = (to_photo(e.irises[0], 400.0), to_photo(e.irises[1], 40.0));
        let iris = e.iris / 2.0;
        let half = iris * 63.0 / 11.7 / 2.0;
        for side in [-1.0f32, 1.0] {
            let cx = mx + side * half;
            for dy in -(iris * 0.9) as i32..=(iris * 0.6) as i32 {
                for dx in -(iris * 1.5) as i32..=(iris * 1.5) as i32 {
                    if (dx as f32 / (iris * 1.5)).powi(2) + (dy as f32 / (iris * 0.9)).powi(2) < 1.0 {
                        let (x, y) = ((cx + dx as f32) as u32, (my + dy as f32) as u32);
                        let skin = *im.get_pixel(x, (my + iris * 1.6) as u32);
                        im.put_pixel(x, y, skin);
                    }
                }
            }
        }
        let after: Vec<Eyes> = (0..8).map(|i| see(&im, 50 + i)).collect();
        let jump = |f: fn(&Eyes) -> [f32; 2]| {
            let mean = |v: &[Eyes]| [0, 1].map(|c| v.iter().map(|e| f(e)[c]).sum::<f32>() / v.len() as f32);
            let (a, b) = (mean(&before[20..]), mean(&after));
            (a[0] - b[0]).hypot(a[1] - b[1])
        };
        let (irises, head) = (jump(|e| e.irises), jump(|e| e.mid));
        println!("lids {:.2} -> {:.2}; jump between irises {irises:.2} px, by the head {head:.2} px", e.lids, after[7].lids);
        assert!(after[0].blink && !before[29].blink);
        assert!(head < 0.5 * irises, "{head}");
    }

    /// Time and processor load at the pace of a camera. Run with --ignored --nocapture.
    #[cfg(windows)]
    #[test]
    #[ignore = "measurement, takes some seconds"]
    fn cost_at_camera_pace() {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let used = || unsafe {
            let mut t = [FILETIME::default(); 4];
            let [a, b, kernel, user] = &mut t;
            GetProcessTimes(GetCurrentProcess(), a, b, kernel, user).unwrap();
            t[2..].iter().map(|t| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 * 1e-7).sum::<f64>()
        };
        match std::env::var("DEPTHPAPER_CORES").as_deref() {
            Ok("slow") => crate::desktop::economical(true),
            Ok("fast") => crate::desktop::economical(false),
            _ => {}
        }
        let im = image::open(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/astronaut.png")).unwrap().to_rgb8();
        let face = picture(&im, 400.0, 40.0, 2.0, 3.0, 1);
        let empty = (vec![90u8; 1920 * 1080], vec![128u8; 1920 * 540]);
        let mut t = FaceTracker::new().unwrap();
        for (what, (y, uv), n) in [("face", &face, 120), ("nobody", &empty, 180)] {
            let f = Frame { w: 1920, h: 1080, stride: 1920, y, uv, age: None };
            let mut ms = vec![];
            let mut from = (std::time::Instant::now(), used());
            for i in 0..n {
                // The first pictures and the quick search after losing a face do not count.
                if i == n - 90 {
                    from = (std::time::Instant::now(), used());
                }
                let t0 = std::time::Instant::now();
                t.track(&f).unwrap();
                ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                std::thread::sleep(std::time::Duration::from_secs_f64(0.0333).saturating_sub(t0.elapsed()));
            }
            let load = (used() - from.1) / from.0.elapsed().as_secs_f64() * 100.0;
            ms.sort_by(f64::total_cmp);
            println!("{what}: {:.1} ms (median), {:.1} ms (95%), {load:.0}% of one core", ms[n / 2], ms[n * 95 / 100]);
        }
    }
}
