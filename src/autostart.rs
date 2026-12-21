//! Start at login through the per-user Run key. The entry launches the exe
//! with `--minimized`.

use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::{RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR = w!("Pomodoro");
pub const MINIMIZED_FLAG: &str = "--minimized";

/// Adds or removes the Run entry. Rewriting it on each launch also keeps the
/// path right if the exe moves. Builds run from cargo's target folder leave the
/// registry alone, so a dev build never replaces the installed login item.
pub fn apply(enabled: bool) {
    if crate::state::is_dev() {
        return;
    }
    unsafe {
        if enabled {
            let Ok(exe) = std::env::current_exe() else { return };
            let cmd = format!("\"{}\" {MINIMIZED_FLAG}", exe.display());
            let wide: Vec<u16> = cmd.encode_utf16().chain(Some(0)).collect();
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                REG_SZ.0,
                Some(wide.as_ptr().cast()),
                (wide.len() * 2) as u32,
            );
        } else {
            // Missing value is fine: nothing to remove.
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME);
        }
    }
}
