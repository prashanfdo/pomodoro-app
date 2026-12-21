# Pomodoro

A pomodoro timer for Windows, written in Rust with GPUI (the UI framework behind Zed). The taskbar icon counts down the minutes left, and Space starts and pauses when the window is focused.

## Install or update

```powershell
pwsh scripts/install.ps1
```

This builds a release, copies it to `%LOCALAPPDATA%\Programs\Pomodoro`, adds a Start menu shortcut and starts the app. Run it again after changing the code to update the installed copy. If the app is running it restarts. Your settings and stats stay in `%APPDATA%\pomodoro`.

- `-NoBuild` installs the exe already in `target\release`.
- `-Uninstall` removes the app, the shortcut and the login item. Settings and stats are kept.

## Music

The note button plays the rain from [Rainy Mood](https://www.rainymood.com/) and mutes it. While it is on, the rain pauses and resumes with the timer. While it is off, the timer never starts it.

The recording belongs to Plain Theory, Inc. and is licensed for personal, non-commercial use only. Git ignores `assets/music/rainymood.mp3`, and `install.ps1` downloads it if it is missing. Don't share it, or a build folder that includes it.

## Reset stats

In Settings, "Reset stats" starts the Today or Week total again from zero. Resetting Today also takes that time out of the week. Resetting Week leaves Today alone. The focus log in `log.json` is kept.

## Start at login

The "Start at login" switch in Settings controls it, and it is on by default. The app adds itself to `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` with `--minimized`, so at sign-in it opens minimized to the taskbar.

## Working on it

```powershell
cargo run            # debug build
cargo run --release  # optimized, still a dev build
```

Any build run from `target\` is a dev build:

- Its title ends in "(dev)".
- It keeps its settings and stats in `%APPDATA%\pomodoro-dev`.
- It never touches the login item.

So you can run it next to the installed copy without either one affecting the other.

The first build takes about 10 minutes because GPUI is large. Later builds take 1 to 2 minutes.

## Layout

- `src/main.rs`: window, UI and keys
- `src/state.rs`: timer rules, settings, focus log
- `src/taskbar.rs`: the live taskbar icon and progress bar
- `src/autostart.rs`: the login item
- `src/sound.rs`: the end-of-session chime
- `src/music.rs`: the background rain
- `src/frame.rs`: resize rules and the taskbar's height
- `assets/`: fonts, SVG icons and `app.ico`. Regenerate the icon with `pwsh scripts/make-icon.ps1`.
