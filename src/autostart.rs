//! Start together with Windows.
//!
//! An entry in the user's own "Run" list: no administrator needed, and the user sees it in
//! the Task Manager under "Startup apps". The Task Manager does not delete an entry to
//! disable it but notes that in a second list, which has to be respected here too.
//!
//! Installed from the Microsoft Store the program has a startup task instead (packaging/
//! AppxManifest.xml). Windows shows it in Settings > Apps > Startup, and once the user has
//! disabled it there, only the user can enable it again.

use std::path::Path;

use anyhow::{Context, Result, anyhow, ensure};
use windows::ApplicationModel::{StartupTask, StartupTaskState};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Registry::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::place;

/// Also named in packaging/AppxManifest.xml.
const TASK: &str = "DepthPaperStartup";

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const APPROVED: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
const NAME: PCWSTR = w!("DepthPaper");

/// Whether Windows will start the wallpaper at the next sign-in.
pub fn is_on() -> bool {
    match place::package() {
        Some(_) => task(None).unwrap_or(false),
        None => is_on_as(NAME),
    }
}

/// Returns whether it is now as wanted; `false`: only the user can change it, in Settings.
pub fn set(on: bool) -> Result<bool> {
    if place::package().is_some() {
        return Ok(task(Some(on))? == on);
    }
    let exe = std::env::current_exe()?.with_file_name("DepthPaper.exe");
    ensure!(!on || exe.is_file(), "{} is missing", exe.display());
    set_as(NAME, on.then_some(&exe))?;
    Ok(true)
}

/// The startup task of the package: changes it if wanted and returns whether it is on.
fn task(want: Option<bool>) -> Result<bool> {
    // On a thread of its own: Windows answers later, and the caller may have a window.
    std::thread::spawn(move || -> Result<bool> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let task = StartupTask::GetAsync(&HSTRING::from(TASK))?.join()?;
        let state = match want {
            Some(true) => task.RequestEnableAsync()?.join()?,
            Some(false) => {
                task.Disable()?;
                task.State()?
            }
            None => task.State()?,
        };
        Ok(matches!(state, StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy))
    })
    .join()
    .map_err(|_| anyhow!("the startup task cannot be asked"))?
}

fn is_on_as(name: PCWSTR) -> bool {
    // An odd first byte in the second list means "disabled in the Task Manager".
    read(RUN, name, RRF_RT_REG_SZ).is_some()
        && read(APPROVED, name, RRF_RT_REG_BINARY).is_none_or(|v| v.first().is_none_or(|b| b % 2 == 0))
}

fn set_as(name: PCWSTR, exe: Option<&Path>) -> Result<()> {
    let done = |e: windows::Win32::Foundation::WIN32_ERROR| {
        if e == ERROR_FILE_NOT_FOUND { Ok(()) } else { e.ok() }
    };
    unsafe {
        match exe {
            Some(exe) => {
                let line = HSTRING::from(format!("\"{}\"", exe.display()));
                let bytes = (line.len() as u32 + 1) * 2;
                RegSetKeyValueW(HKEY_CURRENT_USER, RUN, name, REG_SZ.0, Some(line.as_ptr() as *const _), bytes)
                    .ok()
                    .context("Windows refused the startup entry")?;
            }
            None => done(RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, name)).context("cannot remove the startup entry")?,
        }
        // The user has just decided anew, so an older decision in the Task Manager is void.
        done(RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, name)).context("cannot reset the startup entry")
    }
}

fn read(key: PCWSTR, name: PCWSTR, kind: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 2048];
    let mut n = buf.len() as u32;
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key, name, kind, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut n))
    };
    buf.truncate(n as usize);
    (r == ERROR_SUCCESS).then_some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uses an entry of its own, so the real one is never touched.
    #[test]
    fn entry_is_written_disabled_and_removed() {
        let name = w!("DepthPaper-test");
        let exe = Path::new(r"C:\Some folder\DepthPaper.exe");
        set_as(name, None).unwrap();
        assert!(!is_on_as(name));
        set_as(name, Some(exe)).unwrap();
        let line = read(RUN, name, RRF_RT_REG_SZ).unwrap();
        // What the Task Manager writes when the user disables the entry there.
        let off = [3u8, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];
        let on = is_on_as(name);
        unsafe {
            RegSetKeyValueW(HKEY_CURRENT_USER, APPROVED, name, REG_BINARY.0, Some(off.as_ptr() as *const _), 12)
                .ok()
                .unwrap();
        }
        let disabled = !is_on_as(name);
        set_as(name, Some(exe)).unwrap();
        let again = is_on_as(name);
        set_as(name, None).unwrap();
        let line: Vec<u16> = line.chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        assert_eq!(String::from_utf16_lossy(&line), "\"C:\\Some folder\\DepthPaper.exe\"\0");
        assert!(on && disabled && again && !is_on_as(name));
    }
}
