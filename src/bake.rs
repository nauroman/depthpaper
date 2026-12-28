//! GPU-ready scene data and its on-disk cache.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use half::f16;
use sha2::{Digest, Sha256};

use crate::apart;
use crate::place;
use crate::progress;
use crate::scene::{self, BuildOptions, Scene};

pub struct Baked {
    pub w: u32,
    pub h: u32,
    pub margin_x: u32,
    pub margin_y: u32,
    /// RGBA8 sRGB; alpha = halo mask.
    pub front: Vec<u8>,
    pub back: Vec<u8>,
    /// Nearness as f16.
    pub front_near: Vec<u8>,
    pub back_near: Vec<u8>,
}

const MAGIC: &[u8; 8] = b"3DFRAME1";

impl Baked {
    fn from_scene(s: &Scene) -> Self {
        let near = |p: &crate::img::Plane| -> Vec<u8> {
            p.d.iter().flat_map(|v| f16::from_f32(*v).to_le_bytes()).collect()
        };
        Self {
            w: s.w as u32,
            h: s.h as u32,
            margin_x: s.margin_x as u32,
            margin_y: s.margin_y as u32,
            front: s.front.to_rgba8(Some(&s.halo)),
            back: s.back.to_rgba8(None),
            front_near: near(&s.front_near),
            back_near: near(&s.back_near),
        }
    }

    fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("part");
        let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        f.write_all(MAGIC)?;
        for v in [self.w, self.h, self.margin_x, self.margin_y] {
            f.write_all(&v.to_le_bytes())?;
        }
        for part in [&self.front, &self.back, &self.front_near, &self.back_near] {
            f.write_all(part)?;
        }
        f.flush()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    fn load(path: &Path) -> Result<Self> {
        let mut f = std::fs::File::open(path)?;
        let mut head = [0u8; 24];
        f.read_exact(&mut head)?;
        ensure!(&head[..8] == MAGIC, "not a scene file");
        let n = |i: usize| u32::from_le_bytes(head[8 + i * 4..12 + i * 4].try_into().unwrap());
        let (w, h) = (n(0), n(1));
        ensure!(w <= 16384 && h <= 16384, "scene size is out of range");
        let px = w as usize * h as usize;
        ensure!(f.metadata()?.len() == 24 + px as u64 * 12, "scene file is damaged");
        let mut part = |bytes: usize| -> Result<Vec<u8>> {
            let mut v = vec![0u8; bytes];
            f.read_exact(&mut v)?;
            Ok(v)
        };
        Ok(Self {
            w,
            h,
            margin_x: n(2),
            margin_y: n(3),
            front: part(px * 4)?,
            back: part(px * 4)?,
            front_near: part(px * 2)?,
            back_near: part(px * 2)?,
        })
    }
}

fn cache_path(photo: &Path, o: &BuildOptions) -> Result<PathBuf> {
    let mut h = Sha256::new();
    h.update(std::fs::read(photo).with_context(|| format!("cannot read {}", photo.display()))?);
    h.update(format!("{o:?} v{}", scene::SCENE_VERSION));
    let name: String = h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect();
    Ok(place::cache().join(name + ".scene"))
}

fn cached(path: &Path) -> Option<Baked> {
    match Baked::load(path) {
        Ok(b) => {
            // Remember that it is still in use.
            if let Ok(f) = std::fs::File::options().append(true).open(path) {
                f.set_modified(std::time::SystemTime::now()).ok();
            }
            return Some(b);
        }
        Err(e) if path.exists() => eprintln!("cached scene ignored: {e:#}"),
        Err(_) => {}
    }
    None
}

/// Like `open`, but a second process builds the scene, see apart.rs. It stops when the scene is
/// no longer `wanted`.
pub fn open_apart(photo: &Path, o: BuildOptions, wanted: impl Fn() -> bool) -> Result<Baked> {
    let path = cache_path(photo, &o)?;
    if let Some(b) = cached(&path) {
        return Ok(b);
    }
    let _counting = progress::begin();
    apart::build(photo, &o, wanted)?;
    Baked::load(&path).context("the prepared scene is missing")
}

/// Opens the scene of a photo, building it first if it is not cached yet.
pub fn open(photo: &Path, o: BuildOptions, rebuild: bool, debug: Option<&Path>) -> Result<Baked> {
    let path = cache_path(photo, &o)?;
    if !rebuild && debug.is_none() {
        if let Some(b) = cached(&path) {
            return Ok(b);
        }
    }
    eprintln!("building 3D scene from {}", photo.display());
    let _counting = progress::begin();
    let b = Baked::from_scene(&scene::build(photo, o, debug)?);
    std::fs::create_dir_all(path.parent().unwrap())?;
    b.save(&path)?;
    forget_old(path.parent().unwrap(), KEEP);
    Ok(b)
}

/// Scenes kept on disk; each takes about 130 MB.
const KEEP: usize = 12;

/// Deletes all but the `keep` most recently used scenes.
fn forget_old(dir: &Path, keep: usize) {
    let Ok(files) = std::fs::read_dir(dir) else { return };
    let mut scenes: Vec<_> = files
        .flatten()
        .map(|f| f.path())
        .filter(|p| p.extension().is_some_and(|e| e == "scene"))
        .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
        .collect();
    scenes.sort();
    scenes.reverse();
    for (_, old) in scenes.into_iter().skip(keep) {
        std::fs::remove_file(old).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_old_scenes_are_deleted() {
        let dir = std::env::temp_dir().join(format!("depthpaper-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let day = std::time::Duration::from_secs(86400);
        for i in 0..5u32 {
            let f = std::fs::File::create(dir.join(format!("{i}.scene"))).unwrap();
            f.set_modified(std::time::SystemTime::now() - day * i).unwrap();
        }
        std::fs::File::create(dir.join("run.log")).unwrap().set_modified(std::time::SystemTime::now() - day * 9).unwrap();
        forget_old(&dir, 3);
        let mut left: Vec<String> =
            std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(left, ["0.scene", "1.scene", "2.scene", "run.log"]);
    }
}
