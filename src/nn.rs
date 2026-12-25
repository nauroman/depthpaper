//! Neural network runtime: loads ONNX Runtime and opens model sessions.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result, anyhow};
use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;

/// Folder that holds `models/` and `runtime/`.
pub fn app_root() -> PathBuf {
    if let Ok(p) = std::env::var("DEPTHPAPER_ROOT") {
        return PathBuf::from(p);
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let mut dir = exe.parent();
    while let Some(d) = dir {
        if d.join("models").is_dir() {
            return d.to_path_buf();
        }
        dir = d.parent();
    }
    std::env::current_dir().unwrap_or_default()
}

pub fn model_path(name: &str) -> PathBuf {
    app_root().join("models").join(name)
}

fn environment() -> Result<&'static Environment> {
    static ENV: OnceLock<std::result::Result<Environment, String>> = OnceLock::new();
    ENV.get_or_init(|| {
        let rt = app_root().join("runtime");
        #[cfg(windows)]
        preload(&rt.join("DirectML.dll"));
        ort::init_from(rt.join("onnxruntime.dll"))
            .map_err(|e| e.to_string())?
            .with_name("depthpaper")
            .with_telemetry(false)
            .build()
            .map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(|e| anyhow!("ONNX Runtime: {e}"))
}

/// Loads our DirectML first, otherwise the older copy from System32 would be used.
#[cfg(windows)]
fn preload(dll: &Path) {
    use windows::Win32::System::LibraryLoader::LoadLibraryW;
    use windows::core::HSTRING;
    unsafe {
        let _ = LoadLibraryW(&HSTRING::from(dll.as_os_str()));
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Device {
    Gpu,
    /// CPU with a fixed number of threads.
    Cpu(usize),
    /// The same for small networks that run all day: threads sleep between two pictures
    /// instead of waiting busily for the next one.
    Calm(usize),
}

/// CPU device for heavy one-off work.
pub fn cpu() -> Device {
    let threads = || std::thread::available_parallelism().map_or(4, |n| n.get()) / 2;
    // The variable is for tests: how long it takes on a smaller computer.
    let given = std::env::var("DEPTHPAPER_CPU_THREADS").ok().and_then(|v| v.parse().ok());
    Device::Cpu(given.unwrap_or_else(threads).clamp(1, 16))
}

pub fn open(path: &Path, device: Device) -> Result<Session> {
    let env = environment()?;
    let e = |e: String| anyhow!("{}: {e}", path.display());
    let mut b = Session::builder(env)
        .map_err(|x| e(x.to_string()))?
        .with_optimization_level(GraphOptimizationLevel::All)
        .map_err(|x| e(x.to_string()))?;
    match device {
        Device::Gpu => {
            use ort::ep::directml::{DirectML, PerformancePreference};
            b = b
                .with_memory_pattern(false)
                .map_err(|x| e(x.to_string()))?
                .with_parallel_execution(false)
                .map_err(|x| e(x.to_string()))?
                .with_execution_providers([DirectML::default()
                    .with_performance_preference(PerformancePreference::HighPerformance)
                    .build()
                    .error_on_failure()])
                .map_err(|x| e(x.to_string()))?;
        }
        Device::Cpu(threads) => {
            b = b.with_intra_threads(threads).map_err(|x| e(x.to_string()))?;
        }
        Device::Calm(threads) => {
            b = b
                .with_intra_threads(threads)
                .map_err(|x| e(x.to_string()))?
                .with_intra_op_spinning(false)
                .map_err(|x| e(x.to_string()))?;
        }
    }
    b.commit_from_file(path)
        .map_err(|x| anyhow!("{x}"))
        .with_context(|| format!("cannot open model {}", path.display()))
}

/// Opens on the GPU, falling back to the CPU when the model does not run there.
pub fn open_prefer_gpu(path: &Path) -> Result<(Session, Device)> {
    // For tests: how it goes on a computer without a suitable graphics card.
    if std::env::var_os("DEPTHPAPER_NO_GPU").is_some() {
        return Ok((open(path, cpu())?, cpu()));
    }
    match open(path, Device::Gpu) {
        Ok(s) => Ok((s, Device::Gpu)),
        Err(err) => {
            eprintln!("GPU session failed, using CPU: {err:#}");
            let d = cpu();
            Ok((open(path, d)?, d))
        }
    }
}
