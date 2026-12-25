//! Win32 window behavior GPUI doesn't expose. The window is created resizable,
//! and a subclass hook then:
//! - turns the resize edges off while in slim-bar mode,
//! - enforces a minimum size for the full window (GPUI's min size would also
//!   apply to the slim bar),
//! - stops double-click-to-maximize on the drag areas.
//!
//! It also reads the taskbar's thickness, which sets the slim bar's height.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering};

use windows::core::{w, BOOL};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMNCRP_DISABLED, DWMNCRP_USEWINDOWSTYLE, DWMWA_BORDER_COLOR, DWMWA_COLOR_DEFAULT,
    DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT,
    DWMWCP_DONOTROUND, DWMWINDOWATTRIBUTE,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, PtInRect, HDC, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{
    DefSubclassProc, SHAppBarMessage, SetWindowSubclass, ABM_GETTASKBARPOS, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetClassNameW, GetClientRect, GetCursorPos, GetWindow, SetWindowPos, WindowFromPoint,
    EVENT_OBJECT_REORDER, EVENT_SYSTEM_FOREGROUND, GA_ROOT, GWL_EXSTYLE, GW_HWNDPREV, HWND_NOTOPMOST,
    HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WINEVENT_OUTOFCONTEXT, WM_NCACTIVATE,
    WM_INPUT, WM_NCPAINT, WM_WTSSESSION_CHANGE, WS_EX_TOPMOST, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK, GetWindowLongPtrW, GetWindowRect, SetWindowLongPtrW, GWL_STYLE, HTBOTTOMRIGHT,
    HTCAPTION, HTCLIENT, HTLEFT, MINMAXINFO, WM_GETMINMAXINFO, WM_NCHITTEST, WM_NCLBUTTONDBLCLK,
    SPI_SETWORKAREA, WM_DISPLAYCHANGE, WM_SETTINGCHANGE, WS_MAXIMIZEBOX,
};

/// Smallest full window, in logical pixels.
pub const MIN_W: f32 = 300.;
pub const MIN_H: f32 = 520.;

static MINI: AtomicBool = AtomicBool::new(false);
static WINDOW: AtomicIsize = AtomicIsize::new(0);
/// Size of the frame around the content, in physical pixels.
static FRAME_W: AtomicI32 = AtomicI32::new(0);
static FRAME_H: AtomicI32 = AtomicI32::new(0);

pub fn install(hwnd: isize, mini: bool) {
    WINDOW.store(hwnd, Ordering::Relaxed);
    set_mini(mini);
    let hwnd = HWND(hwnd as *mut _);
    measure_frame(hwnd);
    unsafe {
        // No maximize: it would only stretch a layout made for a tall, narrow
        // window. Without the box, Windows also skips drag-to-top maximize.
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_MAXIMIZEBOX.0 as isize));
        let _ = SetWindowSubclass(hwnd, Some(subclass), 1, 0);
        crate::nudge::listen(hwnd.0 as isize);
        // Tells the slim bar at once when another window comes forward. The
        // hooks last as long as the process.
        for event in [EVENT_SYSTEM_FOREGROUND, EVENT_OBJECT_REORDER] {
            SetWinEventHook(event, event, None, Some(reordered), 0, 0, WINEVENT_OUTOFCONTEXT);
        }
    }
}

/// A minimized window reports a placeholder rect with no content area, and
/// still does while Windows asks for the minimum size to restore it. The last
/// real frame is kept through that.
fn measure_frame(hwnd: HWND) {
    unsafe {
        let (mut w, mut c) = (RECT::default(), RECT::default());
        let read = GetWindowRect(hwnd, &mut w).is_ok() && GetClientRect(hwnd, &mut c).is_ok();
        if read && c.right > 0 && c.bottom > 0 {
            FRAME_W.store(((w.right - w.left) - c.right).max(0), Ordering::Relaxed);
            FRAME_H.store(((w.bottom - w.top) - c.bottom).max(0), Ordering::Relaxed);
        }
    }
}

fn window() -> HWND {
    HWND(WINDOW.load(Ordering::Relaxed) as *mut _)
}

/// The slim bar drops the border, rounding and shadow Windows draws, so that
/// it can sit in the taskbar like a part of it. The full window keeps them.
pub fn set_mini(on: bool) {
    MINI.store(on, Ordering::Relaxed);
    let (border, corners, shadow) = if on {
        (DWMWA_COLOR_NONE, DWMWCP_DONOTROUND.0 as u32, DWMNCRP_DISABLED.0 as u32)
    } else {
        (DWMWA_COLOR_DEFAULT, DWMWCP_DEFAULT.0 as u32, DWMNCRP_USEWINDOWSTYLE.0 as u32)
    };
    let set = |what: DWMWINDOWATTRIBUTE, value: u32| unsafe {
        // Windows 10 lacks the border and corner settings, and needs neither.
        let _ = DwmSetWindowAttribute(window(), what, (&raw const value).cast(), 4);
    };
    set(DWMWA_BORDER_COLOR, border);
    set(DWMWA_WINDOW_CORNER_PREFERENCE, corners);
    set(DWMWA_NCRENDERING_POLICY, shadow);
}

/// Keeps the slim bar above other windows, the taskbar included. The taskbar is
/// topmost too and comes to the front when it's used. Does nothing while the
/// bar is already above it, and never takes focus.
pub fn pin() {
    if !MINI.load(Ordering::Relaxed) {
        return;
    }
    unsafe {
        let topmost = GetWindowLongPtrW(window(), GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0;
        if !topmost || taskbar_above() {
            place(HWND_TOPMOST);
        }
    }
}

pub fn unpin() {
    place(HWND_NOTOPMOST);
}

fn place(after: HWND) {
    unsafe {
        let _ = SetWindowPos(window(), Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

fn taskbar_above() -> bool {
    let mut above = unsafe { GetWindow(window(), GW_HWNDPREV) };
    while let Ok(hwnd) = above {
        let mut name = [0u16; 32];
        let len = unsafe { GetClassNameW(hwnd, &mut name) } as usize;
        // One on the main monitor, "Secondary" ones on the others.
        if matches!(String::from_utf16_lossy(&name[..len]).as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
            return true;
        }
        above = unsafe { GetWindow(hwnd, GW_HWNDPREV) };
    }
    false
}

unsafe extern "system" fn reordered(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    pin();
}

/// Whether the mouse is over the window. Asked of Windows directly, because
/// the drag areas count as title bar and send no ordinary mouse events.
pub fn hovered() -> bool {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p).is_ok() && GetAncestor(WindowFromPoint(p), GA_ROOT) == window() }
}

/// Whether the window sits on a dark taskbar: outside its monitor's work area,
/// with Windows' own colors set to dark.
pub fn on_dark_taskbar() -> bool {
    let (mut r, mut m) = (RECT::default(), MONITORINFO::default());
    m.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let mut light = 0u32;
    let mut len = 4u32;
    unsafe {
        let monitor = MonitorFromWindow(window(), MONITOR_DEFAULTTONEAREST);
        if GetWindowRect(window(), &mut r).is_err() || !GetMonitorInfoW(monitor, &mut m).as_bool() {
            return false;
        }
        let read = RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut light).cast()),
            Some(&mut len),
        );
        let center = POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
        read.is_ok() && light == 0 && !PtInRect(&m.rcWork, center).as_bool()
    }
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

/// Bumped each time Windows says the displays or the taskbars changed.
static DISPLAY_CHANGES: AtomicU32 = AtomicU32::new(0);

/// How many display changes Windows has reported so far. A change in the
/// count means monitors came or went, or a taskbar moved.
pub fn display_changes() -> u32 {
    DISPLAY_CHANGES.load(Ordering::Relaxed)
}

/// The connected monitors, as their rectangles in virtual-screen pixels,
/// sorted. The same set of monitors gives the same text each time.
pub fn layout() -> String {
    unsafe extern "system" fn each(_: HMONITOR, _: HDC, r: *mut RECT, list: LPARAM) -> BOOL {
        unsafe {
            let list = &mut *(list.0 as *mut Vec<(i32, i32, i32, i32)>);
            let r = &*r;
            list.push((r.left, r.top, r.right, r.bottom));
        }
        true.into()
    }
    let mut list: Vec<(i32, i32, i32, i32)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&raw mut list as isize));
    }
    list.sort_unstable();
    list.iter().map(|(l, t, r, b)| format!("{l},{t},{r},{b}")).collect::<Vec<_>>().join(" ")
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
            // The slim bar has no frame, so keep Windows from painting its
            // old-style one when focus changes (-1 means "don't repaint").
            WM_NCACTIVATE if MINI.load(Ordering::Relaxed) => DefSubclassProc(hwnd, msg, wparam, LPARAM(-1)),
            WM_NCPAINT if MINI.load(Ordering::Relaxed) => LRESULT(0),
            WM_INPUT => {
                crate::nudge::key_pressed();
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            WM_WTSSESSION_CHANGE => {
                match wparam.0 as u32 {
                    WTS_SESSION_LOCK => crate::nudge::set_locked(true),
                    WTS_SESSION_UNLOCK => crate::nudge::set_locked(false),
                    _ => {}
                }
                LRESULT(0)
            }
            // Docking or undocking. Windows then shoves the slim bar off the
            // taskbar, into the area left for windows; the app puts it back.
            WM_DISPLAYCHANGE => {
                DISPLAY_CHANGES.fetch_add(1, Ordering::Relaxed);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            WM_SETTINGCHANGE if wparam.0 as u32 == SPI_SETWORKAREA.0 => {
                DISPLAY_CHANGES.fetch_add(1, Ordering::Relaxed);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            }
            WM_NCLBUTTONDBLCLK if wparam.0 == HTCAPTION as usize => LRESULT(0),
            WM_GETMINMAXINFO => {
                let r = DefSubclassProc(hwnd, msg, wparam, lparam);
                if !MINI.load(Ordering::Relaxed) {
                    let info = &mut *(lparam.0 as *mut MINMAXINFO);
                    let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                    // The min track size counts the whole window, so add the
                    // frame GPUI leaves around the content.
                    measure_frame(hwnd);
                    info.ptMinTrackSize.x = (MIN_W * scale).round() as i32 + FRAME_W.load(Ordering::Relaxed);
                    info.ptMinTrackSize.y = (MIN_H * scale).round() as i32 + FRAME_H.load(Ordering::Relaxed);
                }
                r
            }
            _ => DefSubclassProc(hwnd, msg, wparam, lparam),
        }
    }
}
