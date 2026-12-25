//! Start at login, through the list the user sees in System Settings > General > Login Items.

use anyhow::{Result, anyhow, ensure};
use objc2_service_management::{SMAppService, SMAppServiceStatus};

use crate::place;

fn status() -> SMAppServiceStatus {
    unsafe { SMAppService::mainAppService().status() }
}

/// Whether macOS will start the wallpaper at the next login.
pub fn is_on() -> bool {
    place::bundle().is_some() && status() == SMAppServiceStatus::Enabled
}

/// Returns whether it is now as wanted; `false`: only the user can change it, in System Settings.
pub fn set(on: bool) -> Result<bool> {
    ensure!(place::bundle().is_some(), "only the installed DepthPaper.app can open at login");
    let there = matches!(status(), SMAppServiceStatus::Enabled | SMAppServiceStatus::RequiresApproval);
    let service = unsafe { SMAppService::mainAppService() };
    let done = match on {
        true if status() != SMAppServiceStatus::Enabled => unsafe { service.registerAndReturnError() },
        false if there => unsafe { service.unregisterAndReturnError() },
        _ => Ok(()),
    };
    if status() == SMAppServiceStatus::RequiresApproval {
        return Ok(!on);
    }
    done.map_err(|e| anyhow!("{}", e.localizedDescription()))?;
    Ok(is_on() == on)
}

pub fn open_settings() {
    unsafe { SMAppService::openSystemSettingsLoginItems() }
}
