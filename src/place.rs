//! Where the program keeps its files. Installed from the Microsoft Store it may only read its
//! own folder, so everything it writes goes to the folders Windows gives the package and
//! deletes together with it. A build run from the project keeps its files in the project.

use std::path::PathBuf;
use std::sync::OnceLock;

use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;
use windows::core::PWSTR;

use crate::nn;

/// Family name of the installed package; `None` when run without one.
pub fn package() -> Option<&'static str> {
    static NAME: OnceLock<Option<String>> = OnceLock::new();
    NAME.get_or_init(|| unsafe {
        let mut name = [0u16; 256];
        let mut n = name.len() as u32;
        let r = GetCurrentPackageFamilyName(&mut n, Some(PWSTR(name.as_mut_ptr())));
        r.is_ok().then(|| String::from_utf16_lossy(&name[..(n as usize).saturating_sub(1)]))
    })
    .as_deref()
}

fn package_folder(name: &str) -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join("Packages").join(package()?).join(name))
}

pub fn settings_file() -> PathBuf {
    package_folder("LocalState").unwrap_or_else(nn::app_root).join("settings.json")
}

/// Finished scenes and the log. Windows does not back this folder up.
pub fn cache() -> PathBuf {
    package_folder("LocalCache").unwrap_or_else(nn::app_root).join("cache")
}
