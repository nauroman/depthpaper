//! How busy other programs keep the computer. When they need it, the wallpaper steps back.
//! Its own work does not count: otherwise it would stop itself while preparing a photo.
//! `Meter` measures it: meter.rs on Windows, mac/meter.rs on a Mac.

/// Work of other programs in percent of what the computer can do.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Load {
    pub processor: f32,
    /// Busiest part of the graphics card that calculates; playing or recording video does not count.
    pub graphics: f32,
}

/// What other programs keep busy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Busy {
    Processor,
    Graphics,
}

impl Load {
    pub fn most(&self) -> Busy {
        if self.graphics > self.processor { Busy::Graphics } else { Busy::Processor }
    }
}

/// Share of the processor in percent, from the times at two moments: all, idle, this program.
pub fn others(before: [u64; 3], now: [u64; 3]) -> f32 {
    let [all, idle, own] = [0, 1, 2].map(|i| now[i].saturating_sub(before[i]) as f32);
    if all > 0.0 { (100.0 * (all - idle - own) / all).clamp(0.0, 100.0) } else { 0.0 }
}

/// Decides when to step back. Short peaks do not count, and neither do short breaks.
#[derive(Default)]
pub struct Strain {
    pub on: bool,
    /// Since when the load asks for the opposite.
    since: Option<f64>,
}

// Close together: an open 3D editor may well keep the graphics card at 60 % all day.
const BUSY: f32 = 85.0;
const CALM: f32 = 70.0;
const PATIENCE: f64 = 5.0;

impl Strain {
    /// `now` in seconds. For tests DEPTHPAPER_BUSY sets another limit in percent.
    pub fn look(&mut self, load: Load, now: f64) -> bool {
        static LIMIT: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        let busy = *LIMIT.get_or_init(|| std::env::var("DEPTHPAPER_BUSY").ok().and_then(|v| v.parse().ok()).unwrap_or(BUSY));
        let most = load.processor.max(load.graphics);
        let change = if self.on { most < busy * CALM / BUSY } else { most >= busy };
        if !change {
            self.since = None;
        } else if now - *self.since.get_or_insert(now) >= PATIENCE {
            *self = Self { on: !self.on, since: None };
        }
        self.on
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_work_does_not_count() {
        // 10 of 100 idle, 60 of its own: others did 30.
        assert_eq!(others([500, 50, 7], [600, 60, 67]), 30.0);
        assert_eq!(others([500, 50, 7], [500, 50, 7]), 0.0);
        assert_eq!(Load { processor: 96.0, graphics: 8.0 }.most(), Busy::Processor);
        assert_eq!(Load { processor: 20.0, graphics: 97.0 }.most(), Busy::Graphics);
    }

    #[test]
    fn steps_back_only_for_lasting_work() {
        let mut s = Strain::default();
        let l = |processor, graphics| Load { processor, graphics };
        // A peak of three seconds, then a calm second.
        assert!((0..4).all(|t| !s.look(l(95.0, 0.0), t as f64)));
        assert!(!s.look(l(20.0, 0.0), 4.0));
        // Lasting work, of the graphics card only.
        assert!((5..10).all(|t| !s.look(l(20.0, 97.0), t as f64)));
        assert!(s.look(l(20.0, 97.0), 10.0));
        // Between the limits nothing changes, and a short break is none.
        assert!((11..30).all(|t| s.look(l(75.0, 75.0), t as f64)));
        assert!((30..34).all(|t| s.look(l(5.0, 5.0), t as f64)));
        assert!(s.look(l(90.0, 5.0), 34.0));
        assert!((35..40).all(|t| s.look(l(5.0, 5.0), t as f64)));
        assert!(!s.look(l(5.0, 5.0), 40.0));
    }
}
