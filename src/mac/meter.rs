//! How busy other programs keep the Mac, see load.rs.

use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, ns_string};

use crate::apart;
use crate::load::{Load, others};

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    /// Releases `matching`.
    fn IOServiceGetMatchingServices(port: u32, matching: *mut c_void, found: *mut u32) -> i32;
    fn IOIteratorNext(list: u32) -> u32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IORegistryEntryGetChildIterator(entry: u32, plane: *const c_char, children: *mut u32) -> i32;
    fn IORegistryEntryGetRegistryEntryID(entry: u32, id: *mut u64) -> i32;
    fn IORegistryEntryCreateCFProperty(entry: u32, key: *const NSString, allocator: *const c_void, options: u32) -> *mut AnyObject;
}

pub struct Meter {
    /// Times of the processor at the last look: all, idle, this program.
    before: Option<[u64; 3]>,
    /// Time the graphics chip has spent on each other program, in nanoseconds, and when that was.
    graphics: (HashMap<u64, u64>, Instant),
    host: u32,
}

impl Meter {
    pub fn new() -> Self {
        // The replacement libc names is a crate of its own.
        #[allow(deprecated)]
        let host = unsafe { libc::mach_host_self() };
        Self { before: None, graphics: (graphics_times(), Instant::now()), host }
    }

    /// The load since the last call; the first one only starts the measurement.
    pub fn look(&mut self) -> Load {
        let now = processor_times(self.host);
        let processor = match (self.before, now) {
            (Some(a), Some(b)) => others(a, b),
            _ => 0.0,
        };
        self.before = now;
        let (times, at) = (graphics_times(), Instant::now());
        let passed = (at - self.graphics.1).as_nanos().max(1) as f32;
        let graphics = (100.0 * spent(&self.graphics.0, &times) as f32 / passed).min(100.0);
        self.graphics = (times, at);
        Load { processor, graphics }
    }
}

fn processor_times(host: u32) -> Option<[u64; 3]> {
    unsafe {
        let (mut all, mut n) = (std::mem::zeroed::<libc::host_cpu_load_info>(), libc::HOST_CPU_LOAD_INFO_COUNT);
        if libc::host_statistics(host, libc::HOST_CPU_LOAD_INFO, (&mut all as *mut libc::host_cpu_load_info).cast(), &mut n) != 0 {
            return None;
        }
        let sum = all.cpu_ticks.iter().map(|t| *t as u64).sum();
        Some([sum, all.cpu_ticks[libc::CPU_STATE_IDLE as usize] as u64, own_time() + apart::time()])
    }
}

/// Processor time of this process in hundredths of a second, as macOS counts it for all.
pub fn own_time() -> u64 {
    let ticks = |t: libc::timeval| t.tv_sec as u64 * 100 + t.tv_usec as u64 / 10_000;
    unsafe {
        let mut own = std::mem::zeroed::<libc::rusage>();
        if libc::getrusage(libc::RUSAGE_SELF, &mut own) != 0 {
            return 0;
        }
        ticks(own.ru_utime) + ticks(own.ru_stime)
    }
}

/// What the programs have used since `before`. One that has just come starts at its first look.
fn spent(before: &HashMap<u64, u64>, now: &HashMap<u64, u64>) -> u64 {
    now.iter().filter_map(|(id, t)| Some(t.saturating_sub(*before.get(id)?))).sum()
}

/// Whether the part of a program's connection to the graphics chip is ours, by a text such as
/// "pid 395, WindowServer". The WindowServer puts all windows on the screen: it works more when
/// the wallpaper moves, so counting it the wallpaper could stop itself.
fn ours(creator: &str, own: &[u32]) -> bool {
    let (pid, name) = creator.split_once(", ").unwrap_or((creator, ""));
    name == "WindowServer" || own.iter().any(|own| pid == format!("pid {own}"))
}

/// Every program has one or more connections to the graphics chip. The driver notes at each how
/// long the chip has worked for it. Empty if the driver does not, as in a virtual machine.
fn graphics_times() -> HashMap<u64, u64> {
    let mut times = HashMap::new();
    let own: Vec<u32> = [Some(std::process::id()), apart::process()].into_iter().flatten().collect();
    objc2::rc::autoreleasepool(|_| {
        for chip in services(c"IOAccelerator") {
            for client in children(&chip) {
                let creator = client.property(ns_string!("IOUserClientCreator")).and_then(|v| v.downcast::<NSString>().ok());
                if creator.is_none_or(|c| ours(&c.to_string(), &own)) {
                    continue;
                }
                let Some(usage) = client.property(ns_string!("AppUsage")).and_then(|v| v.downcast::<NSArray>().ok()) else { continue };
                let time = |u: Retained<AnyObject>| {
                    let u = u.downcast::<NSDictionary>().ok()?;
                    let key: &AnyObject = ns_string!("accumulatedGPUTime");
                    Some(u.objectForKey(key)?.downcast::<NSNumber>().ok()?.unsignedLongLongValue())
                };
                times.insert(client.id(), usage.iter().filter_map(time).sum());
            }
        }
    });
    times
}

/// Something in the registry of the devices.
struct Entry(u32);

impl Drop for Entry {
    fn drop(&mut self) {
        unsafe { IOObjectRelease(self.0) };
    }
}

impl Entry {
    fn id(&self) -> u64 {
        let mut id = 0;
        unsafe { IORegistryEntryGetRegistryEntryID(self.0, &mut id) };
        id
    }

    fn property(&self, key: &NSString) -> Option<Retained<AnyObject>> {
        // SAFETY: NSString is a CFString, and the caller owns the result.
        unsafe { Retained::from_raw(IORegistryEntryCreateCFProperty(self.0, key, std::ptr::null(), 0)) }
    }
}

fn all(list: u32) -> Vec<Entry> {
    let list = Entry(list);
    std::iter::from_fn(|| Some(unsafe { IOIteratorNext(list.0) }).filter(|e| *e != 0).map(Entry)).collect()
}

fn services(class: &std::ffi::CStr) -> Vec<Entry> {
    let mut list = 0;
    let r = unsafe { IOServiceGetMatchingServices(0, IOServiceMatching(class.as_ptr()), &mut list) };
    if r == 0 { all(list) } else { vec![] }
}

fn children(e: &Entry) -> Vec<Entry> {
    let mut list = 0;
    let r = unsafe { IORegistryEntryGetChildIterator(e.0, c"IOService".as_ptr(), &mut list) };
    if r == 0 { all(list) } else { vec![] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_other_programs_count() {
        assert!(ours("pid 395, WindowServer", &[7]) && ours("pid 7, DepthPaper", &[7]) && ours("pid 8, DepthPaper", &[7, 8]));
        assert!(!ours("pid 77, Blender", &[7]) && !ours("pid 8, DepthPaper", &[7]));
        let before = HashMap::from([(1, 100), (2, 50), (3, 10)]);
        // 3 has gone, 4 is new.
        let now = HashMap::from([(1, 160), (2, 50), (4, 900)]);
        assert_eq!(spent(&before, &now), 60);
    }

    #[test]
    fn macos_reports_the_load() {
        let mut m = Meter::new();
        m.look();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let t = Instant::now();
        let l = m.look();
        println!("{l:?}, asking took {:.1} ms, {} programs use the graphics chip", t.elapsed().as_secs_f32() * 1000.0, m.graphics.0.len());
        assert!((0.0..=100.0).contains(&l.processor) && (0.0..=100.0).contains(&l.graphics));
        assert!(m.before.is_some_and(|b| b[0] > 0));
    }
}
