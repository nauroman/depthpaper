//! Turns noisy, delayed eye measurements into a smooth movement of the picture.
//!
//! A camera delivers 30 to 60 positions per second, each several tens of milliseconds old. The
//! head can't be caught up with: a prediction for "now" is wrong at every start, stop and turn,
//! and its corrections shook the picture three times as much as the head itself moved. So the
//! picture follows later but softly, as if on a spring. How softly, the user decides.

use std::collections::VecDeque;

use crate::render::Eye;

/// Evens out the capture times of a camera.
///
/// Many drivers stamp pictures with the coarse 15.6 ms system tick although the sensor
/// itself runs like clockwork. A line through the recent stamps restores the real times.
pub struct Clock {
    /// Picture number and reported time.
    seen: VecDeque<(f64, f64)>,
    period: f64,
}

impl Clock {
    pub fn new(fps: f64) -> Self {
        Self { seen: VecDeque::new(), period: 1.0 / fps.clamp(5.0, 240.0) }
    }

    /// Takes the reported time of the next picture and returns the even one.
    pub fn even(&mut self, t: f64) -> f64 {
        let n = match self.seen.back() {
            Some(&(n, _)) => {
                let steps = ((t - self.fit(n)) / self.period).round().max(1.0);
                if steps > 15.0 {
                    self.seen.clear();
                }
                n + steps
            }
            None => 0.0,
        };
        self.seen.push_back((n, t));
        if self.seen.len() > 60 {
            self.seen.pop_front();
        }
        let even = self.fit(n);
        // The camera changed its rate, for example because it got dark: start over.
        if (even - t).abs() > 0.020 {
            self.seen.drain(..self.seen.len() - 1);
            return t;
        }
        even
    }

    /// Time of picture `n` on the line through all pictures seen.
    fn fit(&mut self, n: f64) -> f64 {
        let k = self.seen.len() as f64;
        let (mn, mt) = self.seen.iter().fold((0.0, 0.0), |a, s| (a.0 + s.0 / k, a.1 + s.1 / k));
        if self.seen.len() >= 20 {
            let (a, b) = self.seen.iter().fold((0.0, 0.0), |a, s| {
                (a.0 + (s.0 - mn) * (s.1 - mt), a.1 + (s.0 - mn).powi(2))
            });
            self.period = a / b;
        }
        mt + (n - mn) * self.period
    }
}

/// Constant-velocity Kalman filter for one axis. Units: mm, seconds.
#[derive(Clone, Copy, Debug)]
struct Axis {
    x: f64,
    v: f64,
    p: [[f64; 2]; 2],
    /// Measurement noise, standard deviation in mm.
    noise: f64,
    /// Typical head acceleration in mm/s².
    accel: f64,
}

impl Axis {
    fn new(noise: f64, accel: f64) -> Self {
        Self { x: 0.0, v: 0.0, p: [[1e6, 0.0], [0.0, 1e4]], noise, accel }
    }

    fn update(&mut self, z: f64, dt: f64) {
        self.x += self.v * dt;
        // Between two pictures the head speed changes by about accel * dt.
        let q = (self.accel * dt).powi(2);
        let [[a, b], [_, d]] = self.p;
        let (a, b, d) = (
            a + 2.0 * b * dt + d * dt * dt + q * dt * dt / 4.0,
            b + d * dt + q * dt / 2.0,
            d + q,
        );
        let s = a + self.noise * self.noise;
        let (k0, k1) = (a / s, b / s);
        let r = z - self.x;
        self.x += k0 * r;
        self.v += k1 * r;
        self.p = [[(1.0 - k0) * a, (1.0 - k0) * b], [(1.0 - k0) * b, d - k1 * b]];
    }
}

/// The usual smoothness, between 0 (none at all) and 1 (floats after the viewer).
pub const SMOOTH: f64 = 0.5;

/// How many times firmer the spring is than with the usual smoothness: 0.4 at the soft end.
/// Without any smoothness it is so firm that the picture is at its goal in every frame.
fn firmer(smooth: f64) -> f64 {
    (smooth / SMOOTH).powf(-1.3).min(1000.0)
}

/// Moves `x` with the speed `v` for `dt` seconds towards a goal that itself moves at the speed
/// `goes`, like an object on a critically damped spring: the speed never jumps, and nothing swings.
fn spring(x: &mut f64, v: &mut f64, goal: f64, goes: f64, hz: f64, dt: f64) {
    let w = std::f64::consts::TAU * hz;
    let (e, de) = (*x - (goal - goes * dt), *v - goes);
    let (k, fade) = (de + w * e, (-w * dt).exp());
    *x = goal + (e + k * dt) * fade;
    *v = goes + (de - w * k * dt) * fade;
}

#[derive(Clone, Copy, Debug)]
pub struct Tuning {
    /// Time from the light hitting the camera to the frame being visible, in seconds.
    pub lead: f64,
    /// Low-pass cut-off for a still head, in Hz.
    pub calm_hz: f64,
    /// The same for a moving head: how fast new measurements correct the running picture.
    pub move_hz: f64,
    /// Typical head acceleration in mm/s²; larger values react faster and tremble more.
    pub accel: f64,
    /// Measurement noise in mm; the distance is five times less certain.
    pub noise: f64,
    /// Below this speed in mm/s the head counts as still and nothing is predicted...
    pub sure_from: f64,
    /// ...and this much faster it counts as moving.
    pub sure_span: f64,
    /// Part of the speed used for prediction; below 1 it overshoots less when the head turns back.
    pub trust: f64,
    /// A slowly drifting head is followed faster once the picture is this many mm behind.
    pub gap: f64,
    /// See `SMOOTH`; there the values above count as they are.
    pub smooth: f64,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            lead: 0.024,
            calm_hz: 1.0,
            move_hz: 4.0,
            accel: 800.0,
            noise: 0.3,
            sure_from: 30.0,
            sure_span: 20.0,
            trust: 0.9,
            gap: 3.0,
            smooth: SMOOTH,
        }
    }
}

/// Follows the mouse, or anything else that needs no prediction to speak of.
pub struct Motion {
    axes: [Axis; 3],
    last: Option<f64>,
    /// Shown position, its speed, and when that was.
    out: Option<([f64; 3], [f64; 3], f64)>,
    pub tuning: Tuning,
}

/// How far a blink can shift the measured position, in mm: sideways, vertically, in distance.
/// Anything beyond that is real movement, so a moving head is followed even with closed eyes.
/// Measured on live blinks: about 1 mm sideways and vertically, up to 6 mm in distance.
pub const BLINK: [f64; 3] = [2.0, 2.5, 7.0];

/// After this time without a face the view drifts back to the resting position.
const LOST: f64 = 0.6;

impl Motion {
    pub fn new(tuning: Tuning) -> Self {
        Self { axes: Self::fresh(&tuning), last: None, out: None, tuning }
    }

    fn fresh(t: &Tuning) -> [Axis; 3] {
        [Axis::new(t.noise, t.accel), Axis::new(t.noise, t.accel), Axis::new(5.0 * t.noise, t.accel)]
    }

    /// Adds a measurement taken at time `t` (seconds, same clock as `at`).
    pub fn measure(&mut self, e: Eye, t: f64) {
        let z = [e.x as f64, e.y as f64, e.z as f64];
        let dt = self.last.map(|l| t - l);
        match dt {
            Some(dt) if dt <= 0.0 => return,
            Some(dt) if dt < LOST => {
                for (a, z) in self.axes.iter_mut().zip(z) {
                    a.update(z, dt);
                }
            }
            _ => {
                self.axes = Self::fresh(&self.tuning);
                for (a, z) in self.axes.iter_mut().zip(z) {
                    a.x = z;
                    a.p = [[a.noise * a.noise, 0.0], [0.0, 1e4]];
                }
            }
        }
        self.last = Some(t);
    }

    /// Eye position for a frame drawn at time `now`; `rest` is used while no face is seen.
    pub fn at(&mut self, now: f64, rest: Eye) -> Eye {
        let rest = [rest.x as f64, rest.y as f64, rest.z as f64];
        let (prev, speed_before, before) = self.out.unwrap_or((rest, [0.0; 3], now));
        let dt = (now - before).clamp(0.0, 0.1);
        let age = self.last.map_or(f64::MAX, |l| now - l);
        let (mut out, mut moving) = (prev, speed_before);
        let mut follow = |i: usize, target: f64, v: f64, hz: f64| spring(&mut out[i], &mut moving[i], target, v, hz, dt);
        if age > LOST {
            for i in 0..3 {
                follow(i, rest[i], 0.0, 0.5);
            }
        } else {
            // Do not extrapolate over a gap in the measurements.
            let ahead = (age + self.tuning.lead).min(0.12);
            let t = &self.tuning;
            let side = self.axes[0].v.hypot(self.axes[1].v);
            let behind = (self.axes[0].x - prev[0]).hypot(self.axes[1].x - prev[1]);
            let far = (self.axes[2].x - prev[2]).abs();
            let firm = firmer(t.smooth);
            // The distance is noisier, so it takes a clearer movement to count.
            for (i, (speed, behind, scale)) in
                [(side, behind, 1.0), (side, behind, 1.0), (self.axes[2].v.abs(), far, 3.0)].into_iter().enumerate()
            {
                let a = &self.axes[i];
                let sure = ((speed / scale - t.sure_from) / t.sure_span).clamp(0.0, 1.0);
                let late = (behind / scale / t.gap - 0.5).clamp(0.0, 1.0);
                let hz = t.calm_hz + (t.move_hz - t.calm_hz) * sure.max(late);
                // Without a spring every wrong prediction would be seen.
                let v = a.v * sure * t.trust / firm.max(1.0);
                follow(i, a.x + v * ahead, v * firm.min(1.0), hz * firm);
            }
        }
        self.out = Some((out, moving, now));
        Eye { x: out[0] as f32, y: out[1] as f32, z: out[2] as f32 }
    }
}

/// How the picture follows the head.
///
/// There is no difference between a still head and a moving one, and nothing sets in at a
/// certain speed: every such change could be seen as a jerk.
#[derive(Clone, Copy, Debug)]
pub struct Following {
    /// Measurement noise in mm.
    pub noise: f64,
    /// Typical head acceleration in mm/s², and how long it lasts in seconds.
    pub accel: f64,
    pub lasts: f64,
    /// See `SMOOTH`.
    pub smooth: f64,
}

impl Default for Following {
    fn default() -> Self {
        Self { noise: 0.55, accel: 500.0, lasts: 0.08, smooth: SMOOTH }
    }
}

impl Following {
    /// Firmness of the spring that pulls the picture, in Hz.
    fn firm(&self) -> f64 {
        (1.22 * firmer(self.smooth)).min(BRIDGE)
    }
}

/// Position, speed and acceleration of the head along one axis; the acceleration fades.
#[derive(Clone, Copy, Debug)]
struct Track {
    now: [f64; 3],
    p: [[f64; 3]; 3],
}

impl Track {
    fn new(x: f64, noise: f64) -> Self {
        Self { now: [x, 0.0, 0.0], p: [[noise * noise, 0.0, 0.0], [0.0, 1e4, 0.0], [0.0, 0.0, 1e6]] }
    }

    /// What `dt` seconds do to position, speed and acceleration.
    fn step(dt: f64, lasts: f64) -> [[f64; 3]; 3] {
        let e = (-dt / lasts).exp();
        [[1.0, dt, lasts * lasts * (dt / lasts - 1.0 + e)], [0.0, 1.0, lasts * (1.0 - e)], [0.0, 0.0, e]]
    }

    fn after(&self, dt: f64, lasts: f64) -> [f64; 3] {
        Self::step(dt, lasts).map(|r| r[0] * self.now[0] + r[1] * self.now[1] + r[2] * self.now[2])
    }

    /// A deviation of up to `slack` mm from the expected position is taken for a measuring error.
    fn update(&mut self, z: f64, dt: f64, slack: f64, f: &Following) {
        self.now = self.after(dt, f.lasts);
        let s = Self::step(dt, f.lasts);
        let times = |a: [[f64; 3]; 3], b: [[f64; 3]; 3]| a.map(|r| [0, 1, 2].map(|j| (0..3).map(|k| r[k] * b[k][j]).sum::<f64>()));
        let turned = [0, 1, 2].map(|i| [0, 1, 2].map(|j| s[j][i]));
        let mut p = times(times(s, self.p), turned);
        let new = f.accel * f.accel * (1.0 - s[2][2] * s[2][2]);
        let way = [dt * dt / 6.0, dt / 2.0, 1.0];
        for i in 0..3 {
            for j in 0..3 {
                p[i][j] += new * way[i] * way[j];
            }
        }
        let k = p.map(|r| r[0] / (p[0][0] + f.noise * f.noise));
        let r = z - self.now[0];
        let r = r - r.clamp(-slack, slack);
        for i in 0..3 {
            self.now[i] += k[i] * r;
            for j in 0..3 {
                self.p[i][j] = p[i][j] - k[i] * p[0][j];
            }
        }
    }
}

/// Where the picture is while it follows the head, sideways and vertically.
pub struct Head {
    tracks: [Track; 2],
    last: Option<f64>,
    /// So long the picture has been waiting for a face, in seconds. Pauses don't count.
    alone: f64,
    /// Since when the face is seen again.
    found: f64,
    /// Shown position, its speed, and when that was.
    out: Option<([f64; 2], [f64; 2], f64)>,
    /// From drawing a frame to its light, in seconds.
    lead: f64,
    pub following: Following,
}

/// The picture aims at where the head was this many seconds before the frame is seen. A usual
/// camera has just measured that, so nothing has to be predicted.
const LATE: f64 = 0.09;

/// Between two measurements the head is thought to go on, for so many seconds at most.
const GAP: f64 = 0.035;

/// Even without any smoothness the picture is not firmer than this, in Hz. It costs 0.02 s and
/// bridges the time between two pictures of the camera. Otherwise every new measurement would be
/// a small jerk, and the picture would shake twice as much as the head.
const BRIDGE: f64 = 15.0;

/// So long the picture stays where it is when the face is lost, for example because the viewer
/// looks aside. Then it glides back.
const HOLD: f64 = 3.0;

impl Head {
    pub fn new(lead: f64, following: Following) -> Self {
        Self { tracks: [Track::new(0.0, 1.0); 2], last: None, alone: 0.0, found: 0.0, out: None, lead, following }
    }

    /// Adds a measurement taken at time `t` (seconds, same clock as `at`). `blink`: closed lids
    /// distort the face in this picture.
    pub fn measure(&mut self, p: [f32; 2], t: f64, blink: bool) {
        let p = p.map(f64::from);
        match self.last.map(|l| t - l) {
            Some(dt) if dt <= 0.0 => return,
            Some(dt) if dt < LOST => {
                for ((a, z), slack) in self.tracks.iter_mut().zip(p).zip(BLINK) {
                    a.update(z, dt, if blink { slack } else { 0.0 }, &self.following);
                }
            }
            _ => {
                self.tracks = p.map(|x| Track::new(x, self.following.noise));
                self.found = t;
            }
        }
        self.last = Some(t);
        self.alone = 0.0;
    }

    /// Position for a frame drawn at time `now`. (0, 0) is the usual one.
    pub fn at(&mut self, now: f64) -> [f32; 2] {
        let f = &self.following;
        let (mut out, mut speed, before) = self.out.unwrap_or(([0.0; 2], [0.0; 2], now));
        let dt = (now - before).clamp(0.0, 0.1);
        self.alone += dt;
        let (goal, hz) = match self.last {
            Some(last) if self.alone <= HOLD => {
                let on = (now + self.lead - LATE - last).clamp(0.0, GAP);
                // The viewer may turn up somewhere else: the picture goes there without a jump.
                let since = (now - self.found).max(0.0);
                (self.tracks.map(|t| t.after(on, f.lasts)[0]), f.firm().min(1.2 + 20.0 * since * since))
            }
            _ => ([0.0; 2], 0.25),
        };
        for i in 0..2 {
            spring(&mut out[i], &mut speed[i], goal[i], 0.0, hz, dt);
        }
        self.out = Some((out, speed, now));
        out.map(|v| v as f32)
    }
}

/// One recorded measurement: when the picture was taken, when the result was ready, where the eyes were.
pub type Sample = (f64, f64, Eye);

#[derive(Clone, Copy, Debug)]
pub struct Score {
    /// So much later than the head the picture gets there, in ms.
    pub late: f64,
    /// How much the speed of the picture trembles, in mm/s: its difference from the mean of a
    /// quarter of a second. And the same for the head itself.
    pub shake: f64,
    pub head: f64,
    pub frames: usize,
}

/// Replays a recording as a 60 Hz display would have shown it.
pub fn replay(trace: &[Sample], lead: f64, following: Following) -> Score {
    let mut m = Head::new(lead, following);
    let mut clock = Clock::new(30.0);
    let (mut next, mut shown) = (0, vec![]);
    let mut now = trace[0].1;
    while now < trace[trace.len() - 1].0 - 0.1 {
        while next < trace.len() && trace[next].1 <= now {
            let e = trace[next].2;
            m.measure([e.x, e.y], clock.even(trace[next].0), false);
            next += 1;
        }
        let [x, y] = m.at(now);
        shown.push((now + lead, Eye { x, y, z: 0.0 }));
        now += 1.0 / 60.0;
    }
    score(&shown, trace)
}

/// Compares what was shown with where the head turned out to be at that moment.
pub fn score(shown: &[(f64, Eye)], trace: &[Sample]) -> Score {
    // Even capture times, this time knowing the pictures before and after.
    let mut clock = Clock::new(30.0);
    let numbers: Vec<f64> = trace.iter().map(|s| { clock.even(s.0); clock.seen.back().unwrap().0 }).collect();
    let times: Vec<f64> = (0..trace.len())
        .map(|i| {
            let r = i.saturating_sub(20)..(i + 21).min(trace.len());
            let k = r.len() as f64;
            let (mn, mt) = r.clone().fold((0.0, 0.0), |a, j| (a.0 + numbers[j] / k, a.1 + trace[j].0 / k));
            let (a, b) = r.fold((0.0, 0.0), |a, j| {
                (a.0 + (numbers[j] - mn) * (trace[j].0 - mt), a.1 + (numbers[j] - mn).powi(2))
            });
            mt + (numbers[i] - mn) * a / b
        })
        .collect();
    let mut truth: Vec<(usize, Eye)> = vec![];
    for i in 32..shown.len() {
        let t = shown[i].0;
        let j = times.partition_point(|s| *s < t);
        if j < 15 || j + 2 >= times.len() || times[j] - times[j - 1] > 0.1 {
            continue;
        }
        // Smooth curve through the four nearest measurements.
        let k = ((t - times[j - 1]) / (times[j] - times[j - 1])) as f32;
        let curve = |f: fn(&Eye) -> f32| {
            let v = [f(&trace[j - 2].2), f(&trace[j - 1].2), f(&trace[j].2), f(&trace[j + 1].2)];
            let (a, b) = ((v[2] - v[0]) / 2.0, (v[3] - v[1]) / 2.0);
            let (k2, k3) = (k * k, k * k * k);
            v[1] * (2.0 * k3 - 3.0 * k2 + 1.0) + a * (k3 - 2.0 * k2 + k) + v[2] * (3.0 * k2 - 2.0 * k3) + b * (k3 - k2)
        };
        truth.push((i, Eye { x: curve(|e| e.x), y: curve(|e| e.y), z: 0.0 }));
    }
    // The delay with which the picture is most like the head.
    let late = |n: usize| {
        let (mut k, mut error, mut time) = (0.0, 0.0, 0.0);
        for (i, e) in truth.iter().filter(|t| t.0 + n < shown.len()) {
            let (t, p) = shown[i + n];
            k += 1.0;
            error += (p.x - e.x).powi(2) as f64 + (p.y - e.y).powi(2) as f64;
            time += t - shown[*i].0;
        }
        (error / f64::max(k, 1.0), 1000.0 * time / f64::max(k, 1.0))
    };
    let late = (0..60).map(late).min_by(|a, b| a.0.total_cmp(&b.0)).unwrap().1;
    let head: Vec<(f64, Eye)> = truth.iter().map(|(i, e)| (shown[*i].0, *e)).collect();
    Score { late, shake: shake(shown), head: shake(&head), frames: truth.len() }
}

/// See `Score::shake`.
fn shake(way: &[(f64, Eye)]) -> f64 {
    const N: usize = 15;
    // Only between neighbouring frames; a still picture is not drawn again.
    let speed = |w: &[(f64, Eye)]| {
        let dt = w[1].0 - w[0].0;
        let k = if (0.004..0.03).contains(&dt) { 1.0 / dt } else { f64::NAN };
        [(w[1].1.x - w[0].1.x) as f64 * k, (w[1].1.y - w[0].1.y) as f64 * k]
    };
    let speeds: Vec<[f64; 2]> = way.windows(2).map(speed).collect();
    let off = |w: &[[f64; 2]]| [0, 1].map(|i| (w[N / 2][i] - w.iter().map(|v| v[i]).sum::<f64>() / N as f64).powi(2)).iter().sum::<f64>();
    let all: Vec<f64> = speeds.windows(N).map(off).filter(|v| v.is_finite()).collect();
    (all.iter().sum::<f64>() / all.len().max(1) as f64).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Repeatable pseudo-noise with a normal distribution.
    struct Noise(u64);
    impl Noise {
        fn next(&mut self) -> f64 {
            let mut s = 0.0;
            for _ in 0..12 {
                self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                s += (self.0 >> 33) as f64 / (1u64 << 31) as f64;
            }
            s - 6.0
        }
    }

    /// Runs a head path through a simulated camera; returns (true, shown) x per display frame.
    fn simulate(path: impl Fn(f64) -> f64, noise: f64, secs: f64, smooth: f64) -> Vec<(f64, f64)> {
        let (fps, late, display) = (30.0, 0.064, 1.0 / 60.0);
        let mut m = Head::new(display, Following { smooth, ..Default::default() });
        let mut rng = Noise(7);
        let (mut out, mut next) = (vec![], 0.0f64);
        for i in 0..(secs / display) as usize {
            let now = i as f64 * display;
            while next + late <= now {
                m.measure([(path(next) + noise * rng.next()) as f32, 0.0], next, false);
                next += 1.0 / fps;
            }
            out.push((path(now + display), m.at(now)[0] as f64));
        }
        out
    }

    #[test]
    fn still_head_does_not_tremble() {
        for smooth in [0.0, SMOOTH, 1.0] {
            let r = simulate(|_| 30.0, 0.25, 12.0, smooth);
            let tail = &r[400..];
            let step = tail.windows(2).map(|w| (w[1].1 - w[0].1).abs()).fold(0.0, f64::max);
            let mean = tail.iter().map(|v| v.1).sum::<f64>() / tail.len() as f64;
            println!("still, smoothness {smooth}: largest step {step:.4} mm, offset {:.3} mm", mean - 30.0);
            // A pixel of a large 4K monitor is 0.16 mm; the picture moves by a part of this step,
            // usually a fifth. Without smoothness the noise of the camera comes through.
            assert!(step < 0.4 && (smooth < SMOOTH || step < 0.03), "step {step}");
            assert!((mean - 30.0).abs() < 0.3);
        }
    }

    #[test]
    fn moving_head_is_followed_later_but_evenly() {
        // Leaning to each side once every 4 seconds, with the small unsteadiness of a real head.
        let turn = std::f64::consts::TAU;
        let path = |t: f64| 100.0 * (t * turn / 4.0).sin() + 1.5 * (t * turn * 2.7).sin() + 0.7 * (t * turn * 4.3).sin();
        let mut before = 0.0;
        for (smooth, most_late) in [(0.0, 0.11), (SMOOTH, 0.37), (1.0, 0.7)] {
            let r = simulate(path, 0.25, 20.0, smooth);
            let tail = &r[240..];
            let err = |s: usize| (0..tail.len() - 60).map(|i| (tail[i].0 - tail[i + s].1).powi(2)).sum::<f64>();
            let late = (0..60).min_by(|a, b| err(*a).total_cmp(&err(*b))).unwrap() as f64 / 60.0;
            let most = tail.iter().map(|v| v.1.abs()).fold(0.0, f64::max);
            let way = |f: fn(&(f64, f64)) -> f64| -> Vec<(f64, Eye)> {
                tail.iter().enumerate().map(|(i, v)| (i as f64 / 60.0, Eye { x: f(v) as f32, y: 0.0, z: 0.0 })).collect()
            };
            let (head, picture) = (shake(&way(|v| v.0)), shake(&way(|v| v.1)));
            println!("moving, smoothness {smooth}: {:.0} ms late, trembles {picture:.1} mm/s, the head {head:.1}, reaches {most:.0} of 100 mm", late * 1000.0);
            assert!(late > before && late < most_late, "{late}");
            // Without smoothness the noise of the camera is added to the head's own unsteadiness.
            assert!(picture < 1.5 * head && (smooth < SMOOTH || picture < 0.3 * head));
            assert!(most < 103.0);
            before = late;
        }
    }

    #[test]
    fn a_start_from_rest_is_no_jerk() {
        // 60 mm to the side within 0.6 s. The picture must neither rush nor swing past the end.
        let path = |t: f64| {
            let k = ((t - 3.0) / 0.6).clamp(0.0, 1.0);
            60.0 * k * k * (3.0 - 2.0 * k)
        };
        for smooth in [0.0, SMOOTH, 1.0] {
            let r = simulate(path, 0.0, 8.0, smooth);
            let speed = |f: fn(&(f64, f64)) -> f64| r.windows(2).map(|w| (f(&w[1]) - f(&w[0])).abs() * 60.0).fold(0.0, f64::max);
            let (head, picture) = (speed(|v| v.0), speed(|v| v.1));
            let over = r.iter().map(|v| v.1).fold(0.0, f64::max) - 60.0;
            println!("start, smoothness {smooth}: head {head:.0} mm/s, picture {picture:.0} mm/s, {over:.1} mm too far");
            assert!(picture < 1.1 * head && over < 0.5);
            assert!((r[r.len() - 1].1 - 60.0).abs() < 0.5);
        }
    }

    #[test]
    fn mouse_is_followed_as_softly_as_wanted() {
        // The pointer jumps by 100 mm and stops: how long until the picture is almost there?
        let run = |smooth: f64| {
            let mut m = Motion::new(Tuning { smooth, ..Default::default() });
            let (mut there, mut most) = (f64::MAX, 0f64);
            for i in 0..600 {
                let now = i as f64 / 60.0;
                let k = ((now - 2.0) / 0.3).clamp(0.0, 1.0) as f32;
                m.measure(Eye { x: 100.0 * k, y: 0.0, z: 600.0 }, now);
                let x = m.at(now, Eye { x: 0.0, y: 0.0, z: 600.0 }).x as f64;
                most = most.max(x);
                if x > 95.0 {
                    there = there.min(now - 2.0);
                }
            }
            println!("mouse, smoothness {smooth}: there after {there:.2} s, at most {most:.1} of 100 mm");
            (there, most)
        };
        let [quick, usual, soft] = [0.0, SMOOTH, 1.0].map(run);
        // Without smoothness it is there together with the pointer, which needs 0.3 s itself.
        assert!(quick.0 < 0.32 && usual.0 < 0.6 && soft.0 > 1.5 * usual.0 && soft.0 < 2.0);
        // Such a fast pointer makes it swing a little too far with the usual smoothness.
        assert!(quick.1 < 103.0 && usual.1 < 115.0 && soft.1 < 104.0);
    }

    #[test]
    fn clock_removes_coarse_ticks() {
        let (mut c, period) = (Clock::new(30.0), 0.033934);
        let mut worst = 0f64;
        for i in 0..400 {
            // Two pictures are lost on the way.
            if i == 150 || i == 260 {
                continue;
            }
            let real = 5.0 + i as f64 * period;
            let e = c.even((real / 0.015625).floor() * 0.015625);
            if i > 60 {
                worst = worst.max((e - (real - 0.0078)).abs());
            }
        }
        println!("clock: worst error {:.2} ms", worst * 1000.0);
        assert!(worst < 0.003, "{worst}");
    }

    #[test]
    fn blink_is_hardly_visible() {
        // Four pictures during which the face seems to jump by 2 mm.
        let shift = |known: bool| {
            let mut m = Head::new(0.024, Following::default());
            let mut most = 0f64;
            for i in 0..240 {
                let now = i as f64 / 60.0;
                if i % 2 == 0 {
                    let closed = (120..128).contains(&i);
                    m.measure([0.0, if closed { 22.0 } else { 20.0 }], now, closed && known);
                }
                let shown = m.at(now)[1] as f64;
                if i > 110 {
                    most = most.max((shown - 20.0).abs());
                }
            }
            most
        };
        println!("blink of 2 mm: picture moves {:.2} mm, now {:.2} mm", shift(false), shift(true));
        assert!(shift(true) < 0.1);
    }

    #[test]
    fn blink_does_not_stop_a_moving_head() {
        // Leaning 100 mm to each side; the eyes close for `n` pictures at different moments.
        // How far is the picture then from where it would be without the blink?
        let run = |start: usize, n: usize, known: bool| -> Vec<f64> {
            let mut m = Head::new(1.0 / 60.0, Following::default());
            (0..400)
                .map(|i| {
                    let now = i as f64 / 60.0;
                    if i % 2 == 0 {
                        let closed = (start..start + n).contains(&(i / 2));
                        // The picture was taken 64 ms ago.
                        let t = now - 0.064;
                        let x = 100.0 * (t * std::f64::consts::TAU / 2.5).sin() + if closed { 2.0 } else { 0.0 };
                        m.measure([x as f32, 0.0], t, closed && known);
                    }
                    m.at(now)[0] as f64
                })
                .collect()
        };
        let open = run(0, 0, false);
        let worst = |n: usize, known: bool| {
            let off = |start| run(start, n, known).iter().zip(&open).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
            (90..165).step_by(5).map(off).fold(0.0, f64::max)
        };
        for n in [4, 6, 12] {
            println!("blink of {n:2} pictures while moving: off by {:.1} mm, now {:.1} mm", worst(n, false), worst(n, true));
        }
        // What matters is that it stays bounded, however long the blink takes.
        assert!(worst(6, true) < 5.0 && worst(12, true) < 10.0);
    }

    #[test]
    fn a_lost_face_holds_the_picture_and_then_lets_it_glide_back() {
        let mut m = Head::new(0.024, Following::default());
        for i in 0..60 {
            m.measure([80.0, 10.0], i as f64 / 30.0, false);
            m.at(i as f64 / 30.0);
        }
        let mut last = m.at(2.0)[0];
        assert!((last - 80.0).abs() < 1.0);
        for i in 0..900 {
            let t = i as f64 / 60.0;
            let x = m.at(2.0 + t)[0];
            assert!((x - last).abs() < 1.5, "jump");
            assert!(t > 2.8 || (x - 80.0).abs() < 1.0, "left too early");
            last = x;
        }
        assert!(last.abs() < 0.5);
    }

    #[test]
    fn after_a_pause_the_picture_waits_for_the_camera() {
        let mut m = Head::new(0.024, Following::default());
        for i in 0..240 {
            m.measure([80.0, 10.0], i as f64 / 60.0, false);
            m.at(i as f64 / 60.0);
        }
        // Nothing is drawn for a minute, then the camera takes two seconds to open.
        for i in 0..120 {
            let x = m.at(64.0 + i as f64 / 60.0)[0];
            assert!((x - 80.0).abs() < 1.0, "left its place: {x}");
        }
        // The viewer sits elsewhere now: the picture goes there without a jump.
        let mut last = m.at(66.0)[0];
        for i in 0..180 {
            let now = 66.0 + i as f64 / 60.0;
            m.measure([20.0, 10.0], now, false);
            let x = m.at(now)[0];
            assert!((x - last).abs() < 3.0 && x > 19.0);
            last = x;
        }
        assert!((last - 20.0).abs() < 1.0);
    }
}
