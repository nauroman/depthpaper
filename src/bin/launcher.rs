//! What the user starts: `DepthPaper.exe`. The wallpaper itself is `depthpaper-engine.exe` in
//! the same folder. This one has no console window, stays in the background and starts the
//! engine again when it needs that or has failed. It is also the one Windows closes for an
//! update from the Microsoft Store and opens again afterwards.

#![windows_subsystem = "windows"]

#[allow(dead_code)]
#[path = "../again.rs"]
mod again;

use std::time::Duration;

/// Failures in a row after which it gives up.
const TRIES: u32 = 8;

/// Pause before the next start and the number of failures in a row; `None`: stay away.
fn next(code: i32, ran: Duration, failures: u32) -> Option<(Duration, u32)> {
    match code {
        // Ended by the user (in the menu or in the Task Manager) or by Windows.
        0 | 1 | again::CLOSED => None,
        again::AGAIN => Some((Duration::from_secs(3), 0)),
        _ => {
            let n = if ran > Duration::from_secs(600) { 0 } else { failures };
            (n < TRIES).then(|| (Duration::from_secs(5 << n), n + 1))
        }
    }
}

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    /// Windows adds this when it opens the program again after an update.
    const RESTARTED: &str = "--restarted";
    /// The console exists but is never shown.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let host = host::open(RESTARTED);
    let mut wallpaper = Command::new(std::env::current_exe()?.with_file_name("depthpaper-engine.exe"));
    wallpaper
        .args(["run", "--background"])
        .args(std::env::args_os().skip(1).filter(|a| a != RESTARTED))
        .env(again::LOOKED_AFTER, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let mut failures = 0;
    loop {
        let started = std::time::Instant::now();
        host.let_it_come_to_the_front();
        let mut engine = wallpaper.spawn()?;
        host.wait(Some(&engine), None);
        if host.closing() {
            // It got the same message from Windows; give it a moment to put everything away.
            host.ask_to_quit();
            host.wait_for_end(&engine, Duration::from_secs(4));
            let _ = engine.kill();
            return Ok(());
        }
        let code = engine.wait()?.code().unwrap_or(0);
        if code == again::CLOSED {
            // The engine was told first. Windows opens again only what it has closed itself.
            host.wait(None, Some(Duration::from_secs(30)));
            return Ok(());
        }
        let Some((pause, n)) = next(code, started.elapsed(), failures) else { return Ok(()) };
        failures = n;
        host.wait(None, Some(pause));
        if host.closing() {
            return Ok(());
        }
        let why = if code == again::AGAIN { "the desktop changed".into() } else { format!("exit code {code:#x}, attempt {n}") };
        wallpaper.env(again::RELAUNCHED, why);
    }
}

#[cfg(not(windows))]
fn main() {}

/// An invisible window. Windows sends it a message before it closes the program, and only a
/// program that has asked for it is opened again after an update.
#[cfg(windows)]
mod host {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Recovery::*;
    use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{HSTRING, w};

    use crate::again;

    static CLOSING: AtomicBool = AtomicBool::new(false);

    pub struct Host;

    fn register(argument: &str) {
        // Not after a crash, a hang or a restart of Windows: that is the business of `next`
        // and of the start at sign-in.
        let when = RESTART_NO_CRASH | RESTART_NO_HANG | RESTART_NO_REBOOT;
        unsafe {
            let _ = RegisterApplicationRestart(&HSTRING::from(argument), when);
        }
    }

    unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_QUERYENDSESSION => {
                if lp.0 as u32 & ENDSESSION_CLOSEAPP == 0 {
                    // The user signs out: the start at sign-in opens it then.
                    unsafe {
                        let _ = UnregisterApplicationRestart();
                    }
                }
                LRESULT(1)
            }
            WM_ENDSESSION if wp.0 == 0 => LRESULT(0),
            WM_ENDSESSION | WM_CLOSE => {
                CLOSING.store(true, Ordering::Relaxed);
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
        }
    }

    pub fn open(restart_argument: &str) -> Host {
        register(restart_argument);
        unsafe {
            let inst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let class = w!("DepthPaper.host");
            RegisterClassExW(&WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(proc),
                hInstance: inst,
                lpszClassName: class,
                ..Default::default()
            });
            // Top-level: message-only windows are not told when Windows closes programs.
            let _ = CreateWindowExW(WS_EX_TOOLWINDOW, class, w!("DepthPaper"), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst), None);
        }
        Host
    }

    impl Host {
        pub fn closing(&self) -> bool {
            CLOSING.load(Ordering::Relaxed)
        }

        /// The question at the first start belongs in front of the other windows.
        pub fn let_it_come_to_the_front(&self) {
            unsafe {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
            }
        }

        /// Handles messages until the engine ends, the time is over or Windows closes us.
        pub fn wait(&self, engine: Option<&Child>, limit: Option<Duration>) {
            let started = Instant::now();
            let handles: Vec<HANDLE> = engine.iter().map(|e| HANDLE(e.as_raw_handle())).collect();
            while !self.closing() {
                let left = match limit {
                    Some(l) if started.elapsed() >= l => return,
                    Some(l) => (l - started.elapsed()).as_millis() as u32 + 1,
                    None => INFINITE,
                };
                unsafe {
                    let handles = (!handles.is_empty()).then_some(&handles[..]);
                    let what = MsgWaitForMultipleObjectsEx(handles, left, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                    if handles.is_some() && what == WAIT_OBJECT_0 {
                        return;
                    }
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&msg);
                    }
                }
            }
        }

        pub fn ask_to_quit(&self) {
            unsafe {
                if let Ok(h) = FindWindowW(&HSTRING::from(again::TRAY_CLASS), None) {
                    let _ = PostMessageW(Some(h), again::QUIT, WPARAM(0), LPARAM(0));
                }
            }
        }

        pub fn wait_for_end(&self, engine: &Child, limit: Duration) {
            unsafe {
                WaitForSingleObject(HANDLE(engine.as_raw_handle()), limit.as_millis() as u32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_again_only_when_the_user_did_not_end_it() {
        let s = Duration::from_secs;
        assert_eq!(next(0, s(5), 0), None);
        assert_eq!(next(1, s(5), 0), None);
        assert_eq!(next(again::CLOSED, s(5), 0), None);
        assert_eq!(next(again::AGAIN, s(5), 7), Some((s(3), 0)));
        // An access violation counts as a failure like any other.
        assert_eq!(next(again::FAILED, s(5), 0), Some((s(5), 1)));
        assert_eq!(next(0xC000_0005u32 as i32, s(5), 3), Some((s(40), 4)));
        assert_eq!(next(again::FAILED, s(5), TRIES), None);
        assert_eq!(next(again::FAILED, s(3600), TRIES), Some((s(5), 1)));
    }
}
