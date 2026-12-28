//! Prepares a photo in a process of its own. The networks take many gigabytes meanwhile, and
//! ONNX Runtime does not give all of them back: 2.7 GB stayed on a Mac. When a process ends,
//! everything is free again. And a failing driver takes only that process with it.
//!
//! The other process is this program too, started as `prepare`. It writes the scene into the
//! cache and tells every quarter of a second how far it is.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use crate::progress::{self, Progress};
use crate::scene::BuildOptions;
use crate::{bake, meter};

/// The process at work; 0: none.
static PROCESS: AtomicU32 = AtomicU32::new(0);
/// Processor time of all processes started here, in the units of `meter::own_time`.
static TIME: AtomicU64 = AtomicU64::new(0);

/// The process at work. What it does to the computer is our doing, see meter.rs.
pub fn process() -> Option<u32> {
    Some(PROCESS.load(Ordering::Relaxed)).filter(|p| *p != 0)
}

pub fn time() -> u64 {
    TIME.load(Ordering::Relaxed)
}

/// Builds the scene of a photo into the cache. Stops early when it is no longer `wanted`.
pub fn build(photo: &Path, o: &BuildOptions, wanted: impl Fn() -> bool) -> Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("prepare").arg(serde_json::to_string(o)?).arg(photo).stdin(Stdio::null()).stdout(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows::Win32::System::Threading::CREATE_NO_WINDOW;
        command.creation_flags(CREATE_NO_WINDOW.0);
    }
    let mut child = command.spawn().context("the second process does not start")?;
    PROCESS.store(child.id(), Ordering::Relaxed);
    let before = time();
    let lines = BufReader::new(child.stdout.take().context("no pipe")?).lines();
    let mut stopped = false;
    for (p, spent) in lines.map_while(Result::ok).filter_map(|l| understood(&l)) {
        progress::tell(p);
        TIME.store(before + spent, Ordering::Relaxed);
        if !wanted() {
            stopped = child.kill().is_ok();
            break;
        }
    }
    let end = child.wait();
    PROCESS.store(0, Ordering::Relaxed);
    if stopped {
        bail!("another picture is wanted now");
    }
    let end = end?;
    ensure!(end.success(), "the second process ended with {end}");
    Ok(())
}

/// The work of the second process.
pub fn prepare(options: &str, photo: &Path) -> Result<()> {
    let o: BuildOptions = serde_json::from_str(options)?;
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let p = progress::now().unwrap_or(Progress { percent: 0, left: None });
            // Nobody listens any more: the program has ended, so the scene is not needed.
            let mut out = std::io::stdout();
            if writeln!(out, "{}", line(p, meter::own_time())).and_then(|_| out.flush()).is_err() {
                end();
            }
        }
    });
    bake::open(photo, o, true, None).map(drop)
}

/// Ends at once, without taking the networks apart while they are at work.
fn end() -> ! {
    #[cfg(target_os = "macos")]
    crate::menu::leave(1);
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        let _ = TerminateProcess(GetCurrentProcess(), 1);
        std::process::exit(1)
    }
}

fn line(p: Progress, spent: u64) -> String {
    format!("{} {} {spent}", p.percent, p.left.map_or("-".into(), |l| format!("{l:.1}")))
}

fn understood(line: &str) -> Option<(Progress, u64)> {
    let mut parts = line.split(' ');
    let percent = parts.next()?.parse().ok()?;
    let left = parts.next()?.parse().ok();
    Some((Progress { percent, left }, parts.next()?.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_told_is_understood() {
        for p in [Progress { percent: 0, left: None }, Progress { percent: 43, left: Some(61.5) }] {
            assert_eq!(understood(&line(p, 1234)), Some((p, 1234)));
        }
        assert_eq!(understood("something else"), None);
        assert_eq!(understood(""), None);
    }
}
