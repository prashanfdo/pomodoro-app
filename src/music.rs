//! Background rain, looped through Windows' own media player. It decodes in
//! the background and follows the default output device when that changes.

use std::path::PathBuf;

use windows::Foundation::Uri;
use windows::Media::Core::MediaSource;
use windows::Media::Playback::MediaPlayer;
use windows::core::HSTRING;

const FILE: &str = "rainymood.mp3";

/// Next to the exe when installed, in `assets/music` for a dev build.
fn file() -> Option<PathBuf> {
    let beside = std::env::current_exe().ok()?.with_file_name(FILE);
    let source = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/music")).join(FILE);
    let mut places = vec![beside];
    if crate::state::is_dev() {
        places.push(source);
    }
    places.into_iter().find(|p| p.is_file())
}

/// When the rain should play. The button is the user's choice (`on`); the
/// timer only pauses and resumes music that is switched on, so a session
/// started with it off stays silent.
#[derive(Default)]
struct Rules {
    timer_was_running: bool,
    playing: bool,
}

impl Rules {
    /// Button pressed: on plays at once, even with the timer stopped.
    fn button(&mut self, on: bool) {
        self.playing = on;
    }

    /// Follows the timer, acting only when it starts or stops.
    fn timer(&mut self, on: bool, running: bool) {
        if running != self.timer_was_running {
            self.timer_was_running = running;
            self.playing = on && running;
        }
    }
}

pub struct Music {
    rules: Rules,
    /// None when the audio file is missing or Windows can't play it.
    player: Option<MediaPlayer>,
    audible: bool,
}

impl Music {
    pub fn new() -> Self {
        let player = file().and_then(|f| match open(&f) {
            Ok(p) => Some(p),
            Err(e) => {
                eprintln!("music: {e}");
                None
            }
        });
        Self { rules: Rules::default(), player, audible: false }
    }

    pub fn available(&self) -> bool {
        self.player.is_some()
    }

    pub fn button(&mut self, on: bool) {
        self.rules.button(on);
        self.apply();
    }

    pub fn timer(&mut self, on: bool, running: bool) {
        self.rules.timer(on, running);
        self.apply();
    }

    fn apply(&mut self) {
        let Some(player) = &self.player else { return };
        if self.audible == self.rules.playing {
            return;
        }
        self.audible = self.rules.playing;
        let done = if self.audible { player.Play() } else { player.Pause() };
        if let Err(e) = done {
            eprintln!("music: {e}");
        }
        if cfg!(debug_assertions) {
            eprintln!("music: {} at {:.1}s", if self.audible { "play" } else { "pause" }, position(player));
        }
    }
}

fn open(path: &std::path::Path) -> windows::core::Result<MediaPlayer> {
    let player = MediaPlayer::new()?;
    // Keep it off the media keys and the volume flyout: the timer drives it.
    player.CommandManager()?.SetIsEnabled(false)?;
    player.SetIsLoopingEnabled(true)?;
    let uri = Uri::CreateUri(&HSTRING::from(path.as_os_str()))?;
    player.SetSource(&MediaSource::CreateFromUri(&uri)?)?;
    Ok(player)
}

/// Playback position in seconds.
fn position(player: &MediaPlayer) -> f64 {
    player.PlaybackSession().and_then(|s| s.Position()).map(|t| t.Duration as f64 / 1e7).unwrap_or(-1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_timer_when_on() {
        let mut r = Rules::default();
        r.timer(true, false);
        assert!(!r.playing, "silent at launch");
        r.timer(true, true);
        assert!(r.playing);
        r.timer(true, false);
        assert!(!r.playing);
        r.timer(true, true);
        assert!(r.playing);
    }

    #[test]
    fn stays_silent_when_off() {
        let mut r = Rules::default();
        r.timer(false, true);
        assert!(!r.playing);
        r.timer(true, true);
        r.button(true);
        assert!(r.playing);
        r.button(false);
        r.timer(false, false);
        r.timer(false, true);
        assert!(!r.playing, "starting the timer must not undo a mute");
    }

    #[test]
    fn button_plays_with_the_timer_stopped() {
        let mut r = Rules::default();
        r.button(true);
        r.timer(true, false);
        assert!(r.playing, "a tick with no timer change must not stop it");
    }

    /// Plays the real file, muted, and checks that playback advances.
    #[test]
    fn real_file_plays_and_pauses() {
        let Some(f) = file() else { return eprintln!("no audio file, skipped") };
        let p = open(&f).unwrap();
        p.SetIsMuted(true).unwrap();
        p.Play().unwrap();
        std::thread::sleep(std::time::Duration::from_secs(3));
        let at = position(&p);
        assert!(at > 0.5, "position {at}");
        p.Pause().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let stopped = position(&p);
        std::thread::sleep(std::time::Duration::from_millis(700));
        assert_eq!(stopped, position(&p));
        let len = p.PlaybackSession().unwrap().NaturalDuration().unwrap().Duration / 10_000_000;
        println!("length {len}s");
    }
}
