//! Where the program keeps its files on a Mac. The installed program may not change its own
//! folder, so everything it writes goes to the user's Library. A build run from the project
//! keeps its files in the project.

use std::path::PathBuf;
use std::sync::OnceLock;

use crate::nn;

/// The installed `DepthPaper.app` this program runs from; `None` when run without one.
pub fn bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let app = exe.parent()?.parent()?.parent()?;
    (app.extension()? == "app" && app.join("Contents/Info.plist").is_file()).then(|| app.to_path_buf())
}

/// The same as text, for the log.
pub fn package() -> Option<&'static str> {
    static NAME: OnceLock<Option<String>> = OnceLock::new();
    NAME.get_or_init(|| bundle().map(|b| b.display().to_string())).as_deref()
}

fn library(folder: &str) -> Option<PathBuf> {
    bundle()?;
    Some(PathBuf::from(std::env::var_os("HOME")?).join("Library").join(folder).join("DepthPaper"))
}

pub fn settings_file() -> PathBuf {
    library("Application Support").unwrap_or_else(nn::app_root).join("settings.json")
}

/// Finished scenes and the log. macOS does not back this folder up.
pub fn cache() -> PathBuf {
    library("Caches").unwrap_or_else(|| nn::app_root().join("cache"))
}

/// The neural networks; see fetch.rs.
pub fn models() -> PathBuf {
    library("Application Support").unwrap_or_else(nn::app_root).join("models")
}

/// Folder of ONNX Runtime.
pub fn runtime() -> PathBuf {
    bundle().map_or_else(|| nn::app_root().join("runtime"), |b| b.join("Contents/Frameworks"))
}
