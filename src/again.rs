//! How `DepthPaper.exe` and the wallpaper it looks after tell each other to start again.

/// Set for a copy that replaces the previous one; holds the reason.
pub const RELAUNCHED: &str = "DEPTHPAPER_RELAUNCHED";

/// Set when `DepthPaper.exe` waits for this copy and starts the next one.
pub const LOOKED_AFTER: &str = "DEPTHPAPER_LOOKED_AFTER";

/// Exit code: Explorer or the monitors changed, a new copy is needed.
pub const AGAIN: i32 = 75;

/// Exit code: something went wrong. Not 1, because that is what the Task Manager uses when
/// the user ends the program there, and then it must stay away.
pub const FAILED: i32 = 76;

/// Exit code: Windows closed it, for an update from the Store or because the user signs out.
pub const CLOSED: i32 = 77;

/// Window class that receives messages from other copies and from the tray.
#[cfg(windows)]
pub const TRAY_CLASS: &str = "DepthPaper.tray";

/// Message to that window: exit. WM_APP + 2.
#[cfg(windows)]
pub const QUIT: u32 = 0x8002;
