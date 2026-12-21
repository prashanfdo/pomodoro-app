//! Win32 window behavior GPUI doesn't expose. The window is created resizable,
//! and a subclass hook then:
//! - turns the resize edges off while in slim-bar mode,
//! - enforces a minimum size for the full window (GPUI's min size would also
//!   apply to the slim bar),
//! - stops double-click-to-maximize on the drag areas.
//!
//! It also reads the taskbar's thickness, which sets the slim bar's height.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{
    DefSubclassProc, SHAppBarMessage, SetWindowSubclass, ABM_GETTASKBARPOS, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowLongPtrW, GetWindowRect, SetWindowLongPtrW, GWL_STYLE, HTBOTTOMRIGHT,
    HTCAPTION, HTCLIENT, HTLEFT, MINMAXINFO, WM_GETMINMAXINFO, WM_NCHITTEST, WM_NCLBUTTONDBLCLK,
    WS_MAXIMIZEBOX,
};

/// Smallest full window, in logical pixels.
pub const MIN_W: f32 = 300.;
pub const MIN_H: f32 = 520.;

static MINI: AtomicBool = AtomicBool::new(false);

pub fn install(hwnd: isize, mini: bool) {
    MINI.store(mini, Ordering::Relaxed);
    let hwnd = HWND(hwnd as *mut _);
    unsafe {
        // No maximize: it would only stretch a layout made for a tall, narrow
        // window. Without the box, Windows also skips drag-to-top maximize.
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_MAXIMIZEBOX.0 as isize));
        let _ = SetWindowSubclass(hwnd, Some(subclass), 1, 0);
    }
}

pub fn set_mini(on: bool) {
    MINI.store(on, Ordering::Relaxed);
}

/// Thickness of the primary taskbar in physical pixels (its height when at
/// the bottom or top, its width when docked to a side).
pub fn taskbar_thickness() -> Option<i32> {
    let mut data = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, ..Default::default() };
    unsafe {
        if SHAppBarMessage(ABM_GETTASKBARPOS, &mut data) == 0 {
            return None;
        }
    }
    let r = data.rc;
    let t = (r.bottom - r.top).min(r.right - r.left);
    (t > 0).then_some(t)
}

unsafe extern "system" fn subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    unsafe {
        match msg {
            WM_NCHITTEST => {
                let hit = DefSubclassProc(hwnd, msg, wparam, lparam);
                // The slim bar has a fixed size: its edges act as plain client area.
                let edge = (HTLEFT as isize..=HTBOTTOMRIGHT as isize).contains(&hit.0);
                if MINI.load(Ordering::Relaxed) && edge {
                    return LRESULT(HTCLIENT as isize);
                }
                hit
            }
            WM_NCLBUTTONDBLCLK if wparam.0 == HTCAPTION as usize => LRESULT(0),
            WM_GETMINMAXINFO => {
                let r = DefSubclassProc(hwnd, msg, wparam, lparam);
                if !MINI.load(Ordering::Relaxed) {
                    let info = &mut *(lparam.0 as *mut MINMAXINFO);
                    let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                    // The min track size counts the whole window, so add the
                    // frame GPUI leaves around the content.
                    let (mut w, mut c) = (RECT::default(), RECT::default());
                    let _ = GetWindowRect(hwnd, &mut w);
                    let _ = GetClientRect(hwnd, &mut c);
                    let fx = (w.right - w.left) - (c.right - c.left);
                    let fy = (w.bottom - w.top) - (c.bottom - c.top);
                    info.ptMinTrackSize.x = (MIN_W * scale).round() as i32 + fx.max(0);
                    info.ptMinTrackSize.y = (MIN_H * scale).round() as i32 + fy.max(0);
                }
                r
            }
            _ => DefSubclassProc(hwnd, msg, wparam, lparam),
        }
    }
}
