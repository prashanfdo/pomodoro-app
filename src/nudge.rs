//! Nudges you back to work: while a session is waiting, a video is playing and
//! the keyboard is quiet, it's time for a ding. The gaps between nudges grow.
//!
//! Nothing here records what is typed or watched. The keyboard hook only notes
//! the time of a key press, and window titles are only searched for "YouTube".

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, TRUE};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
use windows::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_INPUTSINK, RegisterRawInputDevices};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::{BOOL, Interface};

const FIRST_GAP: Duration = Duration::from_secs(5 * 60);
const LONGEST_GAP: Duration = Duration::from_secs(60 * 60);
/// How often to look for media while a session is waiting.
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// A quiet scene shorter than this still counts as playing.
const QUIET_SCENE: Duration = Duration::from_secs(20);
/// Looks this far apart mean the laptop slept in between.
const SLEPT: Duration = Duration::from_secs(30);
/// Peak level (0 to 1) below which an app counts as silent.
const AUDIBLE: f32 = 0.0005;

/// Player apps, by the start of their exe name. SMPlayer plays through mpv or
/// MPlayer, which it starts itself, so tracing the parent finds it.
const PLAYERS: [&str; 2] = ["stremio", "smplayer"];
const BROWSERS: [&str; 7] = ["chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe", "arc.exe"];

static LOCKED: AtomicBool = AtomicBool::new(false);
/// When a key was last pressed, in ms since `epoch`.
static LAST_KEY: AtomicU64 = AtomicU64::new(0);

fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// Asks Windows to tell the window about key presses anywhere, and about
/// locking and unlocking. `frame` receives both.
pub fn listen(hwnd: isize) {
    epoch();
    let hwnd = HWND(hwnd as *mut _);
    // Usage page 1, usage 6: keyboards.
    let keyboard = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 6, dwFlags: RIDEV_INPUTSINK, hwndTarget: hwnd };
    unsafe {
        if let Err(e) = RegisterRawInputDevices(&[keyboard], std::mem::size_of::<RAWINPUTDEVICE>() as u32) {
            eprintln!("nudge: keyboard: {e}");
        }
        if let Err(e) = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) {
            eprintln!("nudge: lock: {e}");
        }
    }
}

/// A key went down or up somewhere. Which one is never read.
pub fn key_pressed() {
    LAST_KEY.store(epoch().elapsed().as_millis() as u64, Ordering::Relaxed);
}

/// Whether the screen is locked.
pub fn is_locked() -> bool {
    LOCKED.load(Ordering::Relaxed)
}

pub fn set_locked(locked: bool) {
    LOCKED.store(locked, Ordering::Relaxed);
}

/// When to nudge. Gaps double from `first` up to an hour. Typing, stopping the
/// media, starting the timer, locking or sleeping starts over.
struct Rules {
    first: Duration,
    /// Start of the current wait and its length.
    wait: Option<(Instant, Duration)>,
    heard: Option<Instant>,
    last_look: Option<Instant>,
}

impl Rules {
    fn new(first: Duration) -> Self {
        Self { first, wait: None, heard: None, last_look: None }
    }

    fn clear(&mut self) {
        *self = Self::new(self.first);
    }

    /// One look at the world while a session waits. True means nudge now.
    fn look(&mut self, now: Instant, playing: bool, last_key: Instant) -> bool {
        let slept = self.last_look.is_some_and(|t| now.duration_since(t) > SLEPT);
        if slept {
            self.clear();
        }
        self.last_look = Some(now);
        if playing {
            self.heard = Some(now);
        }
        if !self.heard.is_some_and(|t| now.duration_since(t) <= QUIET_SCENE) {
            self.wait = None;
            return false;
        }
        let (since, gap) = *self.wait.get_or_insert((now, self.first));
        if last_key > since {
            self.wait = Some((last_key, self.first));
            return false;
        }
        if now.duration_since(since) < gap {
            return false;
        }
        self.wait = Some((now, (gap * 2).min(LONGEST_GAP)));
        true
    }
}

pub struct Nudge {
    rules: Rules,
    looked: Option<Instant>,
}

impl Nudge {
    pub fn new() -> Self {
        // A dev build can shorten the first gap to try it out.
        let first = std::env::var("POMODORO_NUDGE_SECS")
            .ok()
            .filter(|_| crate::state::is_dev())
            .and_then(|s| s.parse().ok())
            .map_or(FIRST_GAP, Duration::from_secs);
        Self { rules: Rules::new(first), looked: None }
    }

    /// Call on every tick. `waiting`: a session was begun and isn't running.
    pub fn due(&mut self, waiting: bool) -> bool {
        if !waiting || LOCKED.load(Ordering::Relaxed) {
            self.rules.clear();
            self.looked = None;
            return false;
        }
        let now = Instant::now();
        if self.looked.is_some_and(|t| now.duration_since(t) < LOOK_EVERY) {
            return false;
        }
        self.looked = Some(now);
        let playing = media_playing();
        let due = self.rules.look(now, playing, epoch() + Duration::from_millis(LAST_KEY.load(Ordering::Relaxed)));
        if cfg!(debug_assertions) {
            eprintln!("nudge: playing={playing} due={due} took={}ms", now.elapsed().as_millis());
        }
        due
    }
}

type Processes = HashMap<u32, (u32, String)>;

/// Every process: its parent and lowercase exe name.
fn processes() -> Processes {
    let mut all = HashMap::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return all };
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
            all.insert(entry.th32ProcessID, (entry.th32ParentProcessID, name));
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    all
}

#[derive(Debug, PartialEq)]
enum Source {
    Player,
    /// A browser, by exe name. Counts when it shows a YouTube window.
    Browser(&'static str),
}

/// Which watched app a process belongs to, going up through its parents.
fn source(mut pid: u32, all: &Processes) -> Option<Source> {
    // Bounded, because a reused process id could make a loop.
    for _ in 0..8 {
        let (parent, name) = all.get(&pid)?;
        if PLAYERS.iter().any(|p| name.starts_with(p)) {
            return Some(Source::Player);
        }
        if let Some(b) = BROWSERS.iter().find(|b| *b == name) {
            return Some(Source::Browser(b));
        }
        pid = *parent;
    }
    None
}

fn media_playing() -> bool {
    let loud = audible_processes().unwrap_or_default();
    if loud.is_empty() {
        return false;
    }
    let all = processes();
    loud.into_iter().filter_map(|pid| source(pid, &all)).any(|s| match s {
        Source::Player => true,
        Source::Browser(name) => shows_youtube(name, &all),
    })
}

/// Processes making sound right now, on any output device.
fn audible_processes() -> windows::core::Result<Vec<u32>> {
    let mut loud = Vec::new();
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let outputs = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for d in 0..outputs.GetCount()? {
            let Ok(manager) = outputs.Item(d)?.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let sessions = manager.GetSessionEnumerator()?;
            for s in 0..sessions.GetCount()? {
                let session = sessions.GetSession(s)?;
                if session.GetState()? != AudioSessionStateActive {
                    continue;
                }
                if session.cast::<IAudioMeterInformation>()?.GetPeakValue()? > AUDIBLE {
                    loud.push(session.cast::<IAudioSessionControl2>()?.GetProcessId()?);
                }
            }
        }
    }
    Ok(loud)
}

/// Whether a window of this browser has YouTube in its title, which names the
/// selected tab.
fn shows_youtube(browser: &str, all: &Processes) -> bool {
    struct Search<'a> {
        browser: &'a str,
        all: &'a Processes,
        found: bool,
    }
    unsafe extern "system" fn each(hwnd: HWND, search: LPARAM) -> BOOL {
        unsafe {
            let search = &mut *(search.0 as *mut Search);
            let mut title = [0u16; 512];
            if IsWindowVisible(hwnd).as_bool() {
                let len = GetWindowTextW(hwnd, &mut title) as usize;
                if String::from_utf16_lossy(&title[..len]).contains("YouTube") {
                    let mut pid = 0;
                    GetWindowThreadProcessId(hwnd, Some(&mut pid));
                    search.found |= search.all.get(&pid).is_some_and(|(_, name)| name == search.browser);
                }
            }
        }
        TRUE
    }
    let mut search = Search { browser, all, found: false };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&raw mut search as isize));
    }
    search.found
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60;

    /// Looks every 2 s from `from` to `to` seconds and lists when it nudged.
    fn run(r: &mut Rules, t0: Instant, from: u64, to: u64, playing: bool, key: u64) -> Vec<u64> {
        let at = |s| t0 + Duration::from_secs(s);
        (from..to).step_by(2).filter(|&s| r.look(at(s), playing, at(key))).collect()
    }

    #[test]
    fn gaps_grow_to_an_hour() {
        let mut r = Rules::new(FIRST_GAP);
        let hits = run(&mut r, Instant::now(), 0, 200 * MIN, true, 0);
        // 5, then 10, 20, 40, 60 and 60 minutes later.
        assert_eq!(hits, [5, 15, 35, 75, 135, 195].map(|m| m * MIN));
    }

    #[test]
    fn typing_starts_over() {
        let (mut r, t0) = (Rules::new(FIRST_GAP), Instant::now());
        assert_eq!(run(&mut r, t0, 0, 6 * MIN, true, 0), [5 * MIN]);
        assert_eq!(run(&mut r, t0, 6 * MIN, 14 * MIN, true, 6 * MIN), [11 * MIN]);
    }

    #[test]
    fn silence_and_stopped_media() {
        let (mut r, t0) = (Rules::new(FIRST_GAP), Instant::now());
        assert!(run(&mut r, t0, 0, 60 * MIN, false, 0).is_empty());
        let mut r = Rules::new(FIRST_GAP);
        run(&mut r, t0, 0, 4 * MIN, true, 0);
        run(&mut r, t0, 4 * MIN, 4 * MIN + 14, false, 0);
        assert_eq!(run(&mut r, t0, 4 * MIN + 14, 6 * MIN, true, 0), [5 * MIN], "a quiet scene doesn't restart it");
        run(&mut r, t0, 6 * MIN, 7 * MIN, false, 0);
        assert_eq!(run(&mut r, t0, 7 * MIN, 13 * MIN, true, 0), [12 * MIN], "stopping does");
    }

    #[test]
    fn sleep_starts_over() {
        let (mut r, t0) = (Rules::new(FIRST_GAP), Instant::now());
        run(&mut r, t0, 0, 4 * MIN, true, 0);
        assert_eq!(run(&mut r, t0, 100 * MIN, 106 * MIN, true, 0), [105 * MIN]);
    }

    #[test]
    fn finds_the_app_behind_a_sound() {
        let all: Processes = [
            (1, 0, "explorer.exe"), (2, 1, "stremio-shell-ng.exe"), (3, 2, "msedgewebview2.exe"),
            (4, 3, "msedgewebview2.exe"), (5, 1, "smplayer.exe"), (6, 5, "mpv.exe"), (7, 1, "firefox.exe"),
            (8, 7, "firefox.exe"), (9, 1, "pomodoro.exe"), (10, 1, "msedgewebview2.exe"), (11, 11, "loop.exe"),
        ]
        .map(|(pid, parent, name)| (pid, (parent, name.to_string())))
        .into();
        let of = |pid| source(pid, &all);
        assert_eq!(of(4), Some(Source::Player));
        assert_eq!(of(6), Some(Source::Player));
        assert_eq!(of(8), Some(Source::Browser("firefox.exe")));
        assert_eq!((of(9), of(10), of(11), of(99)), (None, None, None, None));
    }
}
