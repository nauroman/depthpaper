//! Downloads the neural networks at the first start. They are far too large for an installer
//! and an update (930 MB), and they rarely change. Every file is pinned to an exact revision and
//! checked by SHA-256; scripts/fetch-models.ps1 names the same files.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};

use crate::desktop;
use crate::place;
use crate::words::say;

struct Model {
    /// Repository and revision on huggingface.co.
    at: &'static str,
    file: &'static str,
    size: u64,
    sha: &'static str,
}

/// The small ones first: with them the program can follow the head already.
const MODELS: [Model; 4] = [
    Model {
        at: "opencv/face_detection_yunet/resolve/3cc26e7f1014a5ee5d74a42acee58bafc9d0a310",
        file: "face_detection_yunet_2023mar.onnx",
        size: 232_589,
        sha: "8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4",
    },
    Model {
        at: "fernandotonon/QtMeshEditor-facemesh-onnx/resolve/32714088ed9830a98df6ee653ad406a3b83ef014",
        file: "face_landmarks.onnx",
        size: 4_920_979,
        sha: "d16e5a55e6a480284d468ee32469692464049518c311662ab3956681de31e3e9",
    },
    Model {
        at: "Carve/LaMa-ONNX/resolve/c3c0c9e468934d62e79c329e35d82dd09ff8c444",
        file: "lama_fp32.onnx",
        size: 208_044_816,
        sha: "1faef5301d78db7dda502fe59966957ec4b79dd64e16f03ed96913c7a4eb68d6",
    },
    Model {
        at: "Jens-Duttke/Depth-Anything-3-MONO-ONNX/resolve/17ee0593a09b26b69e0922f1e794fa32b025349e",
        file: "da-v3-mono-large_fp16_opset21_optimized.onnx",
        size: 687_732_291,
        sha: "33f7e4e609bb13ba7874edcc274a92a6ca5cbea8d1c54abeb1dbb2e7441fb764",
    },
];

static READY: AtomicBool = AtomicBool::new(false);
static BYTES: AtomicU64 = AtomicU64::new(0);

/// Whether all networks are there. The first call starts to download those that are not.
pub fn ready() -> bool {
    static START: Once = Once::new();
    START.call_once(|| {
        if missing().next().is_none() {
            READY.store(true, Ordering::Relaxed);
        } else {
            std::thread::spawn(download);
        }
    });
    READY.load(Ordering::Relaxed)
}

/// Waits until they are there; for the command line.
pub fn wait() {
    let mut told = None;
    while !ready() {
        if percent() != told {
            told = percent();
            eprintln!("downloading the neural networks, {} %", told.unwrap_or(0));
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// How much is there, while something is missing.
pub fn percent() -> Option<u8> {
    let all: u64 = MODELS.iter().map(|m| m.size).sum();
    (!READY.load(Ordering::Relaxed)).then(|| (BYTES.load(Ordering::Relaxed) * 100 / all).min(99) as u8)
}

fn size(p: &Path) -> u64 {
    p.metadata().map_or(0, |m| m.len())
}

fn missing() -> impl Iterator<Item = &'static Model> {
    MODELS.iter().filter(|m| size(&place::models().join(m.file)) != m.size)
}

fn download() {
    eprintln!("{} downloading the neural networks to {}", desktop::time(), place::models().display());
    desktop::notify(say(
        "Downloading the neural networks, 900 MB. This happens only once; the menu of this icon shows how far it is.",
        "Загружаю нейросети, 900 МБ. Это нужно один раз; сколько осталось, видно в меню этого значка.",
    ));
    let mut told = false;
    while let Err(e) = all() {
        eprintln!("{} download: {e:#}", desktop::time());
        if !told {
            desktop::notify(say(
                "The neural networks could not be downloaded. DepthPaper keeps trying; check the internet connection and the free space on the disk.",
                "Не удалось загрузить нейросети. DepthPaper будет пробовать снова; проверьте подключение к интернету и свободное место на диске.",
            ));
            told = true;
        }
        std::thread::sleep(Duration::from_secs(30));
    }
    eprintln!("{} the neural networks are here", desktop::time());
    READY.store(true, Ordering::Relaxed);
}

fn all() -> Result<()> {
    std::fs::create_dir_all(place::models())?;
    let mut before = 0;
    for m in &MODELS {
        let file = place::models().join(m.file);
        if size(&file) != m.size {
            one(m, &file, before).with_context(|| m.file)?;
        }
        before += m.size;
        BYTES.store(before, Ordering::Relaxed);
    }
    Ok(())
}

fn one(m: &Model, file: &Path, before: u64) -> Result<()> {
    let part = file.with_extension("part");
    if size(&part) > m.size {
        std::fs::remove_file(&part)?;
    }
    if size(&part) < m.size {
        let mut there = size(&part);
        let mut out = std::fs::File::options().create(true).append(true).open(&part)?;
        // macOS brings curl along. It continues where the last attempt stopped, and it writes
        // into a pipe: so it ends by itself when this program ends, in whatever way.
        let mut curl = Command::new("/usr/bin/curl")
            .args(["--fail", "--location", "--silent", "--show-error", "--proto", "=https", "--proto-redir", "=https"])
            .args(["--connect-timeout", "20", "--speed-limit", "1000", "--speed-time", "60"])
            .args(["--user-agent", "DepthPaper", "--continue-at", &there.to_string()])
            .arg(format!("https://huggingface.co/{}/{}", m.at, m.file))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .context("curl does not start")?;
        let copied = (|| -> Result<()> {
            let mut from = curl.stdout.take().context("no pipe")?;
            let mut buf = vec![0u8; 1 << 16];
            loop {
                let n = from.read(&mut buf)?;
                if n == 0 {
                    return Ok(());
                }
                out.write_all(&buf[..n])?;
                there += n as u64;
                BYTES.store(before + there, Ordering::Relaxed);
            }
        })();
        // The pipe is closed now, so curl does not wait for anything.
        let end = curl.wait()?;
        copied?;
        ensure!(end.success(), "curl ended with {end}");
        ensure!(there == m.size, "{there} bytes instead of {}", m.size);
    }
    if let Err(e) = check(&part, m) {
        std::fs::remove_file(&part)?;
        return Err(e);
    }
    std::fs::rename(&part, file)?;
    Ok(())
}

fn check(part: &Path, m: &Model) -> Result<()> {
    let mut f = std::fs::File::open(part)?;
    let (mut sum, mut buf) = (Sha256::new(), vec![0u8; 1 << 20]);
    loop {
        match f.read(&mut buf)? {
            0 => break,
            n => sum.update(&buf[..n]),
        }
    }
    let got: String = sum.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != m.sha {
        bail!("the file is not the expected one: {got}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_file_is_refused() {
        let part = std::env::temp_dir().join(format!("depthpaper-check-{}", std::process::id()));
        std::fs::write(&part, "abc").unwrap();
        let m = |sha| Model { at: "", file: "", size: 3, sha };
        let good = check(&part, &m("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
        let bad = check(&part, &m("00"));
        std::fs::remove_file(&part).unwrap();
        assert!(good.is_ok() && bad.is_err());
    }
}
