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
use crate::desktop::{self, Command, Monitor, RECT, State, View};
use crate::face::{FaceTracker, Locator};
use crate::motion::{self, Clock, Motion, Sample, Tuning};
use crate::nn;
use crate::place;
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
    /// Monitor with the camera: 1 = main monitor, then left to right; 0 = the Mac's own display.
    pub camera_monitor: usize,
    /// How far the monitors at the side are turned towards the viewer, in degrees.
    pub side_turn: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { follow: Follow::Undecided, camera: String::new(), camera_fov: 78.0, camera_delay: 0.040, depth: 1.0, camera_monitor: if cfg!(target_os = "macos") { 0 } else { 1 }, side_turn: 0.0 }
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
}

impl Centre {
    fn new() -> Self {
        Self { first: vec![], at: None }
    }

    /// Returns the position relative to the centre, or `None` while still measuring it.
    fn relative(&mut self, e: Eye, dt: f32) -> Option<Eye> {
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
            self.first.clear();
            return None;
        };
        // Follow a changed sitting position slowly enough not to be noticed.
        let k = (dt / 90.0).clamp(0.0, 0.01);
        c.x += (e.x - c.x) * k;
        c.y += (e.y - c.y) * k;
        c.z += (e.z - c.z) * k;
        Some(Eye { x: e.x - c.x, y: e.y - c.y, z: e.z })
    }
}

/// The camera reports the end of the exposure; the picture shows its middle.
const EXPOSURE: f64 = 0.010;

/// Time from drawing a frame to its light, on the camera's clock, in seconds. Measured with
/// `depthpaper-engine latency` on a 60 Hz display, so errors in the camera's time stamps are included.
const LEAD: f64 = 0.024;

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

/// State of one monitor.
struct Side {
    monitor: Monitor,
    seat: Seat,
    motion: Mutex<Motion>,
    /// Windows cover the desktop here: nothing is drawn.
    hidden: AtomicBool,
    ready: AtomicBool,
}

struct Shared {
    sides: Vec<Side>,
    centre: Mutex<Centre>,
    clock: Instant,
    /// Nobody sees the desktop: camera and drawing are off.
    paused: AtomicBool,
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
    /// Relief strength, as bits of an f32.
    depth: AtomicU32,
    /// Measured positions with their times; kept only during timed test runs.
    log: Option<Mutex<Vec<Sample>>>,
}

impl Shared {
    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    fn state(&self) -> State {
        if self.no_picture.load(Ordering::Relaxed) {
            State::NoPicture
        } else if self.sides.iter().all(|s| !s.ready.load(Ordering::Relaxed)) {
            State::Preparing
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
                let rel = s.centre.lock().unwrap().relative(p, dt);
                if let Some(r) = rel {
                    for side in &s.sides {
                        side.motion.lock().unwrap().measure_in(r, even, e.blink);
                    }
                    if let Some(log) = &s.log {
                        log.lock().unwrap().push((taken, s.now(), r));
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

/// Keeps the view inside what the scene can show; the limit is approached softly.
fn limit(e: Eye, rest: f32, depth: f32) -> Eye {
    let reach = 230.0 / depth.max(0.1);
    let r = e.x.hypot(e.y);
    let k = if r > 1e-3 { reach * (r / reach).tanh() / r } else { 1.0 };
    Eye { x: e.x * k, y: e.y * k, z: e.z.clamp(rest / 1.6, rest / 0.6) }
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
fn load(photo: PathBuf, o: BuildOptions, tx: mpsc::Sender<Result<Baked>>) {
    // One after the other: monitors with the same photo then share one finished scene.
    static BUSY: Mutex<()> = Mutex::new(());
    std::thread::spawn(move || {
        while !nn::ready() {
            std::thread::sleep(Duration::from_millis(200));
        }
        let _one = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        let _ = tx.send(bake::open(&photo, o, false, None));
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
    scenes: mpsc::Receiver<Result<Baked>>,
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
    let mut look = Look::new(m.mm);
    let (far, near, usual) = (look.far, look.near, look.rest);
    let mut shown: Option<(Eye, u32)> = None;

    while !shared.quit.load(Ordering::Relaxed) {
        match scenes.try_recv() {
            Ok(Ok(baked)) => {
                if screen.is_none() {
                    screen = Some(Screen::new(view)?);
                }
                let s = screen.as_ref().unwrap();
                renderer = Some(Renderer::new(&s.gpu, s.config.format, &baked));
                shown = None;
                side.ready.store(true, Ordering::Relaxed);
                eprintln!("monitor {}: scene ready after {:.1} s", i + 1, shared.now());
            }
            Ok(Err(e)) => {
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
        if side.hidden.load(Ordering::Relaxed) {
            out.frames.break_here();
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }

        let by_mouse = shared.mouse.load(Ordering::Relaxed) || !shared.camera_on.load(Ordering::Relaxed);
        let mut rest = usual;
        if !by_mouse {
            if let Some(c) = shared.centre.lock().unwrap().at {
                rest = c.z.clamp(300.0, 1200.0);
            }
        }
        let bits = shared.depth.load(Ordering::Relaxed);
        let depth = f32::from_bits(bits);
        look.far = far * depth;
        look.near = near * depth;
        if demo || by_mouse {
            let now = shared.now();
            let e = if demo {
                let a = now * std::f64::consts::TAU / 5.0;
                Eye { x: 110.0 * a.sin() as f32, y: 35.0 * (a * 2.0).sin() as f32, z: rest }
            } else {
                let (cx, cy) = desktop::cursor();
                let (hw, hh) = (m.w() as f32 / 2.0, m.h() as f32 / 2.0);
                let x = ((cx - m.rect.left) as f32 / hw - 1.0).clamp(-1.0, 1.0) * 130.0;
                let y = ((cy - m.rect.top) as f32 / hh - 1.0).clamp(-1.0, 1.0) * 80.0;
                Eye { x, y, z: rest }
            };
            side.motion.lock().unwrap().measure(e, now);
        }
        // Eye position for a frame drawn right now: measured, and as this monitor sees it.
        let place = || {
            let now = shared.now();
            let e = side.motion.lock().unwrap().at(now, Eye { x: 0.0, y: 0.0, z: rest });
            let (local, from) = if by_mouse { (e, rest) } else { side.seat.view(e, rest) };
            (now + LEAD, e, limit(local, from, depth), from)
        };

        // A still head costs nothing: draw only what would look different.
        if let Some((p, was)) = shown {
            let (_, _, eye, _) = place();
            if was == bits && (p.x - eye.x).abs() < 0.03 && (p.y - eye.y).abs() < 0.03 && (p.z - eye.z).abs() < 0.3 {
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
        shown = Some((eye, bits));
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
            motion: Mutex::new(Motion::new(Tuning { lead: LEAD, ..Default::default() })),
            hidden: AtomicBool::new(false),
            ready: AtomicBool::new(false),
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
        mouse: AtomicBool::new(by_mouse || o.demo),
        camera_on: AtomicBool::new(false),
        camera_trouble: Mutex::new(None),
        pictures: AtomicU32::new(0),
        faces: AtomicU32::new(0),
        quit: AtomicBool::new(false),
        no_picture: AtomicBool::new(photos.iter().all(Option::is_none)),
        depth: AtomicU32::new(set.depth.to_bits()),
        log: o.seconds.map(|_| Mutex::new(vec![])),
    });
    desktop::set_mouse_mode(by_mouse);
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

    let build: Vec<BuildOptions> = monitors
        .iter()
        .map(|m| {
            let (w, h) = m.pixels();
            BuildOptions::for_screen(w, h)
        })
        .collect();
    let (mut senders, mut threads) = (vec![], vec![]);
    for (i, view) in host.views.iter().copied().enumerate() {
        let (tx, scenes) = mpsc::channel();
        if let Some(p) = &photos[i] {
            load(p.clone(), build[i], tx.clone());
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
    let mut announced = false;
    let (mut relaunch, mut stopped) = (false, false);
    let (mut soon, mut later) = (Instant::now(), Instant::now());
    let mut watch = Watch::new(places(&all), started);
    let mut away = false;
    let mut unseen = None;
    let mut gone: Option<Instant> = None;
    // Drawing happens in the threads; this one only looks after them.
    'main: loop {
        let mut next = host.commands.recv_timeout(Duration::from_millis(50)).ok();
        while let Some(c) = next {
            match c {
                Command::Quit => {
                    stopped = true;
                    break 'main;
                }
                Command::Recenter => *shared.centre.lock().unwrap() = Centre::new(),
                Command::Deeper | Command::Flatter => {
                    let k = if c == Command::Deeper { 1.25 } else { 0.8 };
                    set.depth = (set.depth * k).clamp(0.4, 2.0);
                    set.save();
                    shared.depth.store(set.depth.to_bits(), Ordering::Relaxed);
                }
                Command::UseCamera(on) => {
                    shared.mouse.store(!on, Ordering::Relaxed);
                    desktop::set_mouse_mode(!on);
                    set.follow = if on { Follow::Camera } else { Follow::Mouse };
                    set.save();
                }
                Command::Reattach => relaunch = true,
            }
            next = host.commands.try_recv().ok();
        }
        if o.seconds.is_some_and(|s| started.elapsed().as_secs_f32() > s) {
            break;
        }
        desktop::set_state(shared.state());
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
        if !announced && nn::ready() && started.elapsed().as_secs() >= 2 && shared.sides.iter().any(|s| !s.ready.load(Ordering::Relaxed)) {
            desktop::notify(if cfg!(target_os = "macos") {
                say(
                    "Preparing your wallpaper. This takes some minutes and is needed once for each picture.",
                    "Готовлю ваши обои. Это занимает несколько минут и нужно один раз для каждой фотографии.",
                )
            } else {
                say(
                    "Preparing your wallpaper. This takes about a minute, longer on a slower PC, and is needed once for each picture.",
                    "Готовлю ваши обои. Это занимает около минуты, на медленном компьютере дольше, и нужно один раз для каждой фотографии.",
                )
            });
            announced = true;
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
            for (i, s) in shared.sides.iter().enumerate() {
                let hidden = !o.demo && (unseen.is_some() || desktop::covered(&s.monitor));
                if s.hidden.swap(hidden, Ordering::Relaxed) != hidden && unseen.is_none() {
                    eprintln!("monitor {}: {}", i + 1, if hidden { "covered, paused" } else { "visible" });
                }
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
                    for (i, m) in monitors.iter().enumerate() {
                        let now = current(m);
                        if now == photos[i] {
                            continue;
                        }
                        match &now {
                            Some(p) => {
                                eprintln!("{} monitor {}: wallpaper changed to {}", desktop::time(), i + 1, p.display());
                                load(p.clone(), build[i], senders[i].clone());
                            }
                            None => {
                                eprintln!("{} monitor {}: no wallpaper picture any more", desktop::time(), i + 1);
                                gone = Some(gone.unwrap_or(later));
                            }
                        }
                        photos[i] = now;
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
            eprintln!("head moving: shown position off by {:.1} mm (median), {:.1} mm (95%), unevenness {:.1} mm ({:.1} in the real movement), {} frames", s.moving[0], s.moving[1], s.rough, s.real, s.frames[1]);
            eprintln!("almost still: {:.1} mm (median), {:.1} mm (95%), {} frames", s.still[0], s.still[1], s.frames[0]);
            eprintln!("completely still: largest step {:.2} mm, {} frames", s.tremble, s.frames[2]);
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
        // Both off: Windows shows one small monitor, for hours if need be.
        assert_eq!(w.look(vec![at(0, 1024, 768)], s(4)), Screens::Away);
        assert_eq!(w.look(vec![at(0, 1024, 768)], s(9000)), Screens::Away);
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
            assert!(c.relative(e, 0.03).is_none());
        }
        let r = c.relative(Eye { x: 91.0, y: 150.0, z: 640.0 }, 0.03).unwrap();
        assert!((r.x - 50.0).abs() < 1.0 && r.y.abs() < 0.1 && r.z == 640.0, "{r:?}");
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
    fn limit_is_soft_and_bounded() {
        let e = |x: f32| limit(Eye { x, y: 0.0, z: 600.0 }, 600.0, 1.0).x;
        assert!((e(20.0) - 20.0).abs() < 0.2);
        assert!(e(100.0) > 90.0 && e(5000.0) <= 230.0);
    }
}
