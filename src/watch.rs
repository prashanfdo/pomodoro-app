//! Nudges you when you keep watching browser video with no session going, and
//! counts how long you watched today.
//!
//! What plays comes from Windows' media controls (SMTC), the same source as the
//! volume flyout. Only the app's id and its play state are read, never titles.
//! Asking Windows can be slow, so a background thread does it and the UI only
//! reads a flag.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

use crate::state;

/// Continuous watching that earns a ding.
const EVERY: Duration = Duration::from_secs(15 * 60);
/// A pause in playback this long starts the count over.
const BREAK: Duration = Duration::from_secs(5 * 60);
/// Looks this far apart mean the laptop slept in between.
const SLEPT: Duration = Duration::from_secs(30);
/// How often the background thread asks Windows what is playing.
const POLL: Duration = Duration::from_secs(2);
/// How long the day's total replaces the bar's text after a ding.
pub const SHOWN: Duration = Duration::from_secs(10);
/// The most often the day's total is written to disk.
const SAVE_EVERY: Duration = Duration::from_secs(30);
const FILE: &str = "watch.json";

/// Whether a browser is playing media right now, as of the last poll.
static PLAYING: AtomicBool = AtomicBool::new(false);

/// Whether a media session's app id is a web browser. Ids differ by browser:
/// "Chrome", "MSEdge", "Brave", "firefox.exe" and so on. Firefox may only give
/// a 16 digit hex hash, which counts too.
fn is_browser(id: &str) -> bool {
    let id = id.to_lowercase();
    let named = ["chrome", "edge", "firefox", "brave", "opera", "vivaldi", "thebrowser"];
    named.iter().any(|n| id.contains(n))
        || id.strip_suffix(".exe").unwrap_or(&id) == "arc"
        || (id.len() == 16 && id.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Starts the thread that keeps `PLAYING` up to date.
fn spawn_poller() {
    let spawned = std::thread::Builder::new().name("smtc".into()).spawn(|| {
        // The media API wants a multithreaded apartment to block on its calls.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED).ok();
        }
        loop {
            let manager = Manager::RequestAsync().and_then(|op| op.join());
            match manager {
                Ok(manager) => loop {
                    PLAYING.store(browser_playing(&manager), Ordering::Relaxed);
                    std::thread::sleep(POLL);
                },
                Err(e) => {
                    eprintln!("watch: media controls: {e}");
                    std::thread::sleep(Duration::from_secs(10));
                }
            }
        }
    });
    if let Err(e) = spawned {
        eprintln!("watch: thread: {e}");
    }
}

fn browser_playing(manager: &Manager) -> bool {
    let Ok(sessions) = manager.GetSessions() else { return false };
    let mut playing = false;
    for s in sessions {
        let Ok(id) = s.SourceAppUserModelId().map(|h| h.to_string()) else { continue };
        let on = s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).is_ok_and(|p| p == Status::Playing);
        if cfg!(debug_assertions) {
            eprintln!("watch: session {id:?} playing={on} browser={}", is_browser(&id));
        }
        playing |= on && is_browser(&id);
    }
    playing
}

/// When to ding. Counts time spent playing; a break of `BREAK` or more, locking
/// or sleeping starts over.
struct Clock {
    every: Duration,
    watched: Duration,
    last_look: Option<Instant>,
    last_play: Option<Instant>,
}

impl Clock {
    fn new(every: Duration) -> Self {
        Self { every, watched: Duration::ZERO, last_look: None, last_play: None }
    }

    fn clear(&mut self) {
        *self = Self::new(self.every);
    }

    /// One look. `ding`: a ding is allowed now. Returns the time since the last
    /// look when it was spent playing, and whether to ding.
    fn look(&mut self, now: Instant, playing: bool, ding: bool) -> (Duration, bool) {
        let slept = self.last_look.is_some_and(|t| now.duration_since(t) > SLEPT);
        let dt = match self.last_look {
            Some(t) if !slept => now.duration_since(t),
            _ => Duration::ZERO,
        };
        if slept {
            self.clear();
        }
        self.last_look = Some(now);
        if self.last_play.is_some_and(|t| now.duration_since(t) >= BREAK) {
            self.watched = Duration::ZERO;
            self.last_play = None;
        }
        if !playing {
            return (Duration::ZERO, false);
        }
        self.last_play = Some(now);
        if !ding {
            self.watched = Duration::ZERO;
            return (dt, false);
        }
        self.watched += dt;
        if self.watched < self.every {
            return (dt, false);
        }
        self.watched = Duration::ZERO;
        (dt, true)
    }
}

/// Seconds watched on one local day.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
struct Day {
    key: String,
    secs: f64,
}

impl Day {
    /// Adds to the day `key`. A new day starts from zero.
    fn add(&mut self, key: &str, secs: f64) {
        if self.key != key {
            *self = Day { key: key.to_string(), secs: 0.0 };
        }
        self.secs += secs;
    }

    fn on(&self, key: &str) -> f64 {
        if self.key == key { self.secs } else { 0.0 }
    }
}

/// The text a ding shows, on two lines so it fits the slim bar: "Watched YouTube"
/// over "25m today" or "1h 05m today".
fn watched_text(secs: f64) -> String {
    format!("Watched YouTube\n{} today", state::duration(secs))
}

pub struct Watch {
    clock: Clock,
    day: Day,
    dirty: bool,
    last_save: Instant,
    /// The ding's text and when it appeared.
    banner: Option<(Instant, String)>,
}

impl Watch {
    pub fn new() -> Self {
        // A dev build can shorten the 15 minutes to try it out.
        let every = std::env::var("POMODORO_WATCH_SECS")
            .ok()
            .filter(|_| state::is_dev())
            .and_then(|s| s.parse().ok())
            .map_or(EVERY, Duration::from_secs);
        spawn_poller();
        Self { clock: Clock::new(every), day: state::load(FILE), dirty: false, last_save: Instant::now(), banner: None }
    }

    /// Call on every tick. True means ding now. Time is counted whenever the
    /// timer isn't running. Dinging needs `nudge` on and a fresh timer.
    pub fn due(&mut self, running: bool, waiting: bool, nudge: bool) -> bool {
        if running {
            self.banner = None;
        }
        if crate::nudge::is_locked() {
            self.clock.clear();
            return false;
        }
        let playing = PLAYING.load(Ordering::Relaxed);
        let (dt, due) = self.clock.look(Instant::now(), playing, nudge && !running && !waiting);
        let key = state::day_key(state::now_ms());
        if !running && !dt.is_zero() {
            self.day.add(&key, dt.as_secs_f64());
            self.dirty = true;
        }
        if self.dirty && self.last_save.elapsed() >= SAVE_EVERY {
            self.save();
        }
        if due {
            self.banner = Some((Instant::now(), watched_text(self.day.on(&key))));
        }
        due
    }

    /// The ding's text, for a few seconds after it.
    pub fn banner(&self) -> Option<&str> {
        self.banner.as_ref().filter(|(t, _)| t.elapsed() < SHOWN).map(|(_, s)| s.as_str())
    }

    pub fn save(&mut self) {
        if self.dirty {
            state::store(FILE, &self.day);
            self.dirty = false;
        }
        self.last_save = Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60;

    /// Looks every 2 s from `from` to `to` seconds and lists when it dinged.
    fn run(c: &mut Clock, t0: Instant, from: u64, to: u64, playing: bool) -> (Vec<u64>, f64) {
        let mut credited = 0.0;
        let hits = (from..to)
            .step_by(2)
            .filter(|&s| {
                let (dt, due) = c.look(t0 + Duration::from_secs(s), playing, true);
                credited += dt.as_secs_f64();
                due
            })
            .collect();
        (hits, credited)
    }

    #[test]
    fn dings_every_fifteen_minutes_of_watching() {
        let mut c = Clock::new(EVERY);
        let (hits, _) = run(&mut c, Instant::now(), 0, 50 * MIN, true);
        assert_eq!(hits, [15, 30, 45].map(|m| m * MIN));
    }

    #[test]
    fn a_short_pause_keeps_the_count_and_a_long_one_ends_it() {
        let (mut c, t0) = (Clock::new(EVERY), Instant::now());
        run(&mut c, t0, 0, 10 * MIN, true);
        run(&mut c, t0, 10 * MIN, 12 * MIN, false);
        // Watched 10 minutes, paused 2, then 5 more minutes to make 15.
        assert_eq!(run(&mut c, t0, 12 * MIN, 20 * MIN, true).0, [17 * MIN]);

        let mut c = Clock::new(EVERY);
        run(&mut c, t0, 0, 10 * MIN, true);
        run(&mut c, t0, 10 * MIN, 15 * MIN + 2, false);
        assert_eq!(run(&mut c, t0, 15 * MIN + 2, 35 * MIN, true).0, [30 * MIN], "5 minutes off starts over");
    }

    #[test]
    fn nothing_without_playback_or_permission() {
        let (mut c, t0) = (Clock::new(EVERY), Instant::now());
        assert!(run(&mut c, t0, 0, 60 * MIN, false).0.is_empty());
        let mut c = Clock::new(EVERY);
        let any = (0..1800).step_by(2).any(|s| c.look(t0 + Duration::from_secs(s), true, false).1);
        assert!(!any, "a running or waiting timer never dings");
    }

    #[test]
    fn sleeping_starts_over() {
        let (mut c, t0) = (Clock::new(EVERY), Instant::now());
        run(&mut c, t0, 0, 14 * MIN, true);
        let (hits, credited) = run(&mut c, t0, 100 * MIN, 116 * MIN, true);
        assert_eq!(hits, [115 * MIN]);
        assert!(credited < 16.0 * 60.0, "the time asleep isn't counted");
    }

    #[test]
    fn counts_playing_time_only() {
        let (mut c, t0) = (Clock::new(EVERY), Instant::now());
        let (_, played) = run(&mut c, t0, 0, 60, true);
        let (_, paused) = run(&mut c, t0, 60, 120, false);
        assert_eq!((played, paused), (58.0, 0.0));
    }

    #[test]
    fn the_day_resets_at_midnight() {
        let mut d = Day::default();
        d.add("2026-12-24", 600.0);
        d.add("2026-12-24", 60.0);
        assert_eq!(d.on("2026-12-24"), 660.0);
        assert_eq!(d.on("2026-12-25"), 0.0);
        d.add("2026-12-25", 30.0);
        assert_eq!(d, Day { key: "2026-12-25".into(), secs: 30.0 });
    }

    #[test]
    fn day_survives_a_round_trip_through_json() {
        let d = Day { key: "2026-12-25".into(), secs: 12.5 };
        let back: Day = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert_eq!(back, d);
    }

    #[test]
    fn says_how_long_you_watched() {
        assert_eq!(watched_text(25.0 * 60.0 + 59.0), "Watched YouTube\n25m today");
        assert_eq!(watched_text(65.0 * 60.0), "Watched YouTube\n1h 05m today");
        assert_eq!(watched_text(0.0), "Watched YouTube\n0m today");
    }

    #[test]
    fn spots_browsers_by_their_media_ids() {
        for id in ["Chrome", "MSEdge", "Microsoft.MicrosoftEdge.Stable_8wekyb3d8bbwe!App", "firefox.exe", "308046B0AF4A39CB",
            "Brave", "BraveSoftware.Brave-Browser", "Opera", "Vivaldi", "TheBrowserCompany.Arc", "arc.exe"]
        {
            assert!(is_browser(id), "{id}");
        }
        for id in ["Spotify.exe", "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic", "VLC", "search.exe", "stremio"] {
            assert!(!is_browser(id), "{id}");
        }
    }
}
