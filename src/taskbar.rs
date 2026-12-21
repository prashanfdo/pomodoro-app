//! Windows taskbar integration: a live icon that shows the remaining time, and
//! the taskbar button's progress bar.

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    DrawTextW, MonitorFromPoint, SelectObject, MONITOR_DEFAULTTONULL, SetBkMode, SetTextColor, ANTIALIASED_QUALITY, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER,
    DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, HBITMAP, HGDIOBJ, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
    SetCurrentProcessExplicitAppUserModelID,
    ITaskbarList3, TaskbarList, TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, GetWindowRect, IsIconic, SendMessageW, SetWindowPos, HICON, HWND_NOTOPMOST, HWND_TOPMOST,
    ICONINFO, ICON_BIG, ICON_SMALL, SM_CXICON, SM_CXSMICON, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    WM_SETICON,
};

/// Gives the process its own taskbar identity. Without one, Windows matches the
/// exe to its Start menu shortcut and draws the shortcut's icon on the taskbar
/// button in place of the live one. Call before any window exists.
pub fn use_own_identity() {
    let id = if crate::state::is_dev() { w!("Pomodoro.Live.Dev") } else { w!("Pomodoro.Live") };
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(id);
    }
}

#[derive(Clone, PartialEq)]
struct Shown {
    text: String,
    color: u32,
    progress: Option<(u64, bool)>,
}

pub struct Taskbar {
    hwnd: HWND,
    list: Option<ITaskbarList3>,
    icons: Vec<HICON>,
    shown: Option<Shown>,
}

impl Taskbar {
    pub fn new(hwnd: isize) -> Self {
        let hwnd = HWND(hwnd as *mut _);
        let list: Option<ITaskbarList3> = unsafe {
            CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)
                .ok()
                .filter(|l: &ITaskbarList3| l.HrInit().is_ok())
        };
        Self { hwnd, list, icons: Vec::new(), shown: None }
    }

    /// `remaining` in seconds, `color` as 0xRRGGBB, `fraction` = elapsed share
    /// of the session (0..1), `running` whether the clock is ticking.
    pub fn update(&mut self, remaining: f64, color: u32, fraction: f64, running: bool) {
        let secs = remaining.max(0.0).ceil() as u64;
        // Whole minutes (rounded up) while there is a minute or more left,
        // then the seconds, so the number always counts down.
        let text = if secs >= 60 { secs.div_ceil(60).to_string() } else { secs.to_string() };
        let started = running || fraction > 0.0;
        // Per-mille steps are plenty for a bar a few dozen pixels wide.
        let progress = started.then(|| ((fraction.clamp(0.0, 1.0) * 1000.0) as u64, running));
        let next = Shown { text, color, progress };
        if self.shown.as_ref() == Some(&next) {
            return;
        }
        let old = self.shown.replace(next.clone());
        if old.as_ref().map(|o| (&o.text, o.color)) != Some((&next.text, next.color)) {
            self.set_icon(&next.text, next.color);
        }
        if old.map(|o| o.progress) != Some(next.progress) {
            self.set_progress(next.progress);
        }
    }

    fn set_icon(&mut self, text: &str, color: u32) {
        unsafe {
            let dpi = GetDpiForWindow(self.hwnd).max(96);
            let big = GetSystemMetricsForDpi(SM_CXICON, dpi).max(32);
            let small = GetSystemMetricsForDpi(SM_CXSMICON, dpi).max(16);
            let new = [render_icon(big, text, color), render_icon(small, text, color)];
            if let Some(h) = new[0] {
                SendMessageW(self.hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(h.0 as isize)));
            }
            if let Some(h) = new[1] {
                SendMessageW(self.hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(h.0 as isize)));
            }
            for h in self.icons.drain(..) {
                let _ = DestroyIcon(h);
            }
            self.icons.extend(new.into_iter().flatten());
        }
    }

    /// Top-left corner of the window in virtual-screen pixels, which span
    /// every monitor. None while minimized, when Windows parks it off screen.
    pub fn position(&self) -> Option<(i32, i32)> {
        unsafe {
            if IsIconic(self.hwnd).as_bool() {
                return None;
            }
            let mut r = RECT::default();
            GetWindowRect(self.hwnd, &mut r).ok()?;
            Some((r.left, r.top))
        }
    }

    /// Moves the window's top-left corner to `pos`, but only if the top strip
    /// would land on a connected monitor, so a position saved on a monitor
    /// that is gone never strands the window off screen. Returns whether it moved.
    pub fn move_to(&self, pos: (i32, i32)) -> bool {
        unsafe {
            // Probe a point just inside the top edge, where the window gets dragged.
            let probe = POINT { x: pos.0 + 60, y: pos.1 + 20 };
            if MonitorFromPoint(probe, MONITOR_DEFAULTTONULL).is_invalid() {
                return false;
            }
            SetWindowPos(self.hwnd, None, pos.0, pos.1, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE).is_ok()
        }
    }

    /// Pins the window above other windows, the taskbar included. The taskbar
    /// is topmost too and comes back to the front when clicked, so the caller
    /// repeats this on every tick to win the spot back. It never takes focus.
    pub fn set_topmost(&self, on: bool) {
        let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    fn set_progress(&self, progress: Option<(u64, bool)>) {
        let Some(list) = &self.list else { return };
        unsafe {
            match progress {
                None => {
                    let _ = list.SetProgressState(self.hwnd, TBPF_NOPROGRESS);
                }
                Some((value, running)) => {
                    let _ = list.SetProgressState(self.hwnd, if running { TBPF_NORMAL } else { TBPF_PAUSED });
                    let _ = list.SetProgressValue(self.hwnd, value.max(1), 1000);
                }
            }
        }
    }
}

impl Drop for Taskbar {
    fn drop(&mut self) {
        for h in self.icons.drain(..) {
            unsafe {
                let _ = DestroyIcon(h);
            }
        }
    }
}

/// Draws a filled circle in `color` with the number in dark ink, the same
/// look as the play button.
fn render_icon(size: i32, text: &str, color: u32) -> Option<HICON> {
    let n = size as usize;
    let coverage = text_coverage(size, text)?;
    let (r, g, b) = ((color >> 16) as f32, ((color >> 8) & 0xff) as f32, (color & 0xff) as f32);
    let ink = (0x0b as f32, 0x0b as f32, 0x0c as f32);
    let c = size as f32 / 2.0;
    let radius = c - 0.5;
    let mut px = vec![0u32; n * n];
    for y in 0..n {
        for x in 0..n {
            let dx = x as f32 + 0.5 - c;
            let dy = y as f32 + 0.5 - c;
            let disc = (radius - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0);
            if disc <= 0.0 {
                continue;
            }
            let t = coverage[y * n + x];
            let mix = |bg: f32, fg: f32| (bg + (fg - bg) * t).round() as u32;
            let a = (disc * 255.0).round() as u32;
            px[y * n + x] = (a << 24) | (mix(r, ink.0) << 16) | (mix(g, ink.1) << 8) | mix(b, ink.2);
        }
    }
    unsafe {
        let (color_bmp, bits) = dib(size)?;
        std::ptr::copy_nonoverlapping(px.as_ptr(), bits, n * n);
        let mask = CreateBitmap(size, size, 1, 1, None);
        let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color_bmp };
        let icon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(HGDIOBJ(color_bmp.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
        icon
    }
}

/// Renders the text white-on-black with grayscale antialiasing and returns
/// each pixel's coverage (0..1).
fn text_coverage(size: i32, text: &str) -> Option<Vec<f32>> {
    let n = size as usize;
    unsafe {
        let dc = CreateCompatibleDC(None);
        let (bmp, bits) = dib(size)?;
        let old_bmp = SelectObject(dc, HGDIOBJ(bmp.0));
        // Two digits have to fit inside the circle, so they get a bit smaller
        // than one.
        let height = if text.len() > 1 { size as f32 * 0.56 } else { size as f32 * 0.66 };
        let font = CreateFontW(
            -(height.round() as i32), 0, 0, 0, 700, 0, 0, 0,
            DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY,
            FF_DONTCARE.0 as u32, w!("Segoe UI"),
        );
        let old_font = SelectObject(dc, HGDIOBJ(font.0));
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, windows::Win32::Foundation::COLORREF(0x00ff_ffff));
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        // Nudge up a pixel per 32: Segoe UI digits sit low in their cell.
        let lift = size / 32;
        let mut rect = RECT { left: 0, top: -lift, right: size, bottom: size - lift };
        DrawTextW(dc, &mut wide, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        let px = std::slice::from_raw_parts(bits, n * n);
        let out = px.iter().map(|p| ((p >> 8) & 0xff) as f32 / 255.0).collect();
        SelectObject(dc, old_font);
        SelectObject(dc, old_bmp);
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(dc);
        Some(out)
    }
}

/// A zeroed top-down 32-bit DIB section and a pointer to its pixels.
unsafe fn dib(size: i32) -> Option<(HBITMAP, *mut u32)> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let bmp = unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
    if bits.is_null() {
        return None;
    }
    Some((bmp, bits as *mut u32))
}

