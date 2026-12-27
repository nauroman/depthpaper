//! How far the preparation of a photo is. It takes from half a minute to some minutes, and until
//! then nothing moves on the desktop: so card.rs shows this there, and the icon tells it too.

use std::sync::Mutex;
use std::time::Instant;

use crate::load::Busy;
use crate::words::say;

/// The slow steps. The first two run side by side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// One picture through the depth network.
    Depth,
    /// One tile painted past the border of the screen.
    Border,
    /// One tile painted behind the near things.
    Hidden,
}

#[derive(Clone, Copy, Debug)]
struct Part {
    done: usize,
    all: usize,
    /// Seconds for one piece, until this computer has shown how long it takes.
    guess: f32,
    begun: Option<Instant>,
    /// When the last piece was finished.
    last: Option<Instant>,
}

impl Part {
    fn new(all: usize, guess: f32) -> Self {
        Self { done: 0, all, guess, begun: None, last: None }
    }

    /// Measured seconds for one piece.
    fn measured(&self) -> Option<f32> {
        Some((self.last? - self.begun?).as_secs_f32() / self.done as f32)
    }

    /// Estimated seconds until it is complete.
    fn left(&self, guess: f32, now: Instant) -> f32 {
        let one = self.measured().unwrap_or(guess);
        let since = self.last.or(self.begun).map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32());
        // The piece in work counts less and less, but never nothing.
        let begun = if self.done < self.all { one * (1.0 - (-since / one.max(0.01)).exp()) } else { 0.0 };
        (self.all - self.done) as f32 * one - begun
    }
}

#[derive(Clone, Copy, Debug)]
struct Work {
    parts: [Part; 3],
    began: Instant,
    /// It never goes back, even if there turns out to be more to do.
    shown: f32,
}

/// Seconds for one picture through the depth network on the graphics chip: a guess for the start.
const LOOK: f32 = if cfg!(target_os = "macos") { 5.0 } else { 0.5 };
/// On the processor.
const SLOW_LOOK: f32 = 25.0;
/// For painting one tile.
const TILE: f32 = 1.2;
/// For everything that is not counted, before the hidden background is painted.
const REST: f32 = 4.0;

static WORK: Mutex<Option<Work>> = Mutex::new(None);
/// What the process that does the work has told, see apart.rs.
static TOLD: Mutex<Option<Progress>> = Mutex::new(None);

impl Work {
    fn new(now: Instant) -> Self {
        // Until the steps tell better: as on a screen of usual size.
        Self { parts: [Part::new(21, LOOK), Part::new(4, TILE), Part::new(12, TILE)], began: now, shown: 0.0 }
    }

    fn progress(&mut self, now: Instant) -> Progress {
        let [depth, border, hidden] = &self.parts;
        // The border shows how fast this computer paints.
        let tile = border.measured().unwrap_or(hidden.guess);
        let first = if hidden.begun.is_some() { 0.0 } else { depth.left(depth.guess, now).max(border.left(border.guess, now)) + REST };
        let left = first + hidden.left(tile, now);
        let spent = now.saturating_duration_since(self.began).as_secs_f32();
        self.shown = (spent / (spent + left).max(0.1)).max(self.shown);
        // Right after the start it is only guessed.
        let known = depth.measured().is_some() && spent > 3.0;
        Progress { percent: (self.shown * 100.0).min(99.0) as u8, left: known.then_some(left) }
    }
}

/// Counts from now on until it is dropped.
pub struct Counting;

pub fn begin() -> Counting {
    *WORK.lock().unwrap() = Some(Work::new(Instant::now()));
    Counting
}

impl Drop for Counting {
    fn drop(&mut self) {
        *WORK.lock().unwrap() = None;
        *TOLD.lock().unwrap() = None;
    }
}

fn change(step: Step, f: impl FnOnce(&mut Part)) {
    if let Some(w) = WORK.lock().unwrap().as_mut() {
        f(&mut w.parts[step as usize]);
    }
}

/// A step with `all` pieces begins, perhaps anew. `guess`: seconds for one.
fn plan(step: Step, all: usize, guess: f32) {
    change(step, |p| *p = Part { begun: Some(Instant::now()), ..Part::new(all, guess) });
}

/// `n` pictures for the depth network, on the graphics chip or on the much slower processor.
pub fn plan_depth(n: usize, on_gpu: bool) {
    plan(Step::Depth, n, if on_gpu { LOOK } else { SLOW_LOOK });
}

pub fn plan_tiles(step: Step, n: usize) {
    plan(step, n, TILE);
}

/// `n` pieces of the step turn out to be unnecessary.
pub fn skip(step: Step, n: usize) {
    change(step, |p| p.all = p.all.saturating_sub(n).max(p.done));
}

/// One piece of the step is finished.
pub fn done(step: Step) {
    change(step, |p| {
        p.done = (p.done + 1).min(p.all.max(1));
        p.all = p.all.max(p.done);
        p.last = Some(Instant::now());
    });
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub percent: u8,
    /// Estimated seconds that are left, as soon as there is something to estimate from.
    pub left: Option<f32>,
}

/// From now on this counts, until the next `tell`.
pub fn tell(p: Progress) {
    *TOLD.lock().unwrap() = Some(p);
}

/// How far it is; `None` while no photo is being prepared.
pub fn now() -> Option<Progress> {
    let told = *TOLD.lock().unwrap();
    if told.is_some() {
        return told;
    }
    WORK.lock().unwrap().as_mut().map(|w| w.progress(Instant::now()))
}

/// What a card on the desktop says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub title: &'static str,
    pub line: String,
    /// For the bar; without it there is none.
    pub percent: Option<u8>,
}

impl Progress {
    pub fn note(&self) -> Note {
        let left = self.left.map_or(String::new(), |s| format!(" \u{b7} {}", time_left(s)));
        Note { title: title(), line: format!("{} %{left}", self.percent), percent: Some(self.percent) }
    }
}

fn title() -> &'static str {
    say("DepthPaper is giving your picture depth", "DepthPaper придаёт картинке глубину")
}

/// Before the first photo a Mac downloads the neural networks.
pub fn downloading(percent: u8) -> Note {
    Note {
        title: say("DepthPaper is downloading its neural networks", "DepthPaper загружает нейросети"),
        line: format!("{percent} % \u{b7} {}", say("needed only once", "нужно только один раз")),
        percent: Some(percent),
    }
}

/// For a monitor whose photo has to wait until another one is ready.
pub fn next_in_line() -> Note {
    Note { title: title(), line: say("This screen is next", "Этот экран следующий").into(), percent: Some(0) }
}

/// The picture stands still, because other programs need the computer. Says where to change that.
pub fn paused(by: Busy) -> Note {
    Note {
        title: match by {
            Busy::Processor => say("DepthPaper is paused: the processor is busy", "DepthPaper на паузе: занят процессор"),
            Busy::Graphics => say("DepthPaper is paused: the graphics card is busy", "DepthPaper на паузе: занята видеокарта"),
        },
        line: if cfg!(target_os = "macos") {
            say("To turn this off: DepthPaper icon in the menu bar", "Отключить паузу: значок DepthPaper в строке меню")
        } else {
            say("To turn this off: DepthPaper icon by the clock", "Отключить паузу: значок DepthPaper у часов")
        }
        .into(),
        percent: None,
    }
}

fn time_left(seconds: f32) -> String {
    match (seconds / 60.0).ceil() as u32 {
        0 | 1 => say("less than a minute left", "осталось меньше минуты").into(),
        n => format!("{} {n} {}", say("about", "осталось около"), say("min left", "мин")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Plays a preparation: seconds before the first piece and for one piece of each step.
    fn play(open: f32, look: f32, tile: f32) -> Vec<(f32, Progress)> {
        let start = Instant::now();
        let at = |s: f32| start + Duration::from_secs_f32(s);
        let mut w = Work::new(start);
        let mut seen = vec![];
        let mut events: Vec<(f32, Step, usize)> = vec![];
        events.extend((0..=21).map(|i| (open + i as f32 * look, Step::Depth, i)));
        events.extend((0..=6).map(|i| (open + i as f32 * tile, Step::Border, i)));
        let middle = open + (21.0 * look).max(6.0 * tile) + REST;
        events.extend((0..=15).map(|i| (middle + i as f32 * tile, Step::Hidden, i)));
        events.sort_by(|a, b| a.0.total_cmp(&b.0));
        let end = events.last().unwrap().0;
        let mut t = 0.0;
        while t <= end {
            while events.first().is_some_and(|e| e.0 <= t) {
                let (when, step, i) = events.remove(0);
                let p = &mut w.parts[step as usize];
                if i == 0 {
                    *p = Part { begun: Some(at(when)), ..Part::new([21, 6, 15][step as usize], p.guess) };
                } else {
                    (p.done, p.last) = (i, Some(at(when)));
                }
            }
            seen.push((t / end, w.progress(at(t))));
            t += 0.25;
        }
        seen
    }

    #[test]
    fn follows_fast_and_slow_computers() {
        // A Mac with M5 Pro, a PC with a fast graphics card, a slow Mac, a PC without a card.
        for (open, look, tile) in [(5.0, 4.8, 1.2), (5.0, 0.16, 2.0), (12.0, 20.0, 5.0), (8.0, 40.0, 6.0)] {
            let seen = play(open, look, tile);
            assert_eq!(seen[0].1.percent, 0);
            assert!(seen.windows(2).all(|w| w[0].1.percent <= w[1].1.percent), "it goes back");
            assert!(seen.last().unwrap().1.percent >= 97, "{:?}", seen.last());
            // From the middle on it is right within some percent.
            for (real, p) in seen.iter().filter(|s| s.0 > 0.5) {
                assert!((p.percent as f32 - 100.0 * real).abs() < 15.0, "{look} s, {tile} s: {real} {p:?}");
            }
        }
    }

    #[test]
    fn tells_the_time_in_minutes() {
        let is = |s: f32, en: &str, ru: &str| assert_eq!(time_left(s), say2(en, ru));
        is(20.0, "less than a minute left", "осталось меньше минуты");
        is(61.0, "about 2 min left", "осталось около 2 мин");
        is(290.0, "about 5 min left", "осталось около 5 мин");
    }

    /// `say` for texts made here.
    fn say2(english: &str, russian: &str) -> String {
        if say("en", "ru") == "ru" { russian.into() } else { english.into() }
    }
}
