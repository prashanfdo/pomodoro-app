//! Timer logic, settings and the focus-time log. A port of the design's script:
//! same defaults, limits, cycle rules and stats.

use chrono::{Datelike, Duration as Days, Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Focus,
    Short,
    Long,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Focus => "Focus",
            Mode::Short => "Short break",
            Mode::Long => "Long break",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub focus: u32,
    pub short: u32,
    pub long: u32,
    pub every: u32,
    pub auto: bool,
    pub sound: bool,
    /// Launch at Windows sign-in, minimized.
    pub login: bool,
    /// Shrunk to the slim bar; kept across launches like the design.
    pub mini: bool,
    /// Background rain switched on. The timer only plays it when this is set.
    pub music: bool,
    /// Nudge when media plays while a session waits.
    pub nudge: bool,
    /// Set by the stats resets: the day (or the week's Monday) and the seconds
    /// to leave out of that total. The log itself is never cut.
    pub reset_day: Option<(String, f64)>,
    pub reset_week: Option<(String, f64)>,
    /// Where each window state was last left: top-left corner in
    /// virtual-screen pixels, so it covers every monitor.
    pub pos_full: Option<(i32, i32)>,
    pub pos_mini: Option<(i32, i32)>,
    /// The same, for each set of monitors the window has been used on (a
    /// laptop alone, or docked), keyed by `frame::layout`. Plugging into a
    /// dock puts each state back where it was last left on that setup.
    pub spots: BTreeMap<String, Spot>,
    /// Size of the full window in logical pixels, once resized.
    pub size_full: Option<(f32, f32)>,
}

impl Default for Config {
    fn default() -> Self {
        Self { focus: 25, short: 5, long: 15, every: 4, auto: false, sound: true, login: true, mini: false, music: false, nudge: true, reset_day: None, reset_week: None, pos_full: None, pos_mini: None, spots: BTreeMap::new(), size_full: None }
    }
}

/// Where each window state was last left on one set of monitors.
#[derive(Clone, Copy, Default, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Spot {
    pub full: Option<(i32, i32)>,
    pub mini: Option<(i32, i32)>,
}

#[derive(Clone, Copy)]
pub enum Field {
    Focus,
    Short,
    Long,
    Every,
}

impl Field {
    pub const ALL: [Field; 4] = [Field::Focus, Field::Short, Field::Long, Field::Every];

    pub fn label(self) -> &'static str {
        match self {
            Field::Focus => "Focus",
            Field::Short => "Short break",
            Field::Long => "Long break",
            Field::Every => "Long break every",
        }
    }

    fn range(self) -> (u32, u32) {
        match self {
            Field::Focus => (1, 90),
            Field::Short => (1, 30),
            Field::Long => (1, 60),
            Field::Every => (2, 8),
        }
    }

    pub fn unit(self) -> &'static str {
        if matches!(self, Field::Every) { "" } else { "m" }
    }

    fn mode(self) -> Option<Mode> {
        match self {
            Field::Focus => Some(Mode::Focus),
            Field::Short => Some(Mode::Short),
            Field::Long => Some(Mode::Long),
            Field::Every => None,
        }
    }
}

impl Config {
    pub fn get(&self, f: Field) -> u32 {
        match f {
            Field::Focus => self.focus,
            Field::Short => self.short,
            Field::Long => self.long,
            Field::Every => self.every,
        }
    }

    fn get_mut(&mut self, f: Field) -> &mut u32 {
        match f {
            Field::Focus => &mut self.focus,
            Field::Short => &mut self.short,
            Field::Long => &mut self.long,
            Field::Every => &mut self.every,
        }
    }

    fn minutes(&self, m: Mode) -> u32 {
        match m {
            Mode::Focus => self.focus,
            Mode::Short => self.short,
            Mode::Long => self.long,
        }
    }

    /// Settings written by hand could be out of range; clamp them on load.
    fn clamped(mut self) -> Self {
        for f in Field::ALL {
            let (lo, hi) = f.range();
            let v = self.get_mut(f);
            *v = (*v).clamp(lo, hi);
        }
        self
    }
}

/// True when running straight out of cargo's `target` folder, debug or
/// release. Those builds keep their own settings and stats, and leave the
/// login item alone, so working on the app never disturbs the installed copy.
pub fn is_dev() -> bool {
    std::env::current_exe()
        .map(|p| p.components().any(|c| c.as_os_str().eq_ignore_ascii_case("target")))
        .unwrap_or(true)
}

fn data_dir() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    let dir = PathBuf::from(base).join(if is_dev() { "pomodoro-dev" } else { "pomodoro" });
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

pub fn load<T: for<'de> Deserialize<'de> + Default>(name: &str) -> T {
    data_dir()
        .and_then(|d| std::fs::read_to_string(d.join(name)).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn store<T: Serialize>(name: &str, value: &T) {
    let Some(dir) = data_dir() else { return };
    let Ok(json) = serde_json::to_string_pretty(value) else { return };
    // Write then rename, so a crash mid-write never leaves a truncated file.
    let tmp = dir.join(format!("{name}.tmp"));
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join(name));
    }
}

pub fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

pub fn day_key(ms: f64) -> String {
    let dt = Local.timestamp_millis_opt(ms as i64).single().unwrap_or_else(Local::now);
    dt.format("%Y-%m-%d").to_string()
}

pub struct Timer {
    pub cfg: Config,
    pub mode: Mode,
    /// Seconds left while paused.
    left: f64,
    /// When the session ends, while running.
    end: Option<Instant>,
    /// The next session follows one that was begun, and waits to be started.
    follows: bool,
    /// Focus sessions completed since launch.
    pub done: u32,
    /// Seconds of focus per local day, "YYYY-MM-DD".
    log: BTreeMap<String, f64>,
    /// Wall clock (ms) up to which focus time has been credited.
    last_credit: f64,
    last_save: Instant,
}

/// What a tick asks the UI to do.
pub enum Tick {
    Running,
    Finished { chime: bool },
}

impl Timer {
    pub fn load() -> Self {
        let cfg = load::<Config>("config.json").clamped();
        let left = cfg.focus as f64 * 60.0;
        Self {
            cfg,
            mode: Mode::Focus,
            left,
            end: None,
            follows: false,
            done: 0,
            log: load("log.json"),
            last_credit: 0.0,
            last_save: Instant::now(),
        }
    }

    pub fn running(&self) -> bool {
        self.end.is_some()
    }

    pub fn total(&self) -> f64 {
        self.cfg.minutes(self.mode) as f64 * 60.0
    }

    pub fn remaining(&self) -> f64 {
        match self.end {
            Some(end) => end.saturating_duration_since(Instant::now()).as_secs_f64(),
            None => self.left,
        }
    }

    /// Share of the session that has elapsed, 0..1.
    pub fn fraction(&self) -> f64 {
        (1.0 - self.remaining() / self.total()).clamp(0.0, 1.0)
    }

    /// Dots lit in the current cycle. Like the design, all of them stay lit
    /// during the long break that a full cycle earns.
    pub fn dots_on(&self) -> u32 {
        let every = self.cfg.every;
        if self.done > 0 && self.done % every == 0 && self.mode == Mode::Long {
            every
        } else {
            self.done % every
        }
    }

    fn credit(&mut self) {
        let Some(end) = self.end else { return };
        if self.mode != Mode::Focus || self.last_credit == 0.0 {
            return;
        }
        let end_ms = now_ms() + end.saturating_duration_since(Instant::now()).as_secs_f64() * 1000.0;
        let now = now_ms().min(end_ms);
        if now > self.last_credit {
            // Split at midnight so a session that crosses it counts on both days.
            let mut from = self.last_credit;
            while from < now {
                let key = day_key(from);
                let next_day = NaiveDate::parse_from_str(&key, "%Y-%m-%d")
                    .ok()
                    .and_then(|d| d.succ_opt())
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
                    .and_then(|d| Local.from_local_datetime(&d).earliest())
                    .map(|d| d.timestamp_millis() as f64)
                    .unwrap_or(now);
                let to = now.min(next_day.max(from + 1.0));
                *self.log.entry(key).or_default() += (to - from) / 1000.0;
                from = to;
            }
        }
        self.last_credit = now;
        if self.last_save.elapsed() > Duration::from_secs(5) {
            self.save_log();
        }
    }

    pub fn save_log(&mut self) {
        store("log.json", &self.log);
        self.last_save = Instant::now();
    }

    fn save_cfg(&self) {
        store("config.json", &self.cfg);
    }

    pub fn start(&mut self) {
        if self.running() {
            return;
        }
        self.end = Some(Instant::now() + Duration::from_secs_f64(self.left.max(0.0)));
        self.last_credit = now_ms();
    }

    pub fn pause(&mut self) {
        self.credit();
        self.save_log();
        self.left = self.remaining().max(0.0);
        self.end = None;
    }

    pub fn toggle(&mut self) {
        if self.running() { self.pause() } else { self.start() }
    }

    pub fn reset(&mut self) {
        self.credit();
        self.save_log();
        self.end = None;
        self.follows = false;
        self.left = self.total();
    }

    /// Whether work was begun and now waits: paused partway, or the next
    /// session not started. False for a fresh timer.
    pub fn waiting(&self) -> bool {
        !self.running() && (self.follows || self.left < self.total())
    }

    fn set_mode(&mut self, m: Mode) {
        self.follows = self.running() || self.waiting();
        self.credit();
        self.save_log();
        self.end = None;
        self.mode = m;
        self.left = self.total();
    }

    pub fn skip(&mut self) {
        let next = match self.mode {
            Mode::Focus if (self.done + 1) % self.cfg.every == 0 => Mode::Long,
            Mode::Focus => Mode::Short,
            _ => Mode::Focus,
        };
        self.set_mode(next);
    }

    pub fn tick(&mut self) -> Tick {
        self.credit();
        if !self.running() || self.remaining() > 0.0 {
            return Tick::Running;
        }
        let chime = self.cfg.sound;
        if self.mode == Mode::Focus {
            self.done += 1;
            let next = if self.done % self.cfg.every == 0 { Mode::Long } else { Mode::Short };
            self.set_mode(next);
        } else {
            self.set_mode(Mode::Focus);
        }
        if self.cfg.auto {
            self.start();
        }
        Tick::Finished { chime }
    }

    pub fn step(&mut self, f: Field, delta: i32) {
        let (lo, hi) = f.range();
        let v = self.cfg.get_mut(f);
        *v = (*v as i32 + delta).clamp(lo as i32, hi as i32) as u32;
        self.save_cfg();
        if !self.running() && f.mode() == Some(self.mode) {
            self.left = self.total();
        }
    }

    pub fn toggle_auto(&mut self) {
        self.cfg.auto = !self.cfg.auto;
        self.save_cfg();
    }

    pub fn toggle_sound(&mut self) {
        self.cfg.sound = !self.cfg.sound;
        self.save_cfg();
    }

    /// Where a state was last left on these monitors, or, on a setup not
    /// seen before, where it was last left anywhere.
    pub fn saved_pos(&self, mini: bool, layout: &str) -> Option<(i32, i32)> {
        let spot = self.cfg.spots.get(layout).copied().unwrap_or_default();
        let (here, anywhere) = if mini { (spot.mini, self.cfg.pos_mini) } else { (spot.full, self.cfg.pos_full) };
        here.or(anywhere)
    }

    /// Records where a window state sits on these monitors. Writes only when
    /// it changed.
    pub fn remember_pos(&mut self, mini: bool, pos: (i32, i32), layout: &str) {
        let spot = self.cfg.spots.entry(layout.to_string()).or_default();
        let (here, anywhere) =
            if mini { (&mut spot.mini, &mut self.cfg.pos_mini) } else { (&mut spot.full, &mut self.cfg.pos_full) };
        if *here != Some(pos) || *anywhere != Some(pos) {
            *here = Some(pos);
            *anywhere = Some(pos);
            self.save_cfg();
        }
    }

    pub fn remember_size(&mut self, size: (f32, f32)) {
        if self.cfg.size_full != Some(size) {
            self.cfg.size_full = Some(size);
            self.save_cfg();
        }
    }

    pub fn set_mini(&mut self, on: bool) {
        self.cfg.mini = on;
        self.save_cfg();
    }

    pub fn toggle_music(&mut self) -> bool {
        self.cfg.music = !self.cfg.music;
        self.save_cfg();
        self.cfg.music
    }

    pub fn toggle_nudge(&mut self) {
        self.cfg.nudge = !self.cfg.nudge;
        self.save_cfg();
    }

    pub fn toggle_login(&mut self) {
        self.cfg.login = !self.cfg.login;
        self.save_cfg();
        crate::autostart::apply(self.cfg.login);
    }

    fn logged_today(&self) -> f64 {
        self.log.get(&day_key(now_ms())).copied().unwrap_or(0.0)
    }

    /// Monday through today.
    fn logged_week(&self) -> f64 {
        let today = Local::now().date_naive();
        let back = today.weekday().num_days_from_monday() as i64;
        (0..=back)
            .map(|i| (today - Days::days(i)).format("%Y-%m-%d").to_string())
            .map(|k| self.log.get(&k).copied().unwrap_or(0.0))
            .sum()
    }

    pub fn today(&self) -> f64 {
        since_reset(self.logged_today(), &self.cfg.reset_day, &day_key(now_ms()))
    }

    pub fn week(&self) -> f64 {
        since_reset(self.logged_week(), &self.cfg.reset_week, &week_key())
    }

    /// Starts today's total again from zero, and takes that time out of the
    /// week's total too.
    pub fn reset_today(&mut self) {
        self.credit();
        let week = week_without_today(self.week(), self.today());
        self.cfg.reset_week = Some((week_key(), self.logged_week() - week));
        self.cfg.reset_day = Some((day_key(now_ms()), self.logged_today()));
        self.save_cfg();
        self.save_log();
    }

    /// Starts this week's total again from zero. Today's total is untouched.
    pub fn reset_week(&mut self) {
        self.credit();
        self.cfg.reset_week = Some((week_key(), self.logged_week()));
        self.save_cfg();
        self.save_log();
    }

    pub fn on_quit(&mut self) {
        self.credit();
        self.save_log();
    }
}

/// The Monday of the current week.
fn week_key() -> String {
    let today = Local::now().date_naive();
    (today - Days::days(today.weekday().num_days_from_monday() as i64)).format("%Y-%m-%d").to_string()
}

/// The week's total once today's is taken out. After a week reset earlier today
/// the week holds less than today does, so it stops at zero.
fn week_without_today(week: f64, today: f64) -> f64 {
    (week - today).max(0.0)
}

/// A total less what a reset in the same period left out.
fn since_reset(logged: f64, reset: &Option<(String, f64)>, period: &str) -> f64 {
    match reset {
        Some((p, base)) if p == period => (logged - base).max(0.0),
        _ => logged,
    }
}

pub fn clock(secs: f64) -> String {
    let s = secs.max(0.0).ceil() as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

pub fn duration(secs: f64) -> String {
    let m = (secs / 60.0).floor() as u64;
    let h = m / 60;
    if h > 0 { format!("{h}h {:02}m", m % 60) } else { format!("{m}m") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_applies_only_to_its_own_period() {
        let reset = Some(("2026-12-21".to_string(), 600.0));
        assert_eq!(since_reset(600.0, &reset, "2026-12-21"), 0.0);
        assert_eq!(since_reset(900.0, &reset, "2026-12-21"), 300.0);
        assert_eq!(since_reset(900.0, &reset, "2026-12-22"), 900.0, "next period starts clean");
        assert_eq!(since_reset(900.0, &None, "2026-12-21"), 900.0);
    }

    #[test]
    fn resetting_today_takes_its_time_out_of_the_week() {
        assert_eq!(week_without_today(5000.0, 3000.0), 2000.0);
        assert_eq!(week_without_today(3000.0, 3000.0), 0.0);
        assert_eq!(week_without_today(400.0, 3000.0), 0.0, "week was reset earlier today");
    }

    #[test]
    fn each_set_of_monitors_keeps_its_own_spot() {
        let mut cfg = Config { pos_mini: Some((1088, 1031)), pos_full: Some((5, 5)), ..Config::default() };
        cfg.spots.insert("docked".into(), Spot { full: None, mini: Some((2000, -60)) });
        let t = Timer {
            cfg,
            mode: Mode::Focus,
            left: 25. * 60.,
            end: None,
            follows: false,
            done: 0,
            log: BTreeMap::new(),
            last_credit: 0.0,
            last_save: Instant::now(),
        };
        assert_eq!(t.saved_pos(true, "docked"), Some((2000, -60)));
        assert_eq!(t.saved_pos(false, "docked"), Some((5, 5)), "not left there yet: last spot anywhere");
        assert_eq!(t.saved_pos(true, "laptop"), Some((1088, 1031)), "new setup: last spot anywhere");
    }

    #[test]
    fn waits_only_after_work_was_begun() {
        let mut t = Timer {
            cfg: Config::default(),
            mode: Mode::Focus,
            left: 25. * 60.,
            end: None,
            follows: false,
            done: 0,
            log: BTreeMap::new(),
            last_credit: 0.0,
            last_save: Instant::now(),
        };
        assert!(!t.waiting(), "fresh");
        t.end = Some(Instant::now() + Duration::from_secs(60));
        assert!(!t.waiting(), "running");
        (t.end, t.left) = (None, 60.);
        assert!(t.waiting(), "paused partway");
        (t.follows, t.left) = (true, t.total());
        assert!(t.waiting(), "next session not started");
    }

    #[test]
    fn settings_from_older_versions_still_load() {
        let old: Config = serde_json::from_str(r#"{"focus":30,"mini":true,"size_full":[300.0,520.0]}"#).unwrap();
        assert_eq!((old.focus, old.mini, old.music), (30, true, false));
        assert!(old.reset_day.is_none());
    }
}
