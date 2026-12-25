// On a Mac the files with the same names in src/mac take the place of the Windows ones.
mod again;
mod app;
#[cfg_attr(target_os = "macos", path = "mac/autostart.rs")]
mod autostart;
mod bake;
#[cfg_attr(target_os = "macos", path = "mac/camera.rs")]
mod camera;
#[cfg_attr(target_os = "macos", path = "mac/desktop.rs")]
mod desktop;
mod face;
#[cfg(target_os = "macos")]
#[path = "mac/fetch.rs"]
mod fetch;
mod img;
#[cfg(target_os = "macos")]
#[path = "mac/menu.rs"]
mod menu;
mod motion;
mod nn;
#[cfg(target_os = "macos")]
#[path = "mac/photo.rs"]
mod photo;
#[cfg_attr(target_os = "macos", path = "mac/place.rs")]
mod place;
mod render;
mod scene;
#[cfg(target_os = "macos")]
#[path = "mac/updater.rs"]
mod updater;
#[cfg_attr(target_os = "macos", path = "mac/welcome.rs")]
mod welcome;
mod words;

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};

use render::{Eye, Gpu, Look, Offscreen, Renderer};
use scene::{BuildOptions, Painter};

const HELP: &str = "\
DepthPaper: a photo behind the desktop icons that you look into like a window

  depthpaper-engine run [--photo FILE] [--monitor N] [--mouse] [--demo] [--window] [--seconds S]
      Shows the current wallpaper (or FILE) in 3D behind the desktop icons, on all monitors.
      --monitor  only this monitor: 1 = main monitor, then left to right
      --mouse    follow the mouse instead of the camera
      --demo     move the viewpoint by itself
      --window   draw into an ordinary window; Esc closes it
      --background  as DepthPaper.exe starts it: messages go to cache/run.log, asks
                   at the first start whether to use the camera
  depthpaper-engine stop
      Stops the running wallpaper.
  depthpaper-engine autostart [on|off]
      Starts the wallpaper at sign-in, or not; without on/off tells how it is.
  depthpaper-engine track [--seconds S]
      Checks the camera and prints the measured eye position.
  depthpaper-engine latency --out FILE [--monitor N] [--seconds S]
      Flashes the wallpaper and records when the camera sees it.

  depthpaper-engine build <photo> [--size WxH] [--debug DIR]
      Builds and caches the 3D scene of a photo.
  depthpaper-engine snapshot <photo> --out DIR [--size WxH] [--hidden] X,Y,Z ...
      Renders the photo for the given eye positions in millimetres.
  depthpaper-engine bench <photo> [--size WxH]
      Measures the time to draw one frame.

  --painter lama|migan|none   network that paints hidden areas (all commands above)
";

struct Args(Vec<String>);

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        let i = self.0.iter().position(|a| a == name);
        i.map(|i| self.0.remove(i)).is_some()
    }

    fn value(&mut self, name: &str) -> Result<Option<String>> {
        let Some(i) = self.0.iter().position(|a| a == name) else { return Ok(None) };
        self.0.remove(i);
        if i >= self.0.len() {
            bail!("{name} needs a value");
        }
        Ok(Some(self.0.remove(i)))
    }

    fn next(&mut self) -> Option<String> {
        if self.0.is_empty() { None } else { Some(self.0.remove(0)) }
    }
}

fn size(a: &mut Args) -> Result<(usize, usize)> {
    let Some(s) = a.value("--size")? else { return Ok((3840, 2160)) };
    let (w, h) = s.split_once('x').context("--size must look like 3840x2160")?;
    Ok((w.parse()?, h.parse()?))
}

fn options(a: &mut Args) -> Result<BuildOptions> {
    let (w, h) = size(a)?;
    let mut o = BuildOptions::for_screen(w, h);
    match a.value("--painter")?.as_deref() {
        None => {}
        Some("lama") => o.painter = Painter::Lama,
        Some("migan") => o.painter = Painter::Migan,
        Some("none") => o.painter = Painter::None,
        Some(p) => bail!("unknown painter {p}"),
    }
    Ok(o)
}

#[cfg(not(target_os = "macos"))]
fn main() -> Result<()> {
    desktop::economical(false);
    work(std::env::args().skip(1).collect())
}

/// macOS needs the main thread for windows and menus, so what shows them runs on another one.
#[cfg(target_os = "macos")]
fn main() -> Result<()> {
    desktop::economical(false);
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() && place::bundle().is_some() {
        // Opened in the Finder or at login.
        args = ["run", "--background"].map(String::from).to_vec();
    }
    match args.first().map(String::as_str) {
        Some("run" | "latency") => {
            let look_after = args.iter().any(|a| a == "--background");
            menu::under_main_loop(move || work(args), look_after)
        }
        Some("build" | "snapshot" | "bench" | "track") => {
            fetch::wait();
            let done = work(args);
            if let Err(e) = &done {
                eprintln!("Error: {e:?}");
            }
            // Not the usual way out, for the reason given there.
            menu::leave(done.is_err() as i32)
        }
        _ => work(args),
    }
}

fn work(args: Vec<String>) -> Result<()> {
    let mut a = Args(args);
    match a.next().as_deref() {
        Some("build") => {
            let o = options(&mut a)?;
            let debug = a.value("--debug")?.map(PathBuf::from);
            let photo = a.next().context("which photo?")?;
            let t = Instant::now();
            bake::open(Path::new(&photo), o, true, debug.as_deref())?;
            println!("scene ready in {:.1} s", t.elapsed().as_secs_f32());
        }
        Some("snapshot") => snapshot(a)?,
        Some("run") => {
            let seconds = a.value("--seconds")?.map(|s| s.parse()).transpose()?;
            let photo = a.value("--photo")?.map(PathBuf::from);
            let monitor = a.value("--monitor")?.map(|s| s.parse::<usize>()).transpose()?;
            let (window, mouse, demo) = (a.flag("--window"), a.flag("--mouse"), a.flag("--demo"));
            if monitor == Some(0) {
                bail!("monitors are counted from 1");
            }
            let background = a.flag("--background");
            let work = || {
                if background && !app::go_to_background()? {
                    return Ok(());
                }
                app::run(app::RunOptions { photo, window, mouse, demo, monitor: monitor.map(|m| m - 1), seconds, ask: background })
            };
            match work() {
                Err(e) if std::env::var_os(again::LOOKED_AFTER).is_some() => {
                    eprintln!("{} failed: {e:#}", desktop::time());
                    std::process::exit(again::FAILED);
                }
                r => r?,
            }
        }
        Some("stop") => println!("{}", if desktop::quit_running() { "stopped" } else { "not running" }),
        Some("autostart") => {
            match a.next().as_deref() {
                Some(x @ ("on" | "off")) => {
                    if !autostart::set(x == "on")? {
                        println!("{}", if cfg!(target_os = "macos") {
                            "macOS does not allow it; see System Settings > General > Login Items"
                        } else {
                            "Windows does not allow it; see Settings > Apps > Startup"
                        });
                    }
                }
                None => {}
                Some(x) => bail!("autostart on or off, not {x}"),
            }
            println!("autostart is {}", if autostart::is_on() { "on" } else { "off" });
        }
        Some("track") => {
            app::track_test(a.value("--seconds")?.map_or(Ok(10.0), |s| s.parse())?)?;
        }
        Some("tune") => tune(a)?,
        Some("latency") => {
            let monitor = a.value("--monitor")?.map_or(Ok(1), |m| m.parse::<usize>())?.saturating_sub(1);
            let seconds = a.value("--seconds")?.map_or(Ok(15.0), |m| m.parse())?;
            app::latency_test(monitor, seconds, a.value("--out")?.context("--out FILE is missing")?.as_ref())?
        }
        Some("bench") => bench(a)?,
        _ => print!("{HELP}"),
    }
    Ok(())
}

fn screen_mm(w: usize, h: usize) -> [f32; 2] {
    [600.0, 600.0 * h as f32 / w as f32]
}

fn snapshot(mut a: Args) -> Result<()> {
    let o = options(&mut a)?;
    let (w, h) = (o.screen_w, o.screen_h);
    let out = PathBuf::from(a.value("--out")?.context("--out is required")?);
    let hidden = a.flag("--hidden");
    let photo = a.next().context("which photo?")?;
    std::fs::create_dir_all(&out)?;
    let baked = bake::open(Path::new(&photo), o, false, None)?;
    let gpu = Gpu::new(render::instance(), None)?;
    let r = Renderer::new(&gpu, Offscreen::FORMAT, &baked);
    let target = Offscreen::new(&gpu, w as u32, h as u32);
    let mut look = Look::new(screen_mm(w, h));
    look.show_hidden = hidden;
    while let Some(p) = a.next() {
        let v: Vec<f32> = p.split(',').map(|s| s.parse()).collect::<Result<_, _>>()?;
        let [x, y, z] = v[..] else { bail!("eye position must be X,Y,Z") };
        r.draw(&gpu, target.view(), &look, Eye { x, y, z });
        let file = out.join(format!("view_{x}_{y}_{z}.png"));
        image::DynamicImage::ImageRgba8(target.read(&gpu)?).to_rgb8().save(&file)?;
        println!("{}", file.display());
    }
    Ok(())
}

fn bench(mut a: Args) -> Result<()> {
    let o = options(&mut a)?;
    let (w, h) = (o.screen_w, o.screen_h);
    let photo = a.next().context("which photo?")?;
    let baked = bake::open(Path::new(&photo), o, false, None)?;
    let gpu = Gpu::new(render::instance(), None)?;
    let r = Renderer::new(&gpu, Offscreen::FORMAT, &baked);
    let target = Offscreen::new(&gpu, w as u32, h as u32);
    let look = Look::new(screen_mm(w, h));
    println!("{}", gpu.adapter.get_info().name);
    for x in [0.0, 40.0, 100.0, 200.0] {
        let eye = Eye { x, y: 0.0, z: 600.0 };
        r.draw(&gpu, target.view(), &look, eye);
        render::wait(&gpu)?;
        let t = Instant::now();
        for _ in 0..100 {
            r.draw(&gpu, target.view(), &look, eye);
        }
        render::wait(&gpu)?;
        println!("eye {x:>4} mm: {:.2} ms per frame", t.elapsed().as_secs_f32() * 10.0);
    }
    Ok(())
}

/// Searches filter settings on recordings made with DEPTHPAPER_TRACE (see app.rs).
fn tune(mut a: Args) -> Result<()> {
    use motion::{Sample, Tuning, replay};
    use rayon::prelude::*;
    let mut traces: Vec<Vec<Sample>> = vec![];
    while let Some(file) = a.next() {
        let read = |l: &str| -> Result<Sample> {
            let v: Vec<f64> = l.split(',').map(|s| s.parse()).collect::<Result<_, _>>()?;
            let [t, ready, x, y, z] = v[..] else { bail!("damaged recording") };
            Ok((t, ready, Eye { x: x as f32, y: y as f32, z: z as f32 }))
        };
        traces.push(std::fs::read_to_string(file)?.lines().map(read).collect::<Result<_>>()?);
    }
    let everything: Vec<&[Sample]> = traces.iter().map(|t| &t[..]).collect();
    println!("current settings: {:?}", Tuning::default());
    for (i, t) in everything.iter().enumerate() {
        println!("  recording {}: {:.2?}", i + 1, replay(t, Tuning::default()));
    }
    // Smoothness and accuracy pull in opposite directions; `move_hz` is the balance between
    // them. For each balance the other settings are chosen as well as possible.
    for move_hz in [1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 7.0] {
        let mut all = vec![];
        for accel in [400.0, 800.0, 1500.0, 3000.0] {
            for calm_hz in [0.5, 0.8, 1.2] {
                for sure_from in [10.0, 20.0, 30.0] {
                    for sure_span in [20.0, 50.0, 100.0] {
                        for trust in [0.7, 0.8, 0.9, 1.0] {
                            for gap in [2.0, 3.0, 5.0, 8.0] {
                                all.push(Tuning { calm_hz, move_hz, accel, sure_from, sure_span, trust, gap, ..Default::default() });
                            }
                        }
                    }
                }
            }
        }
        let cost = |t: &Tuning| -> f64 {
            let one = |s: motion::Score| {
                s.moving[0] + 0.5 * s.moving[1] + 0.5 * s.still[1] + 3.0 * s.rough + 40.0 * (s.tremble - 0.12).max(0.0)
            };
            everything.iter().map(|h| one(replay(h, *t))).sum()
        };
        let (c, t) = all.par_iter().map(|t| (cost(t), *t)).min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
        println!("spring {move_hz} Hz, cost {c:.1}: {t:?}");
        for (i, trace) in everything.iter().enumerate() {
            println!("  recording {}: {:.2?}", i + 1, replay(trace, t));
        }
    }
    Ok(())
}
