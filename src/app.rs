//! The running wallpaper: ties together scene, tracking and window.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::again::{self, RELAUNCHED};
use crate::bake::{self, Baked};
use crate::camera::{self, Camera};
use crate::card;
use crate::desktop::{self, Command, Monitor, RECT, State, View};
use crate::face::{FaceTracker, Locator};
use crate::load::{Busy, Strain};
use crate::meter::Meter;
use crate::motion::{self, Clock, Following, Head, Motion, Sample, Tuning};
use crate::nn;
use crate::options::{self, Taste};
use crate::place;
use crate::progress::{self, Note};
use crate::render::{self, Eye, Gpu, Look, Renderer};
use crate::scene::BuildOptions;
use crate::welcome;
use crate::words::say;

/// What the picture follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Follow {
    /// The user has not decided yet.
    #[default]
    Undecided,
    Camera,
    Mouse,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub follow: Follow,
    /// Part of the camera name; empty = first real camera.
    pub camera: String,
    /// Horizontal field of view of the camera in degrees.
    pub camera_fov: f32,
    /// Used only when the camera does not report when a picture was taken, in seconds.
    pub camera_delay: f64,
    /// Relief strength; 1 = default.
    pub depth: f32,
    /// How far the farthest things go along with the head: 0 = not at all, 1 = all the way,
    /// as if they were infinitely far away.
    pub shift: f32,
    /// How softly the picture moves: 0 = not at all, 1 = floats after the viewer.
    pub smooth: f32,
    /// Monitors with the same photo are windows into one scene instead of showing it each.
    pub one_scene: bool,
    /// Pause while other programs keep the computer busy.
    pub step_back: bool,
    /// Monitor with the camera: 1 = main monitor, then left to right; 0 = the Mac's own display.
    pub camera_monitor: usize,
    /// How far the monitors at the side are turned towards the viewer, in degrees.
    pub side_turn: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { follow: Follow::Undecided, camera: String::new(), camera_fov: 78.0, camera_delay: 0.040, depth: 1.0, shift: 0.2, smooth: motion::SMOOTH as f32, one_scene: false, step_back: true, camera_monitor: if cfg!(target_os = "macos") { 0 } else { 1 }, side_turn: 0.0 }
    }
}

impl Settings {
    pub fn load() -> Self {
        match std::fs::read_to_string(place::settings_file()) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
                eprintln!("settings.json ignored: {e}");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    fn taste(&self) -> Taste {
        let percent = |v: f32, most: u32| ((v * 100.0).round().max(0.0) as u32).min(most);
        Taste {
            shift: percent(self.shift, 100),
            depth: percent(self.depth, options::MOST_DEPTH),
            smooth: percent(self.smooth, 100),
            one_scene: self.one_scene,
            step_back: self.step_back,
        }
    }

    fn save(&self) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let file = place::settings_file();
            if let Some(dir) = file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Err(e) = std::fs::write(&file, s) {
                eprintln!("cannot save {}: {e}", file.display());
            }
        }
    }
}

pub struct RunOptions {
    pub photo: Option<PathBuf>,
    pub window: bool,
    pub mouse: bool,
    /// Move the viewpoint in a slow circle; shows the effect and tests smoothness.
    pub demo: bool,
    /// Only this monitor; all of them otherwise.
    pub monitor: Option<usize>,
    /// Stop by itself after this time; for tests.
    pub seconds: Option<f32>,
    /// Ask at the first start whether the camera may be used. Without it the camera is used:
    /// whoever types the command has decided.
    pub ask: bool,
}

/// Where the viewer usually sits. The photo looks untouched from there.
struct Centre {
    first: Vec<Eye>,
    at: Option<Eye>,
    /// Distance of the viewer and how fast it changes, very smooth.
    away: (f32, f32),
}

impl Centre {
    fn new() -> Self {
        Self { first: vec![], at: None, away: (0.0, 0.0) }
    }

    /// Returns the position relative to the centre, or `None` while still measuring it.
    ///
    /// The camera sees the direction of the head very exactly, but its distance only by the size
    /// of the face, which also changes when the head turns or the lids close. Direction times
    /// distance is the position, so an unsteady distance would throw the picture about.
    fn relative(&mut self, e: Eye, dt: f32, blink: bool) -> Option<Eye> {
        let Some(c) = &mut self.at else {
            self.first.push(e);
            if self.first.len() < 20 {
                return None;
            }
            let median = |f: fn(&Eye) -> f32| {
                let mut v: Vec<f32> = self.first.iter().map(f).collect();
                v.sort_by(f32::total_cmp);
                v[v.len() / 2]
            };
            self.at = Some(Eye { x: median(|e| e.x), y: median(|e| e.y), z: median(|e| e.z) });
            self.away = (median(|e| e.z), 0.0);
            self.first.clear();
            return None;
        };
        let (z, speed) = self.away;
        let slack = if blink { motion::BLINK[2] as f32 } else { 0.0 };
        let off = z - e.z;
        let off = off - off.clamp(-slack, slack);
        // A critically damped spring of 1 Hz.
        let (w, dt) = (std::f32::consts::TAU, dt.clamp(0.0, 0.1));
        let (k, fade) = (speed + w * off, (-w * dt).exp());
        let z = z - off + (off + k * dt) * fade;
        self.away = (z, (speed - w * k * dt) * fade);
        let e = Eye { x: e.x / e.z * z, y: e.y / e.z * z, z };

        // Follow a changed sitting position slowly enough not to be noticed.
        let k = dt / 180.0;
        c.x += (e.x - c.x) * k;
        c.y += (e.y - c.y) * k;
        c.z += (e.z - c.z) * k;
        Some(Eye { x: e.x - c.x, y: e.y - c.y, z })
    }
}

/// The camera reports the end of the exposure; the picture shows its middle.
const EXPOSURE: f64 = 0.010;

/// Time from drawing a frame to its light, on the camera's clock, in seconds. Measured with
/// `depthpaper-engine latency` on a 60 Hz display, so errors in the camera's time stamps are included.
pub const LEAD: f64 = 0.024;

/// Where a monitor stands, seen from the one with the camera. Millimetres, x right, y down,
/// z towards the viewer.
#[derive(Clone, Copy, Debug)]
struct Seat {
    centre: [f32; 3],
    /// Cosine and sine of the angle it is turned by.
    turn: [f32; 2],
}

impl Seat {
    fn new(home: &Monitor, m: &Monitor, side_turn: f32) -> Self {
        // Pixels inside the first monitor have its pitch, those beyond it the other one's.
        let along = |from: (i32, i32), to: (i32, i32), mm: f32, mm2: f32| {
            let (size, size2) = ((from.1 - from.0) as f32, (to.1 - to.0) as f32);
            let d = (to.0 + to.1 - from.0 - from.1) as f32 / 2.0;
            let inside = d.abs().min(size / 2.0);
            d.signum() * (inside * mm / size + (d.abs() - inside) * mm2 / size2)
        };
        let (a, b) = (&home.rect, &m.rect);
        let x = along((a.left, a.right), (b.left, b.right), home.mm[0], m.mm[0]);
        let y = along((a.top, a.bottom), (b.top, b.bottom), home.mm[1], m.mm[1]);
        // Monitors above or below are not turned, only those at the side.
        let beside = b.left >= a.right || b.right <= a.left;
        let turn = if beside { side_turn.clamp(-80.0, 80.0).to_radians() } else { 0.0 };
        let half = m.mm[0] / 2.0;
        let side = x.signum();
        Self {
            // The inner edge stays where it is.
            centre: [x - side * half * (1.0 - turn.cos()), y, half * turn.sin()],
            turn: [turn.cos(), side * turn.sin()],
        }
    }

    /// Eye position for this monitor and the resting distance from it. The result is (0, 0)
    /// when the viewer sits as usual, so the photo is untouched then on every monitor.
    fn view(&self, e: Eye, rest: f32) -> (Eye, f32) {
        let local = |x: f32, y: f32, z: f32| {
            let d = [x - self.centre[0], y - self.centre[1], z - self.centre[2]];
            let [c, s] = self.turn;
            [d[0] * c + d[2] * s, d[1], (d[2] * c - d[0] * s).max(100.0)]
        };
        let (a, b) = (local(0.0, 0.0, rest), local(e.x, e.y, e.z));
        let k = b[2] / a[2];
        (Eye { x: b[0] - a[0] * k, y: b[1] - a[1] * k, z: b[2] }, a[2])
    }
}

/// Which part of a scene a monitor shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pane {
    /// Size of all monitors that share the scene, in millimetres and in pixels of this one.
    scene_mm: [f32; 2],
    scene_px: [f32; 2],
    /// Centre of this monitor, seen from the centre of all.
    place: [f32; 2],
    /// Width of this monitor in pixels.
    one: usize,
}

impl Pane {
    /// The monitor has the scene for itself.
    fn alone(m: &Monitor) -> Self {
        let (w, h) = m.pixels();
        Self { scene_mm: m.mm, scene_px: [w as f32, h as f32], place: [0.0; 2], one: w }
    }

    /// All monitors are windows into one scene.
    fn together(all: &[(Monitor, Seat)]) -> Vec<Self> {
        let edge = |i: usize, side: f32| all.iter().map(move |(m, s)| s.centre[i] + side * m.mm[i] / 2.0);
        let low = [0, 1].map(|i| edge(i, -1.0).fold(f32::MAX, f32::min));
        let high = [0, 1].map(|i| edge(i, 1.0).fold(f32::MIN, f32::max));
        // One prepared scene has to do for all, so all count with the pitch of the finest one.
        let pitch = all.iter().map(|(m, _)| m.pixels().0 as f32 / m.mm[0]).fold(0.0, f32::max);
        let one = all.iter().map(|(m, _)| m.mm[0] * pitch).fold(0.0, f32::max) as usize;
        let scene_mm = [0, 1].map(|i| high[i] - low[i]);
        all.iter()
            .map(|(_, s)| Self {
                scene_mm,
                scene_px: scene_mm.map(|v| v * pitch),
                place: [0, 1].map(|i| s.centre[i] - (low[i] + high[i]) / 2.0),
                one,
            })
            .collect()
    }

    fn options(&self, photo: &std::path::Path) -> BuildOptions {
        let [w, h] = self.scene_px;
        if w as usize == self.one {
            return BuildOptions::for_screen(self.one, h as usize);
        }
        shared_scene(photo, [w, h], self.one)
    }
}

/// A scene for several monitors with `px` pixels altogether and `one` across a single one.
/// It gets no more pixels than the photo has: they would only cost time and memory.
pub fn shared_scene(photo: &std::path::Path, [w, h]: [f32; 2], one: usize) -> BuildOptions {
    let k = image::image_dimensions(photo).map_or(1.0, |(pw, ph)| (pw as f32 / w).min(ph as f32 / h).min(1.0));
    let round = |v: f32| (v * k / 8.0).round().max(1.0) as usize * 8;
    BuildOptions::for_screens(round(w), round(h), round(one as f32))
}

/// A prepared scene on its way to a monitor. `turn` counts the orders: only the newest one
/// for a monitor matters, the user may change their mind while a photo is being prepared.
struct Delivery {
    turn: u32,
    pane: Pane,
    scene: Result<Baked>,
}

/// State of one monitor.
struct Side {
    monitor: Monitor,
    seat: Seat,
    head: Mutex<Head>,
    mouse: Mutex<Motion>,
    /// Windows cover the desktop here: nothing is drawn.
    hidden: AtomicBool,
    ready: AtomicBool,
    /// The newest order for this monitor and the newest answered one, see `Delivery`.
    ordered: AtomicU32,
    answered: AtomicU32,
    /// What is ordered: two monitors may wait for the same scene.
    job: Mutex<String>,
}

struct Shared {
    sides: Vec<Side>,
    centre: Mutex<Centre>,
    clock: Instant,
    /// Nobody sees the desktop: camera and drawing are off.
    paused: AtomicBool,
    /// Other programs keep the computer busy: the picture stands still and the camera is off.
    stepped_back: AtomicBool,
    /// Because of what, and since when.
    busy: Mutex<Option<(Busy, f64)>>,
    /// Whether it may do so, see `Settings::step_back`.
    step_back: AtomicBool,
    mouse: AtomicBool,
    /// Camera is open and delivers pictures.
    camera_on: AtomicBool,
    /// Why it is not, if it should be.
    camera_trouble: Mutex<Option<State>>,
    pictures: AtomicU32,
    faces: AtomicU32,
    quit: AtomicBool,
    /// The desktop shows a plain colour.
    no_picture: AtomicBool,
    /// The scene that is being prepared, see `Side::job`.
    building: Mutex<String>,
    /// Relief strength, shift and smoothness (see `Settings`), as bits of an f32.
    depth: AtomicU32,
    shift: AtomicU32,
    smooth: AtomicU32,
    /// Measured positions with their times; kept only during timed test runs.
    log: Option<Mutex<Vec<Sample>>>,
}

impl Shared {
    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    fn waits(&self, s: &Side) -> bool {
        s.answered.load(Ordering::Relaxed) != s.ordered.load(Ordering::Relaxed)
    }

    /// What the desktop tells while a photo is being prepared, or while the picture stands still
    /// because other programs need the computer.
    fn cards(&self) -> Vec<(Monitor, Note)> {
        let (progress, coming) = (progress::now(), if nn::ready() { None } else { nn::percent() });
        let busy = self.busy.lock().unwrap().filter(|(_, since)| self.now() - since > UNTOLD).map(|(by, _)| progress::paused(by));
        let building = self.building.lock().unwrap();
        let note = |s: &Side| match (progress, coming) {
            _ if !self.waits(s) => busy.clone().filter(|_| s.ready.load(Ordering::Relaxed)),
            (None, None) => None,
            (Some(p), _) if *s.job.lock().unwrap() == *building => Some(p.note()),
            (None, Some(percent)) => Some(progress::downloading(percent)),
            _ => Some(progress::next_in_line()),
        };
        self.sides.iter().filter_map(|s| Some((s.monitor, note(s)?))).collect()
    }

    fn state(&self) -> State {
        if self.no_picture.load(Ordering::Relaxed) {
            State::NoPicture
        } else if self.sides.iter().all(|s| !s.ready.load(Ordering::Relaxed)) {
            State::Preparing
        } else if self.stepped_back.load(Ordering::Relaxed) {
            State::SteppedBack
        } else if self.paused.load(Ordering::Relaxed) {
            State::Resting
        } else if self.mouse.load(Ordering::Relaxed) {
            State::Mouse
        } else {
            self.camera_trouble.lock().unwrap().unwrap_or(State::Camera)
        }
    }
}

#[cfg(target_os = "macos")]
use crate::camera::refused;

/// Whether Windows refuses the camera to this program.
#[cfg(windows)]
fn refused(e: &anyhow::Error) -> bool {
    use windows::Win32::Foundation::E_ACCESSDENIED;
    e.chain().any(|c| c.downcast_ref::<windows::core::Error>().is_some_and(|w| w.code() == E_ACCESSDENIED))
}

fn track(s: Arc<Shared>, set: Settings) -> Result<()> {
    camera::init_thread()?;
    while !nn::ready() {
        if s.quit.load(Ordering::Relaxed) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let mut faces = FaceTracker::new()?;
    let want = (!set.camera.is_empty()).then_some(set.camera.as_str());
    let mut locator = Locator::new(set.camera_fov);
    let mut told = false;
    while !s.quit.load(Ordering::Relaxed) {
        if s.paused.load(Ordering::Relaxed) || s.mouse.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(150));
            continue;
        }
        let mut cam = match Camera::open(want) {
            Ok(c) => c,
            Err(e) => {
                let blocked = refused(&e);
                *s.camera_trouble.lock().unwrap() = Some(if blocked { State::CameraBlocked } else { State::NoCamera });
                if !told {
                    eprintln!("camera: {e:#}");
                    desktop::notify(if blocked && cfg!(target_os = "macos") {
                        say(
                            "macOS does not let DepthPaper use the camera. Choose Allow the Camera in the menu of this icon. Until then the picture follows the mouse.",
                            "macOS не разрешает DepthPaper использовать камеру. Выберите «Разрешить камеру» в меню этого значка. Пока картинка следует за мышью.",
                        )
                    } else if blocked {
                        say(
                            "Windows does not let DepthPaper use the camera. Choose Allow the Camera in the menu of this icon. Until then the picture follows the mouse.",
                            "Windows не разрешает DepthPaper использовать камеру. Выберите «Разрешить камеру» в меню этого значка. Пока картинка следует за мышью.",
                        )
                    } else {
                        say(
                            "No camera found. The picture follows the mouse for now; you can connect a camera at any time.",
                            "Камера не найдена. Пока картинка следует за мышью; камеру можно подключить в любой момент.",
                        )
                    });
                    told = true;
                }
                for _ in 0..30 {
                    if !s.quit.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                continue;
            }
        };
        told = false;
        *s.camera_trouble.lock().unwrap() = None;
        eprintln!("camera: {} {}x{} at {:.0} fps", cam.name, cam.w, cam.h, cam.fps);
        s.camera_on.store(true, Ordering::Relaxed);
        if s.log.is_some() {
            desktop::notify("Tracking test. Lean slowly to the left, to the right and closer to the screen.");
        }
        let mut last = s.now();
        let mut clock = Clock::new(cam.fps as f64);
        while !(s.quit.load(Ordering::Relaxed) || s.paused.load(Ordering::Relaxed) || s.mouse.load(Ordering::Relaxed)) {
            let (w, h) = (cam.w, cam.h);
            let (mut arrived, mut taken) = (0.0, 0.0);
            let got = cam.next(|f| {
                arrived = s.now();
                taken = arrived - f.age.map_or(set.camera_delay, |a| a + EXPOSURE);
                faces.track(f)
            });
            let eyes = match got {
                Ok(Some(r)) => r?,
                Ok(None) => continue,
                Err(e) => {
                    eprintln!("camera: {e:#}");
                    break;
                }
            };
            s.pictures.fetch_add(1, Ordering::Relaxed);
            let even = clock.even(taken);
            if let Some(e) = eyes {
                s.faces.fetch_add(1, Ordering::Relaxed);
                let p = locator.locate(&e, w, h);
                let dt = (arrived - last) as f32;
                let rel = s.centre.lock().unwrap().relative(p, dt, e.blink);
                if let Some(r) = rel {
                    for side in &s.sides {
                        side.head.lock().unwrap().measure([r.x, r.y], even, e.blink);
                    }
                    if let Some(log) = &s.log {
                        log.lock().unwrap().push((taken, s.now(), Eye { z: p.z, ..r }));
                    }
                }
            }
            last = arrived;
        }
        if s.log.is_some() {
            eprintln!("camera pictures skipped because newer ones were waiting: {}", cam.skipped);
        }
        s.camera_on.store(false, Ordering::Relaxed);
    }
    Ok(())
}

/// Watches how busy other programs keep the computer. Has its own thread, because the first
/// question to Windows takes a second.
/// A pause as short as this is not worth a card on the desktop, in seconds.
const UNTOLD: f64 = 5.0;

fn watch_load(s: Arc<Shared>) {
    let mut meter = Meter::new();
    let mut strain = Strain::default();
    while !s.quit.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_secs(1));
        let back = s.stepped_back.load(Ordering::Relaxed);
        // Nothing to save while the desktop is covered anyway.
        if !s.step_back.load(Ordering::Relaxed) || (s.paused.load(Ordering::Relaxed) && !back) {
            strain = Strain::default();
            s.stepped_back.store(false, Ordering::Relaxed);
            *s.busy.lock().unwrap() = None;
            continue;
        }
        let load = meter.look();
        if strain.look(load, s.now()) != back {
            let what = if strain.on { "the computer is busy, paused" } else { "the computer is calm again" };
            eprintln!("{} {what}: other programs use {:.0} % of the processor, {:.0} % of the graphics card", desktop::time(), load.processor, load.graphics);
            s.stepped_back.store(strain.on, Ordering::Relaxed);
            *s.busy.lock().unwrap() = strain.on.then(|| (load.most(), s.now()));
        }
    }
}

/// How long the picture waits for the camera before it follows the mouse, in seconds.
const PATIENCE: f32 = 4.0;

/// Time to change between following the head and following the mouse, in seconds.
const CHANGE: f32 = 1.2;

/// The picture does not stop dead when a pause begins: it runs out within this time, in seconds.
const RUN_OUT: f32 = 0.8;

/// How far something goes in `t` seconds that starts with speed 1 and runs out softly.
fn run_out(t: f32) -> f32 {
    let k = (t / RUN_OUT).clamp(0.0, 1.0);
    RUN_OUT / 3.0 * (1.0 - (1.0 - k).powi(3))
}

/// Keeps the view inside what the scene can show; the limit is approached softly.
/// For the relief that follows the mouse; the window has `Look::inside`.
fn limit(e: Eye, depth: f32) -> Eye {
    let reach = 230.0 / depth.max(0.1);
    let r = e.x.hypot(e.y);
    let k = if r > 1e-3 { reach * (r / reach).tanh() / r } else { 1.0 };
    Eye { x: e.x * k, y: e.y * k, z: e.z }
}

struct Screen {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    gpu: Gpu,
}

impl Screen {
    fn new(view: View) -> Result<Self> {
        let instance = render::instance();
        // SAFETY: the window lives until the process ends; see desktop::start.
        let surface = unsafe { instance.create_surface_unsafe(view.target()?) }
            .map_err(|e| anyhow!("cannot draw into the window: {e}"))?;
        let gpu = Gpu::new(instance, Some(&surface))?;
        let caps = surface.get_capabilities(&gpu.adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.has_srgb_suffix())
            .or(caps.formats.first().copied())
            .context("the GPU cannot show pictures in this window")?;
        let (w, h) = view.pixels()?;
        let mut config = surface
            .get_default_config(&gpu.adapter, w.max(1), h.max(1))
            .context("unsupported window surface")?;
        config.format = format;
        config.present_mode = wgpu::PresentMode::Fifo;
        config.desired_maximum_frame_latency = 1;
        surface.configure(&gpu.device, &config);
        Ok(Self { surface, config, gpu })
    }

    /// Waits until the display can take the next frame. `None`: nothing to draw into.
    fn next_frame(&self) -> Result<Option<wgpu::SurfaceTexture>> {
        use wgpu::CurrentSurfaceTexture as T;
        // Looking for the window leaves Objective-C objects behind, every frame.
        #[cfg(target_os = "macos")]
        let texture = objc2::rc::autoreleasepool(|_| self.surface.get_current_texture());
        #[cfg(not(target_os = "macos"))]
        let texture = self.surface.get_current_texture();
        match texture {
            T::Success(f) | T::Suboptimal(f) => Ok(Some(f)),
            T::Timeout | T::Occluded => Ok(None),
            T::Outdated => {
                self.surface.configure(&self.gpu.device, &self.config);
                Ok(None)
            }
            T::Lost | T::Validation => bail!("the window surface was lost"),
        }
    }
}

/// Builds or loads the scene in the background.
fn load(shared: &Arc<Shared>, i: usize, photo: PathBuf, pane: Pane, turn: u32, tx: mpsc::Sender<Delivery>) {
    // One after the other: monitors with the same photo then share one finished scene.
    static BUSY: Mutex<()> = Mutex::new(());
    let options = pane.options(&photo);
    let job = format!("{} {options:?}", photo.display());
    *shared.sides[i].job.lock().unwrap() = job.clone();
    shared.sides[i].ordered.store(turn, Ordering::Relaxed);
    let shared = shared.clone();
    std::thread::spawn(move || {
        while !nn::ready() {
            std::thread::sleep(Duration::from_millis(200));
        }
        let _one = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        if shared.sides[i].ordered.load(Ordering::Relaxed) != turn {
            return;
        }
        *shared.building.lock().unwrap() = job;
        let wanted = || shared.sides[i].ordered.load(Ordering::Relaxed) == turn;
        let scene = bake::open_apart(&photo, options, wanted);
        let _ = tx.send(Delivery { turn, pane, scene });
    });
}

/// What a monitor's thread leaves behind.
#[derive(Default)]
struct Drawn {
    frames: Stats,
    /// Predicted eye positions with the time they were meant for.
    predicted: Vec<(f64, Eye)>,
}

/// Draws one monitor until the program ends. Every monitor has its own thread and its own
/// GPU device, so that monitors with different refresh rates never wait for each other.
/// `strict`: a photo that cannot be shown is an error; otherwise the next one may be better.
fn show(
    shared: &Shared,
    i: usize,
    view: View,
    scenes: mpsc::Receiver<Delivery>,
    demo: bool,
    strict: bool,
) -> Result<Drawn> {
    #[cfg(target_os = "macos")]
    desktop::urgent();
    let side = &shared.sides[i];
    let m = &side.monitor;
    let mut out = Drawn::default();
    let mut screen: Option<Screen> = None;
    let mut renderer: Option<Renderer> = None;
    let mut pane = Pane::alone(m);
    // How far the picture has changed from the relief (0) to the window (1).
    let mut change = 0f32;
    let mut before = Instant::now();
    let mut waiting: Option<Instant> = None;
    // After a pause the picture glides from where it stood to where it belongs.
    let (mut asleep, mut glide): (bool, Option<(Eye, Instant)>) = (false, None);
    let mut shown: Option<(Eye, f32, [u32; 2], f32)> = None;
    // Speed of the picture in mm/s and when it was drawn; from where and when it runs out.
    let mut pace = ([0f32; 2], Instant::now());
    let mut stopping: Option<(Eye, [f32; 2], Instant)> = None;

    while !shared.quit.load(Ordering::Relaxed) {
        let delivery = scenes.try_recv();
        if let Ok(d) = &delivery {
            side.answered.store(d.turn, Ordering::Relaxed);
        }
        match delivery {
            Ok(d) if d.turn != side.ordered.load(Ordering::Relaxed) => {}
            Ok(Delivery { pane: p, scene: Ok(baked), .. }) => {
                pane = p;
                if screen.is_none() {
                    screen = Some(Screen::new(view)?);
                }
                let s = screen.as_ref().unwrap();
                // What is on the screen stays there; its memory is free before the next one comes.
                drop(renderer.take());
                renderer = Some(Renderer::new(&s.gpu, s.config.format, &baked));
                shown = None;
                side.ready.store(true, Ordering::Relaxed);
                eprintln!("monitor {}: scene ready after {:.1} s", i + 1, shared.now());
            }
            Ok(Delivery { scene: Err(e), .. }) => {
                desktop::notify(say(
                    "DepthPaper could not prepare this wallpaper. Your normal wallpaper stays until you choose another picture.",
                    "Не удалось подготовить эти обои. Пока вы не выберете другую фотографию, останутся обычные обои.",
                ));
                if strict && renderer.is_none() {
                    return Err(e);
                }
                eprintln!("monitor {}: no scene: {e:#}", i + 1);
            }
            Err(_) => {}
        }
        let (Some(s), Some(r)) = (&screen, &renderer) else {
            std::thread::sleep(Duration::from_millis(30));
            continue;
        };
        let hidden = side.hidden.load(Ordering::Relaxed);
        if !hidden {
            asleep |= stopping.take().is_some();
        } else if let (None, Some(s)) = (&stopping, &shown) {
            let speed = if pace.1.elapsed().as_secs_f32() < 0.1 { pace.0 } else { [0.0; 2] };
            stopping = Some((s.0, speed, Instant::now()));
        }
        if hidden && stopping.is_none_or(|s| s.2.elapsed().as_secs_f32() > RUN_OUT) {
            out.frames.break_here();
            waiting = None;
            asleep = true;
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        if std::mem::take(&mut asleep) {
            glide = shown.map(|s| (s.0, Instant::now()));
        }
        glide = glide.filter(|g| g.1.elapsed().as_secs_f32() < CHANGE);

        // The camera needs a moment to open. Until then the picture waits instead of turning
        // after the mouse, unless it is known that no camera will come.
        if shared.camera_on.load(Ordering::Relaxed) {
            waiting = None;
        } else {
            waiting.get_or_insert_with(Instant::now);
        }
        let by_mouse = shared.mouse.load(Ordering::Relaxed)
            || waiting.is_some_and(|t| {
                t.elapsed().as_secs_f32() > PATIENCE || shared.camera_trouble.lock().unwrap().is_some()
            });
        let goal = if by_mouse && !demo { 0.0 } else { 1.0 };
        let step = if shown.is_some() { before.elapsed().as_secs_f32() / CHANGE } else { 1.0 };
        before = Instant::now();
        change += (goal - change).clamp(-step, step);
        let part = change * change * (3.0 - 2.0 * change);
        let smooth = f32::from_bits(shared.smooth.load(Ordering::Relaxed)).clamp(0.0, 1.0) as f64;
        side.head.lock().unwrap().following.smooth = smooth;
        side.mouse.lock().unwrap().tuning.smooth = smooth;

        let rest = shared.centre.lock().unwrap().at.map_or(600.0, |c| c.z.clamp(300.0, 1200.0));
        let bits = [&shared.depth, &shared.shift].map(|v| v.load(Ordering::Relaxed));
        let [depth, shift] = bits.map(f32::from_bits);
        let window = Look::window(m.mm, depth, shift).of(pane.scene_mm, pane.place);
        let mut look = Look::relief(m.mm, depth).of(pane.scene_mm, pane.place).towards(window, part);
        if demo {
            let now = shared.now();
            let a = now * std::f64::consts::TAU / 5.0;
            side.head.lock().unwrap().measure([110.0 * a.sin() as f32, 35.0 * (a * 2.0).sin() as f32], now, false);
        } else if by_mouse {
            let (cx, cy) = desktop::cursor();
            let (hw, hh) = (m.w() as f32 / 2.0, m.h() as f32 / 2.0);
            let x = ((cx - m.rect.left) as f32 / hw - 1.0).clamp(-1.0, 1.0) * 130.0;
            let y = ((cy - m.rect.top) as f32 / hh - 1.0).clamp(-1.0, 1.0) * 80.0;
            side.mouse.lock().unwrap().measure(Eye { x, y, z: 600.0 }, shared.now());
        }
        // Eye position for a frame drawn right now: measured, and as this monitor sees it.
        let place = || {
            let now = shared.now();
            let mouse = limit(side.mouse.lock().unwrap().at(now, Eye { x: 0.0, y: 0.0, z: 600.0 }), depth);
            // The head counts as always equally far away. Its distance is measured too coarsely:
            // it would stretch and shrink the picture all the time.
            let [x, y] = side.head.lock().unwrap().at(now);
            let e = Eye { x, y, z: rest };
            let (local, from) = side.seat.view(e, rest);
            let head = Look { rest: from, ..window }.inside(r.margin(), local);
            let mix = |a: f32, b: f32| a + (b - a) * part;
            let mut eye = Eye { x: mix(mouse.x, head.x), y: mix(mouse.y, head.y), z: mix(from, head.z) };
            if let Some((stood, since)) = glide {
                let k = (since.elapsed().as_secs_f32() / CHANGE).min(1.0);
                let k = k * k * (3.0 - 2.0 * k);
                eye = Eye { x: stood.x + (eye.x - stood.x) * k, y: stood.y + (eye.y - stood.y) * k, z: stood.z + (eye.z - stood.z) * k };
            }
            if let Some((from, speed, since)) = stopping {
                let t = run_out(since.elapsed().as_secs_f32());
                eye = Eye { x: from.x + speed[0] * t, y: from.y + speed[1] * t, z: from.z };
            }
            (now + LEAD, e, eye, from)
        };

        // A still head costs nothing: draw only what would look different.
        if let Some((p, lean, was, part_was)) = shown {
            let (_, _, eye, from) = place();
            // Only for a monitor turned to the viewer: there a step aside changes the distance too.
            let closer = (lean - from / eye.z).abs() * look.far;
            if was == bits && part_was == part && (p.x - eye.x).abs() < 0.02 && (p.y - eye.y).abs() < 0.02 && closer < 6.5e-5 {
                out.frames.break_here();
                std::thread::sleep(Duration::from_millis(4));
                continue;
            }
        }
        // First wait for the display, then ask where the eyes are: the freshest position.
        let Some(frame) = s.next_frame()? else {
            std::thread::sleep(Duration::from_millis(8));
            continue;
        };
        let (at, seen, eye, from) = place();
        look.rest = from;
        if shared.log.is_some() && !by_mouse {
            out.predicted.push((at, seen));
        }
        r.draw(&s.gpu, &frame.texture.create_view(&Default::default()), &look, eye);
        s.gpu.queue.present(frame);
        if shown.is_none() {
            desktop::show(view);
        }
        if let Some((was, ..)) = shown {
            let dt = pace.1.elapsed().as_secs_f32().max(1e-3);
            pace = ([(eye.x - was.x) / dt, (eye.y - was.y) / dt], Instant::now());
        }
        shown = Some((eye, from / eye.z, bits, part));
        out.frames.add();
    }
    Ok(out)
}

/// Prepares a start without a console, usually while Windows is still signing in: sends all
/// messages to `cache/run.log` and waits for the desktop. Returns false if there is nothing
/// to do because the wallpaper is running already.
pub fn go_to_background() -> Result<bool> {
    let again = std::env::var(RELAUNCHED).ok();
    if again.is_none() && desktop::is_running() {
        desktop::greet_running();
        return Ok(false);
    }
    let dir = place::cache();
    std::fs::create_dir_all(&dir)?;
    let log = dir.join("run.log");
    if again.is_none() {
        // The log before this one tells why the program stopped, if it did.
        let _ = std::fs::rename(&log, dir.join("run.old.log"));
    }
    desktop::messages_to(std::fs::File::options().create(true).append(true).open(&log)?)?;
    match again {
        None => eprintln!(
            "{} DepthPaper {} started, {}",
            desktop::time(),
            env!("CARGO_PKG_VERSION"),
            place::package().unwrap_or("not installed from a package")
        ),
        Some(why) => eprintln!("{} started again: {why}", desktop::time()),
    }
    let started = Instant::now();
    let pictures = || desktop::monitors().iter().all(|m| desktop::wallpaper(m).is_some());
    if !wait_for(desktop::is_there, Duration::from_secs(120), Duration::from_millis(500)) {
        eprintln!("the desktop is still missing after {:.0} s", started.elapsed().as_secs_f32());
    } else if !wait_for(pictures, Duration::from_secs(5), Duration::from_millis(500)) {
        eprintln!("the desktop has no wallpaper picture");
    } else if started.elapsed() > Duration::from_millis(400) {
        eprintln!("waited {:.1} s for the desktop", started.elapsed().as_secs_f32());
    }
    Ok(true)
}

/// Repeats a check until it succeeds or the time is over.
fn wait_for(check: impl Fn() -> bool, limit: Duration, pause: Duration) -> bool {
    let started = Instant::now();
    loop {
        if check() {
            return true;
        }
        if started.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(pause);
    }
}

pub fn run(o: RunOptions) -> Result<()> {
    desktop::use_real_pixels();
    // A copy that starts itself again needs a moment to go away.
    let patience = Instant::now();
    while desktop::is_running() {
        if std::env::var_os(RELAUNCHED).is_none() || patience.elapsed() > Duration::from_secs(10) {
            bail!("DepthPaper is already running; stop it with: depthpaper-engine stop");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let all = desktop::monitors();
    let mut set = Settings::load();
    if o.ask && !o.mouse && set.follow == Follow::Undecided {
        let Some(answer) = welcome::ask()? else {
            eprintln!("the question about the camera was closed without an answer");
            return Ok(());
        };
        set.follow = if answer.camera { Follow::Camera } else { Follow::Mouse };
        set.save();
        desktop::start_with_windows(answer.startup);
    }
    let by_mouse = o.mouse || (set.follow == Follow::Mouse && !o.demo);
    let home = *match set.camera_monitor {
        0 => camera_home(&all),
        n => all.get(n - 1),
    }
    .or(all.first())
    .context("no monitor")?;
    let monitors: Vec<Monitor> = match o.monitor {
        Some(n) => vec![*all.get(n).with_context(|| format!("there are only {} monitors", all.len()))?],
        None if o.window => vec![home],
        None => all.clone(),
    };
    let current = |m: &Monitor| o.photo.clone().or_else(|| desktop::wallpaper(m));
    // `None`: a plain colour. It stays as it is until the user chooses a picture.
    let mut photos: Vec<Option<PathBuf>> = monitors.iter().map(&current).collect();

    let host = desktop::start(monitors.clone(), !o.window)?;
    let sides: Vec<Side> = monitors
        .iter()
        .map(|m| Side {
            monitor: *m,
            seat: Seat::new(&home, m, set.side_turn),
            head: Mutex::new(Head::new(LEAD, Following::default())),
            mouse: Mutex::new(Motion::new(Tuning { lead: LEAD, ..Default::default() })),
            hidden: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            ordered: AtomicU32::new(0),
            answered: AtomicU32::new(0),
            job: Mutex::new(String::new()),
        })
        .collect();
    for (i, s) in sides.iter().enumerate() {
        let (m, c) = (&s.monitor, s.seat.centre);
        eprintln!(
            "monitor {}: {:?}, {}x{} px, {}x{} mm, centre {:.0} mm right and {:.0} mm down from the camera's monitor",
            i + 1, host.place, m.pixels().0, m.pixels().1, m.mm[0], m.mm[1], c[0], c[1]
        );
    }

    let shared = Arc::new(Shared {
        sides,
        centre: Mutex::new(Centre::new()),
        clock: Instant::now(),
        // It may start while the computer is locked; the camera must not even blink then.
        paused: AtomicBool::new(!o.window && !o.demo && desktop::unseen().is_some()),
        stepped_back: AtomicBool::new(false),
        busy: Mutex::new(None),
        step_back: AtomicBool::new(set.step_back && !o.demo && !o.window),
        mouse: AtomicBool::new(by_mouse || o.demo),
        camera_on: AtomicBool::new(false),
        camera_trouble: Mutex::new(None),
        pictures: AtomicU32::new(0),
        faces: AtomicU32::new(0),
        quit: AtomicBool::new(false),
        no_picture: AtomicBool::new(photos.iter().all(Option::is_none)),
        building: Mutex::new(String::new()),
        depth: AtomicU32::new(set.depth.to_bits()),
        shift: AtomicU32::new(set.shift.to_bits()),
        smooth: AtomicU32::new(set.smooth.to_bits()),
        log: o.seconds.map(|_| Mutex::new(vec![])),
    });
    desktop::set_mouse_mode(by_mouse);
    options::begin(set.taste(), Settings::default().taste(), monitors.len());
    let tracker = {
        let (s, seen, set) = (shared.clone(), shared.clone(), set.clone());
        std::thread::Builder::new().name("tracking".into()).spawn(move || {
            if let Err(e) = track(s, set) {
                eprintln!("tracking stopped: {e:#}");
                seen.camera_on.store(false, Ordering::Relaxed);
                *seen.camera_trouble.lock().unwrap() = Some(State::NoCamera);
                desktop::notify(if cfg!(target_os = "macos") {
                    say(
                        "Following your head has stopped. The picture follows the mouse. To repair it, quit DepthPaper and open it again.",
                        "Слежение за головой остановилось, картинка следует за мышью. Чтобы исправить это, выйдите из DepthPaper и откройте его снова.",
                    )
                } else {
                    say(
                        "Following your head has stopped. The picture follows the mouse. Open DepthPaper again to repair it.",
                        "Слежение за головой остановилось, картинка следует за мышью. Чтобы исправить это, откройте DepthPaper заново.",
                    )
                });
            }
        })?
    };

    if !o.demo && !o.window {
        let s = shared.clone();
        std::thread::Builder::new().name("load".into()).spawn(move || watch_load(s))?;
    }

    // Which photo each monitor shows and which part of it. The mouse only turns the picture:
    // there every monitor has it for itself.
    let seats: Vec<(Monitor, Seat)> = shared.sides.iter().map(|s| (s.monitor, s.seat)).collect();
    let plan = |photos: &[Option<PathBuf>], one: bool| -> Vec<Option<(PathBuf, Pane)>> {
        let same = photos.len() > 1 && photos[0].is_some() && photos.iter().all(|p| *p == photos[0]);
        let mouse = shared.mouse.load(Ordering::Relaxed) && !o.demo;
        let panes = if same && one && !mouse {
            Pane::together(&seats)
        } else {
            seats.iter().map(|(m, _)| Pane::alone(m)).collect()
        };
        photos.iter().cloned().zip(panes).map(|(p, f)| Some((p?, f))).collect()
    };
    let mut coming = photos.clone();
    let mut ordered = plan(&photos, set.one_scene);
    let mut turn = 1;
    let (mut senders, mut threads) = (vec![], vec![]);
    for (i, view) in host.views.iter().copied().enumerate() {
        let (tx, scenes) = mpsc::channel();
        if let Some((p, f)) = &ordered[i] {
            load(&shared, i, p.clone(), *f, turn, tx.clone());
        }
        senders.push(tx);
        let (s, demo, strict) = (shared.clone(), o.demo, o.photo.is_some());
        threads.push(
            std::thread::Builder::new()
                .name(format!("monitor {}", i + 1))
                .spawn(move || show(&s, i, view, scenes, demo, strict))?,
        );
    }

    let started = Instant::now();
    // `waited`: the user knows that a photo is being prepared, but not yet that it is ready.
    let (mut announced, mut waited) = (false, false);
    let (mut relaunch, mut stopped) = (false, false);
    let (mut soon, mut later) = (Instant::now(), Instant::now());
    let mut watch = Watch::new(places(&all), started);
    let mut away = false;
    let mut unseen = None;
    let mut covered = vec![false; monitors.len()];
    let mut gone: Option<Instant> = None;
    // Drawing happens in the threads; this one only looks after them.
    'main: loop {
        let mut save = false;
        let mut next = host.commands.recv_timeout(Duration::from_millis(50)).ok();
        while let Some(c) = next {
            match c {
                Command::Quit => {
                    stopped = true;
                    break 'main;
                }
                Command::Recenter => *shared.centre.lock().unwrap() = Centre::new(),
                // Many of them come while a slider is dragged.
                Command::Taste(t) => {
                    (set.shift, set.depth, set.smooth) = (t.shift as f32 / 100.0, t.depth as f32 / 100.0, t.smooth as f32 / 100.0);
                    (set.one_scene, set.step_back) = (t.one_scene, t.step_back);
                    save = true;
                }
                Command::UseCamera(on) => {
                    shared.mouse.store(!on, Ordering::Relaxed);
                    desktop::set_mouse_mode(!on);
                    set.follow = if on { Follow::Camera } else { Follow::Mouse };
                    save = true;
                }
                Command::Reattach => relaunch = true,
            }
            next = host.commands.try_recv().ok();
        }
        if save {
            set.save();
            shared.depth.store(set.depth.to_bits(), Ordering::Relaxed);
            shared.shift.store(set.shift.to_bits(), Ordering::Relaxed);
            shared.smooth.store(set.smooth.to_bits(), Ordering::Relaxed);
            shared.step_back.store(set.step_back && !o.demo && !o.window, Ordering::Relaxed);
        }
        let wanted = plan(&photos, set.one_scene);
        if wanted != ordered {
            turn += 1;
            for (i, w) in wanted.iter().enumerate().filter(|(i, w)| **w != ordered[*i]) {
                if let Some((p, f)) = w {
                    load(&shared, i, p.clone(), *f, turn, senders[i].clone());
                }
            }
            ordered = wanted;
        }
        if o.seconds.is_some_and(|s| started.elapsed().as_secs_f32() > s) {
            break;
        }
        desktop::set_state(shared.state());
        let preparing = shared.sides.iter().any(|s| shared.waits(s));
        if !o.window {
            card::show(shared.cards());
        }
        if announced && waited && !preparing && shared.sides.iter().any(|s| s.ready.load(Ordering::Relaxed)) {
            waited = false;
            desktop::notify(if shared.mouse.load(Ordering::Relaxed) {
                say(
                    "Ready: your wallpaper has depth now. Look at the desktop and move the mouse.",
                    "Готово: у обоев появилась глубина. Посмотрите на рабочий стол и подвигайте мышью.",
                )
            } else {
                say(
                    "Ready: your wallpaper has depth now. Look at the desktop and move your head a little.",
                    "Готово: у обоев появилась глубина. Посмотрите на рабочий стол и слегка подвигайте головой.",
                )
            });
        }
        options::set_state(shared.mouse.load(Ordering::Relaxed), preparing, shared.stepped_back.load(Ordering::Relaxed));
        relaunch |= host.views.iter().any(|v| !v.alive());
        let ended = threads.iter().any(|t| t.is_finished());
        if o.window && (relaunch || ended) {
            break;
        }
        if !announced && started.elapsed().as_secs() >= 2 && shared.no_picture.load(Ordering::Relaxed) {
            desktop::notify(if cfg!(target_os = "macos") {
                say(
                    "The picture on your desktop cannot be used. Choose a Picture in the menu of this icon: DepthPaper gives it depth.",
                    "Картинку на рабочем столе использовать не получилось. Нажмите «Выбрать фотографию» в меню этого значка: DepthPaper придаст ей глубину.",
                )
            } else {
                say(
                    "Your desktop shows a plain colour. Choose Change Wallpaper in the menu of this icon and pick a photo: DepthPaper gives it depth.",
                    "На рабочем столе простая заливка. Выберите «Сменить обои» в меню этого значка и укажите фотографию: DepthPaper придаст ей глубину.",
                )
            });
            announced = true;
        }
        if !announced && progress::now().is_some() && started.elapsed().as_secs() >= 2 {
            desktop::notify(if cfg!(target_os = "macos") {
                say(
                    "Preparing your wallpaper. This takes some minutes and is needed once for each picture. The desktop and this icon show how far it is.",
                    "Готовлю ваши обои. Это занимает несколько минут и нужно один раз для каждой фотографии. Сколько осталось, видно на рабочем столе и у этого значка.",
                )
            } else {
                say(
                    "Preparing your wallpaper. This takes about a minute, longer on a slower PC, and is needed once for each picture. The desktop shows how far it is.",
                    "Готовлю ваши обои. Это занимает около минуты, на медленном компьютере дольше, и нужно один раз для каждой фотографии. Сколько осталось, видно на рабочем столе.",
                )
            });
            (announced, waited) = (true, true);
        }
        if o.window {
            continue;
        }
        if !away && soon.elapsed() > Duration::from_millis(500) {
            soon = Instant::now();
            let why = if o.demo { None } else { desktop::unseen() };
            if why != unseen {
                match why {
                    Some(why) => eprintln!("{} {why}, camera off", desktop::time()),
                    None => eprintln!("{} the desktop can be seen again", desktop::time()),
                }
                unseen = why;
            }
            let back = shared.stepped_back.load(Ordering::Relaxed);
            for (i, s) in shared.sides.iter().enumerate() {
                let hidden = !o.demo && (unseen.is_some() || desktop::covered(&s.monitor));
                if std::mem::replace(&mut covered[i], hidden) != hidden && unseen.is_none() {
                    eprintln!("monitor {}: {}", i + 1, if hidden { "covered, paused" } else { "visible" });
                }
                s.hidden.store(hidden || back, Ordering::Relaxed);
            }
            // The camera is needed as long as one monitor shows the desktop.
            shared.paused.store(shared.sides.iter().all(|s| s.hidden.load(Ordering::Relaxed)), Ordering::Relaxed);
            if host.place == desktop::Place::Raised {
                desktop::keep_in_place(&host.views, &monitors);
            }
        }
        let pause = if relaunch || ended || away { 300 } else { 2000 };
        if later.elapsed() > Duration::from_millis(pause) {
            later = Instant::now();
            match watch.look(places(&desktop::monitors()), later) {
                Screens::Away if !away => {
                    // Whatever failed or has to start again waits until there is a monitor.
                    eprintln!("{} the monitors are changing or switched off, waiting", desktop::time());
                    away = true;
                    shared.sides.iter().for_each(|s| s.hidden.store(true, Ordering::Relaxed));
                    shared.paused.store(true, Ordering::Relaxed);
                }
                Screens::Away => {}
                Screens::Changed => {
                    eprintln!("{} the monitors are back or changed", desktop::time());
                    relaunch = true;
                    break;
                }
                Screens::Same if relaunch || ended => break,
                Screens::Same => {
                    let now: Vec<Option<PathBuf>> = monitors.iter().map(&current).collect();
                    // Windows may change one monitor after the other: wait until it is done.
                    if now == coming {
                        for (i, p) in now.iter().enumerate().filter(|(i, p)| **p != photos[*i]) {
                            match p {
                                Some(p) => eprintln!("{} monitor {}: wallpaper changed to {}", desktop::time(), i + 1, p.display()),
                                None => {
                                    eprintln!("{} monitor {}: no wallpaper picture any more", desktop::time(), i + 1);
                                    gone = Some(gone.unwrap_or(later));
                                }
                            }
                        }
                        photos = now;
                    } else {
                        coming = now;
                    }
                    shared.no_picture.store(photos.iter().all(Option::is_none), Ordering::Relaxed);
                    // A new start takes our picture away. Not at once: while Windows changes
                    // the wallpaper, the file may be missing for a moment.
                    if photos.iter().all(Option::is_some) {
                        gone = None;
                    }
                    if gone.is_some_and(|g| later - g > Duration::from_secs(5)) {
                        relaunch = true;
                        break;
                    }
                }
            }
        }
    }

    shared.quit.store(true, Ordering::Relaxed);
    #[cfg(target_os = "macos")]
    desktop::end_within(Duration::from_secs(8), relaunch);
    let (mut failed, mut predicted) = (None, vec![]);
    for (i, t) in threads.into_iter().enumerate() {
        match t.join().map_err(|_| anyhow!("drawing stopped unexpectedly")).flatten() {
            Ok(mut d) => {
                eprint!("monitor {}: ", i + 1);
                d.frames.report();
                if predicted.is_empty() {
                    predicted = d.predicted;
                }
            }
            Err(e) => {
                eprintln!("monitor {}: {e:#}", i + 1);
                failed = Some(e);
            }
        }
    }
    let (p, f) = (shared.pictures.load(Ordering::Relaxed), shared.faces.load(Ordering::Relaxed));
    if p > 0 {
        eprintln!("camera pictures: {p}, with a face: {f}");
    }
    if let Some(log) = &shared.log {
        let log = log.lock().unwrap();
        if log.len() > 60 {
            let s = motion::score(&predicted, &log);
            let mut delay: Vec<f64> = log.iter().map(|s| (s.1 - s.0) * 1000.0).collect();
            delay.sort_by(f64::total_cmp);
            let reach = log.iter().fold((0f32, 0f32), |a, s| (a.0.min(s.2.x), a.1.max(s.2.x)));
            eprintln!("from light to eye position: median {:.0} ms, 95% under {:.0} ms", delay[delay.len() / 2], delay[delay.len() * 95 / 100]);
            eprintln!("the picture follows {:.0} ms later, its speed trembles by {:.1} mm/s, that of the head by {:.1}, {} frames", s.late, s.shake, s.head, s.frames);
            eprintln!("head went from {:.0} to {:.0} mm sideways", reach.0, reach.1);
        }
        if let Some(path) = std::env::var_os("DEPTHPAPER_TRACE") {
            let lines: Vec<String> =
                log.iter().map(|(a, b, e)| format!("{a:.4},{b:.4},{:.3},{:.3},{:.3}", e.x, e.y, e.z)).collect();
            std::fs::write(path, lines.join("\n"))?;
        }
    }
    desktop::stop();
    let _ = tracker.join();
    if desktop::closed_by_windows() && std::env::var_os(again::LOOKED_AFTER).is_some() {
        eprintln!("{} closed by Windows", desktop::time());
        std::process::exit(again::CLOSED);
    }
    if stopped {
        return Ok(());
    }
    if relaunch {
        if std::env::var_os(again::LOOKED_AFTER).is_some() {
            std::process::exit(again::AGAIN);
        }
        #[cfg(target_os = "macos")]
        desktop::start_copy("the desktop changed", 0)?;
        #[cfg(not(target_os = "macos"))]
        {
            std::thread::sleep(Duration::from_secs(3));
            std::process::Command::new(std::env::current_exe()?)
                .args(std::env::args_os().skip(1))
                .env(RELAUNCHED, "the desktop changed")
                .spawn()?;
        }
        return Ok(());
    }
    failed.map_or(Ok(()), Err)
}

/// The monitor with the camera, if the computer itself has both.
#[cfg(target_os = "macos")]
fn camera_home(all: &[Monitor]) -> Option<&Monitor> {
    all.iter().find(|m| m.builtin)
}

#[cfg(not(target_os = "macos"))]
fn camera_home(_: &[Monitor]) -> Option<&Monitor> {
    None
}

/// What became of the monitors since the start.
#[derive(Debug, PartialEq, Eq)]
enum Screens {
    Same,
    /// None is there, or they are still coming and going one after the other.
    Away,
    /// Settled in another arrangement, or in the same one after a break.
    Changed,
}

struct Watch {
    start: Vec<RECT>,
    seen: Vec<RECT>,
    since: Instant,
    /// The arrangement was different at least once.
    moved: bool,
}

impl Watch {
    fn new(start: Vec<RECT>, now: Instant) -> Self {
        Self { seen: start.clone(), start, since: now, moved: false }
    }

    fn look(&mut self, monitors: Vec<RECT>, now: Instant) -> Screens {
        if monitors != self.seen {
            self.seen = monitors;
            self.since = now;
        }
        self.moved |= self.seen != self.start;
        if !self.moved {
            Screens::Same
        } else if desktop::switched_off(&self.seen) || now - self.since < Duration::from_secs(2) {
            Screens::Away
        } else {
            Screens::Changed
        }
    }
}

fn places(monitors: &[Monitor]) -> Vec<RECT> {
    monitors.iter().map(|m| m.rect).collect()
}

/// Frame pacing while the picture moves.
#[derive(Default)]
struct Stats {
    last: Option<Instant>,
    gaps: Vec<f32>,
}

impl Stats {
    fn add(&mut self) {
        let now = Instant::now();
        if let Some(l) = self.last {
            if self.gaps.len() < 100_000 {
                self.gaps.push((now - l).as_secs_f32() * 1000.0);
            }
        }
        self.last = Some(now);
    }

    fn break_here(&mut self) {
        self.last = None;
    }

    fn report(&mut self) {
        if self.gaps.len() < 10 {
            eprintln!("frames drawn: {}", self.gaps.len());
            return;
        }
        self.gaps.sort_by(f32::total_cmp);
        let at = |q: f32| self.gaps[((self.gaps.len() - 1) as f32 * q) as usize];
        eprintln!(
            "frames drawn: {}, time between frames: median {:.1} ms, 99% under {:.1} ms, longest {:.1} ms",
            self.gaps.len(),
            at(0.5),
            at(0.99),
            at(1.0)
        );
    }
}

/// Measures tracking without showing anything.
pub fn track_test(seconds: f32) -> Result<()> {
    camera::init_thread()?;
    println!("cameras: {:?}", camera::list()?);
    let set = Settings::load();
    for m in camera::modes((!set.camera.is_empty()).then_some(set.camera.as_str()))? {
        println!("  mode {m}");
    }
    let mut cam = Camera::open((!set.camera.is_empty()).then_some(set.camera.as_str()))?;
    println!("{} {}x{} at {:.0} fps", cam.name, cam.w, cam.h, cam.fps);
    let mut faces = FaceTracker::new()?;
    let mut locator = Locator::new(set.camera_fov);
    let start = Instant::now();
    let (mut all, mut cost, mut ages, mut cut) = (vec![], vec![], vec![], vec![]);
    let mut seen = vec![];
    let (mut rows, mut taken) = (String::new(), 0.0);
    let (mut n, mut before) = (0, 0);
    while start.elapsed().as_secs_f32() < seconds {
        let (w, h) = (cam.w, cam.h);
        let r = cam.next(|f| {
            let t = Instant::now();
            let r = faces.track(f);
            cost.push(t.elapsed().as_secs_f32() * 1000.0);
            cut.push(faces.sampling);
            ages.extend(f.age.map(|a| a as f32 * 1000.0));
            taken = (t - start).as_secs_f64() - f.age.unwrap_or(0.0);
            r
        })?;
        let Some(r) = r else { continue };
        n += 1;
        if n == 60 {
            // A hiccup, as when the computer is busy: the pictures must be fresh again after it.
            std::thread::sleep(Duration::from_millis(300));
            before = ages.len();
        }
        if let Some(e) = r? {
            let p = locator.locate(&e, w, h);
            if n % 15 == 0 {
                println!("x {:>6.1}  y {:>6.1}  z {:>6.1} mm   sure {:.2}", p.x, p.y, p.z, e.confidence);
            }
            all.push(p);
            let mm = p.z / (0.5 / (set.camera_fov.to_radians() / 2.0).tan() * w as f32);
            seen.push((e.lids, e.mid.map(|v| v * mm), e.irises.map(|v| v * mm), p.z));
            rows += &format!("{taken:.4},{:.3},{},{:.3},{:.3},{:.3},{:.3},{:.3}\n", e.lids, e.blink as u8, p.x, p.y, p.z, e.irises[0] * mm, e.irises[1] * mm);
        }
    }
    blinks(&seen);
    if let Ok(file) = std::env::var("DEPTHPAPER_TRACE") {
        std::fs::write(file, rows)?;
    }
    let secs = start.elapsed().as_secs_f32();
    println!("{n} pictures in {secs:.1} s ({:.1} fps), face found in {}", n as f32 / secs, all.len());
    let median = |v: &[f32]| {
        let mut v = v.to_vec();
        v.sort_by(f32::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(0.0)
    };
    // The first ten pictures after the hiccup may still be late.
    let after = &ages[(before + 10).min(ages.len())..];
    println!("age of pictures: {:.0} ms, after a hiccup {:.0} ms, skipped {}", median(&ages[..before]), median(after), cam.skipped);
    for (what, v) in [("camera to program", &mut ages), ("analysis", &mut cost), ("  of it cutting out the face", &mut cut)] {
        v.sort_by(f32::total_cmp);
        match v.len() {
            0 => println!("{what}: not reported"),
            n => println!("{what}: median {:.1} ms, 95% under {:.1} ms", v[n / 2], v[n * 95 / 100]),
        }
    }
    // Tremble: how far each point is from the middle of its neighbours.
    let tremble = |f: fn(&Eye) -> f32| {
        let mut v: Vec<f32> = all.windows(3).map(|w| (f(&w[1]) - (f(&w[0]) + f(&w[2])) / 2.0).abs()).collect();
        v.sort_by(f32::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(0.0)
    };
    println!("noise: x {:.2}, y {:.2}, z {:.2} mm", tremble(|e| e.x), tremble(|e| e.y), tremble(|e| e.z));
    Ok(())
}

/// Flashes the wallpaper and records how bright the camera sees the room, to find the time
/// between drawing a frame and the camera seeing it. Writes one line per flash and picture.
pub fn latency_test(monitor: usize, seconds: f32, out: &std::path::Path) -> Result<()> {
    desktop::use_real_pixels();
    if desktop::is_running() {
        bail!("stop the running wallpaper first: depthpaper-engine stop");
    }
    let m = *desktop::monitors().get(monitor).context("no such monitor")?;
    let host = desktop::start(vec![m], true)?;
    let view = host.views[0];
    let screen = Screen::new(view)?;
    let (clock, quit) = (Instant::now(), Arc::new(AtomicBool::new(false)));
    let camera = {
        let quit = quit.clone();
        std::thread::spawn(move || -> Result<Vec<String>> {
            camera::init_thread()?;
            let set = Settings::load();
            let mut cam = Camera::open((!set.camera.is_empty()).then_some(set.camera.as_str()))?;
            let mut even = Clock::new(cam.fps as f64);
            let mut lines = vec![];
            while !quit.load(Ordering::Relaxed) {
                let line = cam.next(|f| {
                    let taken = clock.elapsed().as_secs_f64() - f.age.map_or(set.camera_delay, |a| a + EXPOSURE);
                    // Mean brightness of 16 x 9 fields.
                    let mut sum = [0u64; 144];
                    for y in (0..f.h).step_by(4) {
                        for x in (0..f.w).step_by(4) {
                            sum[y * 9 / f.h * 16 + x * 16 / f.w] += f.y[y * f.stride + x] as u64;
                        }
                    }
                    let n = (f.w * f.h) as f64 / 16.0 / 144.0;
                    let v: Vec<String> = sum.iter().map(|s| format!("{:.3}", *s as f64 / n)).collect();
                    format!("camera,{:.5},{taken:.5},{}", even.even(taken), v.join(","))
                })?;
                lines.extend(line);
            }
            Ok(lines)
        })
    };
    desktop::notify("Measuring the delay: the desktop gets brighter and darker for some seconds.");
    let (mut lines, mut bright, mut next, mut shown, mut i) = (vec![], false, 2.5, false, 0u32);
    while clock.elapsed().as_secs_f32() < seconds && view.alive() {
        let Some(frame) = screen.next_frame()? else { continue };
        let now = clock.elapsed().as_secs_f64();
        if now > next {
            bright = !bright;
            // Uneven intervals of 0.4 to 0.7 s hit all phases of the camera.
            i += 1;
            next = now + 0.4 + (i as f64 * 0.618034).fract() * 0.3;
            lines.push(format!("flash,{now:.5},{}", bright as u8));
        }
        let g = if bright { 0.6 } else { 0.0 };
        let target = frame.texture.create_view(&Default::default());
        let mut e = screen.gpu.device.create_command_encoder(&Default::default());
        e.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r: g, g, b: g, a: 1.0 }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        screen.gpu.queue.submit([e.finish()]);
        screen.gpu.queue.present(frame);
        if !shown {
            desktop::show(view);
            shown = true;
        }
    }
    println!("desktop covered: {}", desktop::covered(&m));
    quit.store(true, Ordering::Relaxed);
    drop(screen);
    desktop::stop();
    lines.extend(camera.join().map_err(|_| anyhow!("camera thread failed"))??);
    std::fs::write(out, lines.join("\n"))?;
    println!("{} lines", lines.len());
    Ok(())
}

/// How far blinking moves the measured position: eye opening, position by the head and by
/// the irises (in mm), distance.
fn blinks(seen: &[(f32, [f32; 2], [f32; 2], f32)]) {
    let mut lids: Vec<f32> = seen.iter().map(|s| s.0).collect();
    lids.sort_by(f32::total_cmp);
    let Some(usual) = lids.get(lids.len() / 2) else { return };
    let closed = |i: usize| seen[i].0 < 0.6 * usual;
    let (mut head, mut iris, mut far) = (vec![], vec![], vec![]);
    let mut i = 6;
    while i + 12 < seen.len() {
        if !closed(i) {
            i += 1;
            continue;
        }
        let end = (i..seen.len()).find(|j| !closed(*j)).unwrap_or(seen.len());
        if end + 4 < seen.len() && end - i < 12 {
            // Largest distance from the straight line between just before and just after.
            let (a, b) = (i - 4, end + 3);
            let off = |f: &dyn Fn(usize) -> [f32; 2]| {
                (a..b).map(|j| {
                    let k = (j - a) as f32 / (b - a) as f32;
                    let (p, q, r) = (f(a), f(b), f(j));
                    (r[0] - p[0] - (q[0] - p[0]) * k).hypot(r[1] - p[1] - (q[1] - p[1]) * k)
                })
                .fold(0.0, f32::max)
            };
            head.push(off(&|j| seen[j].1));
            iris.push(off(&|j| seen[j].2));
            far.push(off(&|j| [seen[j].3, 0.0]));
        }
        i = end + 6;
    }
    println!("blinks: {}", head.len());
    for (what, mut v) in [("  jump of the irises", iris), ("  jump of the head", head), ("  jump of the distance", far)] {
        v.sort_by(f32::total_cmp);
        if !v.is_empty() {
            println!("{what}: median {:.1} mm, largest {:.1} mm", v[v.len() / 2], v[v.len() - 1]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_a_desktop_that_comes_late() {
        let ms = Duration::from_millis;
        let calls = std::cell::Cell::new(0);
        let late = || { calls.set(calls.get() + 1); calls.get() > 5 };
        assert!(wait_for(late, ms(5000), ms(2)));
        assert_eq!(calls.get(), 6);
        assert!(!wait_for(|| false, ms(20), ms(2)));
    }

    #[test]
    fn waits_until_switched_off_monitors_are_back() {
        let at = |left, w, h| RECT { left, top: 0, right: left + w, bottom: h };
        let (one, two) = (at(0, 3840, 2160), at(3840, 3840, 2160));
        let start = Instant::now();
        let s = |s: u64| start + Duration::from_secs(s);
        let mut w = Watch::new(vec![one, two], start);
        assert_eq!(w.look(vec![one, two], s(2)), Screens::Same);
        // Both off: Windows shows one small monitor, a Mac none, for hours if need be.
        let off = if cfg!(target_os = "macos") { vec![] } else { vec![at(0, 1024, 768)] };
        assert_eq!(w.look(off.clone(), s(4)), Screens::Away);
        assert_eq!(w.look(off, s(9000)), Screens::Away);
        // They come back one after the other.
        assert_eq!(w.look(vec![one], s(9001)), Screens::Away);
        assert_eq!(w.look(vec![one, two], s(9002)), Screens::Away);
        assert_eq!(w.look(vec![one, two], s(9004)), Screens::Changed);
        // Only one was switched off.
        let mut w = Watch::new(vec![one, two], start);
        assert_eq!(w.look(vec![one], s(2)), Screens::Away);
        assert_eq!(w.look(vec![one], s(4)), Screens::Changed);
        // Somebody really has a small monitor.
        let mut w = Watch::new(vec![at(0, 1024, 768)], start);
        assert_eq!(w.look(vec![at(0, 1024, 768)], s(9)), Screens::Same);
    }

    #[test]
    fn centre_is_the_usual_position() {
        let mut c = Centre::new();
        for i in 0..20 {
            let e = Eye { x: 40.0 + (i % 3) as f32, y: 150.0, z: 640.0 };
            assert!(c.relative(e, 0.03, false).is_none());
        }
        let r = c.relative(Eye { x: 91.0, y: 150.0, z: 640.0 }, 0.03, false).unwrap();
        assert!((r.x - 50.0).abs() < 1.0 && r.y.abs() < 0.1 && (r.z - 640.0).abs() < 0.1, "{r:?}");
    }

    #[test]
    fn an_unsteady_distance_does_not_move_the_picture() {
        // The head is 200 mm beside the camera and does not move; its face seems to grow by 3%
        // for a fifth of a second, as when it turns.
        let mut c = Centre::new();
        let (mut most, mut before) = (0f32, 0f32);
        for i in 0..200 {
            let z = if (100..106).contains(&i) { 620.0 } else { 640.0 };
            let seen = Eye { x: 200.0 * z / 640.0, y: 0.0, z };
            before = before.max((seen.x - 200.0).abs());
            if let Some(r) = c.relative(seen, 0.034, false) {
                most = most.max(r.x.abs());
            }
        }
        println!("unsteady distance: {before:.1} mm before, now {most:.1} mm");
        assert!(most < 3.0);
    }

    #[test]
    fn settings_of_older_versions_are_understood() {
        // As version 1.0.0 wrote them.
        let old = r#"{"follow": "camera", "camera": "", "camera_fov": 78.0, "camera_delay": 0.04, "depth": 1.25, "camera_monitor": 2, "side_turn": 0.0}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!((s.follow, s.camera_monitor), (Follow::Camera, 2));
        assert_eq!(s.taste(), Taste { shift: 20, depth: 125, smooth: 50, one_scene: false, step_back: true });
        let odd = Settings { shift: -3.0, depth: 99.0, smooth: 7.0, ..s };
        assert_eq!(odd.taste(), Taste { shift: 0, depth: options::MOST_DEPTH, smooth: 100, one_scene: false, step_back: true });
    }

    #[test]
    fn monitors_are_windows_into_one_scene() {
        let at = |left: i32| {
            let rect = RECT { left, top: 0, right: left + 3840, bottom: 2160 };
            Monitor { rect, work: rect, primary: left == 0, mm: [600.0, 340.0], ..Default::default() }
        };
        let all = [at(0), at(3840)].map(|m| (m, Seat::new(&at(0), &m, 0.0)));
        let p = Pane::together(&all);
        assert_eq!(p[0].scene_mm, [1200.0, 340.0]);
        assert_eq!((p[0].place, p[1].place), ([-300.0, 0.0], [300.0, 0.0]));
        // Where one ends, the other goes on.
        assert_eq!(p[0].place[0] + 300.0, p[1].place[0] - 300.0);
        // Both ask for the same scene, so it is prepared only once.
        let none = std::path::Path::new("no such photo");
        assert_eq!(p[0].options(none), p[1].options(none));
        assert_eq!((p[0].options(none).screen_w, p[0].options(none).screen_h), (7680, 2176));
        assert_eq!(Pane::alone(&at(0)).options(none), BuildOptions::for_screen(3840, 2160));
    }

    #[test]
    fn side_monitor_sees_the_same_head_from_its_own_place() {
        let at = |left: i32| {
            let rect = RECT { left, top: 0, right: left + 3840, bottom: 2160 };
            Monitor { rect, work: rect, primary: left == 0, mm: [600.0, 340.0], ..Default::default() }
        };
        let eye = |x, z| Eye { x, y: 0.0, z };
        let (home, right, left) = (at(0), at(3840), at(-3840));
        let flat = Seat::new(&home, &right, 0.0);
        assert!((flat.centre[0] - 600.0).abs() < 0.1 && flat.centre[1].abs() < 0.1, "{flat:?}");
        // Sitting as usual: the photo is untouched on every monitor, turned or not.
        for s in [Seat::new(&home, &home, 30.0), flat, Seat::new(&home, &right, 30.0), Seat::new(&home, &left, 30.0)] {
            let (e, _) = s.view(eye(0.0, 640.0), 640.0);
            assert!(e.x.abs() < 0.01 && e.y.abs() < 0.01, "{s:?} {e:?}");
        }
        // Moving sideways looks the same on a monitor in the same plane.
        assert!((flat.view(eye(50.0, 640.0), 640.0).0.x - 50.0).abs() < 0.01);
        // Leaning in shows the right monitor more from the left, the left one from the right.
        assert!((flat.view(eye(0.0, 540.0), 640.0).0.x + 600.0 * (1.0 - 540.0 / 640.0)).abs() < 0.1);
        assert!(Seat::new(&home, &left, 0.0).view(eye(0.0, 540.0), 640.0).0.x > 90.0);
        // Leaning towards a turned monitor is no sideways move for it.
        let (sin, cos) = 50f32.to_radians().sin_cos();
        let e = Eye { x: 100.0 * sin, y: 0.0, z: 640.0 - 100.0 * cos };
        let (e, from) = Seat::new(&home, &right, 50.0).view(e, 640.0);
        assert!(e.x.abs() < 1.0 && (from - e.z - 100.0).abs() < 0.1, "{e:?} {from}");
    }

    #[test]
    fn a_pause_lets_the_picture_run_out() {
        // It goes on at the same speed, only gets slower, and stands when the time is over.
        let speed = |t: f32| (run_out(t + 0.01) - run_out(t)) / 0.01;
        assert!((speed(0.0) - 1.0).abs() < 0.03);
        assert!((0..80).all(|i| speed(i as f32 * 0.01 + 0.01) <= speed(i as f32 * 0.01) + 1e-3));
        assert_eq!(run_out(RUN_OUT), run_out(60.0));
    }

    #[test]
    fn limit_is_soft_and_bounded() {
        let e = |x: f32| limit(Eye { x, y: 0.0, z: 600.0 }, 1.0).x;
        assert!((e(20.0) - 20.0).abs() < 0.2);
        assert!(e(100.0) > 90.0 && e(5000.0) <= 230.0);
    }
}
