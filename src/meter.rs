//! How busy other programs keep the PC, see load.rs.

use std::collections::HashMap;

use windows::Win32::Foundation::{CloseHandle, FILETIME};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Performance::*;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes};
use windows::core::w;

use crate::apart;
use crate::load::{Load, others};

pub struct Meter {
    /// Times of the processor at the last look: all, idle, this program.
    before: Option<[u64; 3]>,
    graphics: Option<Graphics>,
    /// Programs whose use of the graphics card is ours, and when to look for them again.
    ours: (Vec<u32>, u32),
}

impl Meter {
    /// Takes about a second, because Windows first collects all its counters.
    pub fn new() -> Self {
        Self { before: None, graphics: Graphics::open(), ours: (vec![], 0) }
    }

    /// The load since the last call; the first one only starts the measurement.
    pub fn look(&mut self) -> Load {
        let now = processor_times();
        let processor = match (self.before, now) {
            (Some(a), Some(b)) => others(a, b),
            _ => 0.0,
        };
        self.before = now;
        if self.ours.1 == 0 {
            self.ours = (ours(), 60);
        }
        self.ours.1 -= 1;
        let ours: Vec<u32> = self.ours.0.iter().copied().chain(apart::process()).collect();
        Load { processor, graphics: self.graphics.as_ref().map_or(0.0, |g| g.look(&ours)) }
    }
}

fn processor_times() -> Option<[u64; 3]> {
    let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()? };
    // Windows counts idle time as part of the kernel's.
    Some([number(kernel) + number(user), number(idle), own_time() + apart::time()])
}

fn number(t: FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}

/// Processor time of this process, in the units of Windows.
pub fn own_time() -> u64 {
    let [mut born, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
    let known = unsafe { GetProcessTimes(GetCurrentProcess(), &mut born, &mut ended, &mut kernel, &mut user) };
    if known.is_ok() { number(kernel) + number(user) } else { 0 }
}

/// This program and the part of Windows that puts all windows on the screen (dwm.exe). It works
/// more when the wallpaper moves: counting it, the wallpaper could stop itself on a weak card.
fn ours() -> Vec<u32> {
    let mut found = vec![std::process::id()];
    unsafe {
        let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return found };
        let mut p = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(list, &mut p).is_ok();
        while more {
            let name = p.szExeFile.split(|c| *c == 0).next().unwrap_or_default();
            if String::from_utf16_lossy(name).eq_ignore_ascii_case("dwm.exe") {
                found.push(p.th32ProcessID);
            }
            more = Process32NextW(list, &mut p).is_ok();
        }
        let _ = CloseHandle(list);
    }
    found
}

/// The counters that the Task Manager shows too.
struct Graphics {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

impl Graphics {
    fn open() -> Option<Self> {
        let (mut query, mut counter) = Default::default();
        unsafe {
            if PdhOpenQueryW(None, 0, &mut query) != 0 {
                return None;
            }
            if PdhAddEnglishCounterW(query, w!("\\GPU Engine(*)\\Utilization Percentage"), 0, &mut counter) != 0 {
                return None;
            }
            PdhCollectQueryData(query);
            Some(Self { query, counter })
        }
    }

    fn look(&self, ours: &[u32]) -> f32 {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return 0.0;
            }
            let (mut bytes, mut n) = (0, 0);
            if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut n, None) != PDH_MORE_DATA {
                return 0.0;
            }
            // The names stand behind the list in the same memory.
            let mut list = vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); bytes as usize / size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>() + 1];
            if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut n, Some(list.as_mut_ptr())) != 0 {
                return 0.0;
            }
            busiest(
                list[..n as usize]
                    .iter()
                    .filter(|i| i.FmtValue.Anonymous.doubleValue > 0.0)
                    .filter_map(|i| Some((i.szName.to_string().ok()?, i.FmtValue.Anonymous.doubleValue as f32))),
                ours,
            )
        }
    }
}

/// From names such as `pid_64880_luid_0x00000000_0x00015CB1_phys_0_eng_10_engtype_Graphics_1`.
/// Every program has its own entry for each engine it uses.
fn busiest(entries: impl Iterator<Item = (String, f32)>, ours: &[u32]) -> f32 {
    let ours: Vec<String> = ours.iter().map(|p| format!("pid_{p}_")).collect();
    let mut engines: HashMap<String, f32> = HashMap::new();
    for (name, percent) in entries {
        let name = name.to_ascii_lowercase();
        let (Some(at), Some((_, kind))) = (name.find("luid_"), name.split_once("_engtype_")) else { continue };
        if !ours.iter().any(|p| name.starts_with(p)) && ["3d", "graphics", "compute", "cuda"].iter().any(|k| kind.starts_with(k)) {
            *engines.entry(name[at..].to_string()).or_default() += percent;
        }
    }
    engines.into_values().fold(0.0, f32::max).min(100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_work_does_not_count() {
        let e = |pid: u32, engine: u32, kind: &str, percent: f32| (format!("pid_{pid}_luid_0x0_0x1_phys_0_eng_{engine}_engtype_{kind}"), percent);
        let list = [
            e(7, 0, "3D", 90.0),
            e(8, 0, "3D", 30.0),
            e(9, 0, "3D", 25.0),
            e(77, 1, "Compute_0", 40.0),
            e(70, 0, "3D", 50.0),
            e(8, 2, "VideoDecode", 99.0),
        ];
        assert_eq!(busiest(list.into_iter(), &[7, 70]), 55.0);
    }

    #[test]
    fn windows_reports_the_load() {
        let mut m = Meter::new();
        m.look();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let t = std::time::Instant::now();
        let l = m.look();
        println!("{l:?}, asking took {:.1} ms", t.elapsed().as_secs_f32() * 1000.0);
        assert!((0.0..=100.0).contains(&l.processor) && (0.0..=100.0).contains(&l.graphics));
        assert!(m.graphics.is_some());
        assert!(m.ours.0.len() > 1, "dwm.exe is always there");
    }
}
