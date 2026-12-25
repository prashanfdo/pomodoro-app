#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod frame;
mod music;
mod nudge;
mod sound;
mod state;
mod taskbar;
mod watch;

use std::borrow::Cow;
use std::f32::consts::PI;
use std::time::{Duration, Instant};

use gpui::{
    canvas, div, point, prelude::*, px, rgb, size, svg, Animation, AnimationExt, App, AssetSource,
    Bounds, ClickEvent, Context, Div, FocusHandle, FontWeight, KeyDownEvent, LineCap,
    LineJoin, PathBuilder, PathStyle, Pixels, Rgba, SharedString, Stateful, StrokeOptions,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowControlArea,
    WindowOptions,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use music::Music;
use nudge::Nudge;
use state::{clock, duration, Field, Mode, Tick, Timer};
use taskbar::Taskbar;
use watch::Watch;

// Palette from the design's :root.
const WIN: u32 = 0x141416;
const LINE: u32 = 0x232327;
const INK: u32 = 0xececef;
const MUTE: u32 = 0x7d7d86;
const ACC: u32 = 0xff5a4e;
const BRK: u32 = 0x5ad1a3;
const BTN: u32 = 0x1d1d21;
const DIM: u32 = 0x2a2a2f;
const DARK: u32 = 0x0b0b0c;

const SANS: &str = "Inter";
const MONO: &str = "JetBrains Mono";

const W: f32 = 340.;
const H: f32 = 640.;
/// Slim bar height when the taskbar's can't be read.
const MINI_H: f32 = 36.;
/// Gap kept above and below the slim bar inside the taskbar's height.
const MINI_MARGIN: f32 = 6.;
/// Slim bar background opacity while the mouse is elsewhere: on a dark taskbar,
/// and anywhere else, where a white page may show through.
const MINI_TASKBAR_BG: f32 = 0.2;
const MINI_IDLE_BG: f32 = 0.75;
/// Its label and icons then: lighter than MUTE, to stay readable when a white
/// page shows through.
const MINI_IDLE_INK: u32 = 0xc4c4cc;
/// The fade between see-through and solid, its frames, and how often to look
/// for the mouse in between.
const FADE: Duration = Duration::from_millis(140);
const FADE_STEP: Duration = Duration::from_millis(16);
const IDLE_STEP: Duration = Duration::from_millis(60);
/// The nudge's flash and how many times it pulses.
const FLASH: Duration = Duration::from_millis(4000);
/// After monitors come or go, how long things must stay quiet before the
/// window goes back to its spot. Docking rearranges windows in several steps.
const SETTLE: Duration = Duration::from_millis(2000);
const PULSES: f32 = 5.;

struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let bytes: &'static [u8] = match path {
            "icons/settings.svg" => include_bytes!("../assets/icons/settings.svg"),
            "icons/reset.svg" => include_bytes!("../assets/icons/reset.svg"),
            "icons/skip.svg" => include_bytes!("../assets/icons/skip.svg"),
            "icons/close.svg" => include_bytes!("../assets/icons/close.svg"),
            "icons/play.svg" => include_bytes!("../assets/icons/play.svg"),
            "icons/pause.svg" => include_bytes!("../assets/icons/pause.svg"),
            "icons/minimize.svg" => include_bytes!("../assets/icons/minimize.svg"),
            "icons/music.svg" => include_bytes!("../assets/icons/music.svg"),
            "icons/music-off.svg" => include_bytes!("../assets/icons/music-off.svg"),
            "icons/compact.svg" => include_bytes!("../assets/icons/compact.svg"),
            "icons/restore.svg" => include_bytes!("../assets/icons/restore.svg"),
            _ => return Ok(None),
        };
        Ok(Some(Cow::Borrowed(bytes)))
    }

    fn list(&self, _path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

struct Pomodoro {
    timer: Timer,
    focus: FocusHandle,
    taskbar: Option<Taskbar>,
    settings: bool,
    /// Bumped on each open so the slide-up animation restarts.
    opened: usize,
    title: String,
    /// Whether the window is currently pinned on top (slim bar only).
    pinned: bool,
    /// Position seen on the previous tick. A position is saved once it holds
    /// still for a tick, so a drag writes the file once, not on every step.
    seen_pos: Option<(i32, i32)>,
    /// Full window size seen on the previous tick, saved the same way.
    seen_size: Option<(f32, f32)>,
    /// Current slim bar height, from the taskbar.
    mini_h: f32,
    music: Music,
    /// The stats reset waiting for its second, confirming click.
    confirm: Option<&'static str>,
    /// How solid the slim bar is: 0 see-through, 1 with the mouse over it.
    solid: f32,
    nudge: Nudge,
    /// Browser watch time and its nudge.
    watch: Watch,
    /// When the last nudge began to flash.
    flash: Option<Instant>,
    /// The monitors seen on the last tick (`frame::layout`).
    layout: String,
    /// `frame::display_changes` on the last tick.
    changes: u32,
    /// When the monitors last changed, while waiting for them to settle.
    /// Positions aren't saved meanwhile, since Windows is the one moving the
    /// window then.
    settling: Option<Instant>,
}

impl Pomodoro {
    fn new(timer: Timer, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hwnd = match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => Some(h.hwnd.get()),
            _ => None,
        };
        let mut this = Self {
            timer,
            focus: cx.focus_handle(),
            taskbar: hwnd.map(Taskbar::new),
            settings: false,
            opened: 0,
            title: String::new(),
            pinned: false,
            seen_pos: None,
            seen_size: None,
            mini_h: MINI_H,
            music: Music::new(),
            confirm: None,
            solid: 0.,
            nudge: Nudge::new(),
            watch: Watch::new(),
            flash: None,
            layout: frame::layout(),
            changes: frame::display_changes(),
            settling: None,
        };
        set_see_through(window, this.timer.cfg.mini);
        // The slim bar fades to solid under the mouse and back again after.
        cx.spawn(async move |this, cx| {
            let mut step = IDLE_STEP;
            loop {
                cx.background_executor().timer(step).await;
                let moving = this.update(cx, |this, cx| {
                    let target = if this.timer.cfg.mini && frame::hovered() { 1. } else { 0. };
                    let moving = this.solid != target;
                    if moving {
                        let by = FADE_STEP.as_secs_f32() / FADE.as_secs_f32();
                        this.solid += (target - this.solid).clamp(-by, by);
                    }
                    if this.flash.is_some_and(|t| t.elapsed() > FLASH || this.timer.running()) {
                        this.flash = None;
                        cx.notify();
                    }
                    let moving = moving || this.flash.is_some();
                    if moving {
                        cx.notify();
                    }
                    moving
                });
                step = match moving {
                    Ok(true) => FADE_STEP,
                    Ok(false) => IDLE_STEP,
                    Err(_) => break,
                };
            }
        })
        .detach();
        if let Some(h) = hwnd {
            frame::install(h, this.timer.cfg.mini);
        }
        this.mini_h = mini_height(window);
        if this.timer.cfg.mini {
            window.resize(size(px(W), px(this.mini_h)));
        }
        // Put the window back where this state was last left.
        if let (Some(tb), Some(pos)) = (&this.taskbar, this.timer.saved_pos(this.timer.cfg.mini, &this.layout)) {
            tb.move_to(pos);
        }
        this.sync(window);
        // Keep the login item in step with the setting (and with where the exe is now).
        autostart::apply(this.timer.cfg.login);

        // Tick four times a second, like the design. The clock itself is a
        // deadline, so a late tick never drifts the time.
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let alive = this.update_in(cx, |this, window, cx| {
                    if let Tick::Finished { chime } = this.timer.tick() {
                        if chime {
                            sound::chime();
                        }
                    }
                    if this.nudge.due(this.timer.cfg.nudge && this.timer.waiting()) {
                        this.flash = Some(Instant::now());
                        if this.timer.cfg.sound {
                            sound::ding();
                        }
                    }
                    let t = &this.timer;
                    if this.watch.due(t.running(), t.waiting(), t.cfg.nudge) {
                        this.flash = Some(Instant::now());
                        if this.timer.cfg.sound {
                            sound::ding();
                        }
                    }
                    this.sync(window);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        this
    }

    fn color(&self) -> u32 {
        if self.timer.mode == Mode::Focus { ACC } else { BRK }
    }

    /// Push the state out to the taskbar button and the window title.
    fn sync(&mut self, window: &mut Window) {
        let mini = self.timer.cfg.mini;
        // Unpinning is done once; repeating it would keep raising the window.
        if mini {
            frame::pin();
        } else if self.pinned {
            frame::unpin();
        }
        self.pinned = mini;
        self.watch_displays(window);
        if let Some(pos) = self.taskbar.as_ref().and_then(Taskbar::position) {
            if self.seen_pos == Some(pos) && self.settling.is_none() {
                self.timer.remember_pos(mini, pos, &self.layout);
            }
            self.seen_pos = Some(pos);
            let vp = window.viewport_size();
            let now = (f32::from(vp.width).round(), f32::from(vp.height).round());
            if mini {
                // Snap back if Windows resized the bar (e.g. Win+arrow snapping).
                if (now.0 - W).abs() > 1. || (now.1 - self.mini_h).abs() > 1. {
                    window.resize(size(px(W), px(self.mini_h)));
                }
            } else {
                // The height check skips a tick where the switch out of the slim
                // bar hasn't resized the window yet.
                if self.seen_size == Some(now) && now.1 >= frame::MIN_H - 1. {
                    self.timer.remember_size(now);
                }
                self.seen_size = Some(now);
            }
        }
        self.music.timer(self.timer.cfg.music, self.timer.running());
        let color = self.color();
        let t = &self.timer;
        let remaining = t.remaining();
        if let Some(tb) = &mut self.taskbar {
            tb.update(remaining, color, t.fraction(), t.running());
        }
        let mut title = if t.running() {
            format!("{} · {}", clock(remaining), t.mode.name())
        } else {
            "Pomodoro".to_string()
        };
        if state::is_dev() {
            title.push_str(" (dev)");
        }
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
    }

    /// Docking or undocking makes Windows move the window: the slim bar gets
    /// pushed off the taskbar. Once the monitors have been quiet for a moment,
    /// put the window back where it was last left on this set of monitors.
    fn watch_displays(&mut self, window: &mut Window) {
        let (layout, changes) = (frame::layout(), frame::display_changes());
        if layout != self.layout || changes != self.changes {
            self.layout = layout;
            self.changes = changes;
            self.settling = Some(Instant::now());
            self.seen_pos = None;
            return;
        }
        if !self.settling.is_some_and(|t| t.elapsed() >= SETTLE) {
            return;
        }
        self.settling = None;
        self.seen_pos = None;
        let mini = self.timer.cfg.mini;
        if let (Some(tb), Some(pos)) = (&self.taskbar, self.timer.saved_pos(mini, &self.layout)) {
            tb.move_to(pos);
        }
        if mini {
            // The taskbar may be another height on this monitor.
            self.mini_h = mini_height(window);
            window.resize(size(px(W), px(self.mini_h)));
        }
    }

    fn act(&mut self, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut Timer)) {
        f(&mut self.timer);
        self.sync(window);
        cx.notify();
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        if k.modifiers.control || k.modifiers.alt || k.modifiers.platform {
            return;
        }
        match k.key.as_str() {
            // Holding space would otherwise flip start/pause on every repeat.
            "space" if !e.is_held => self.act(window, cx, Timer::toggle),
            "r" if !e.is_held => self.act(window, cx, Timer::reset),
            "s" if !e.is_held => self.act(window, cx, Timer::skip),
            "m" if !e.is_held => self.set_mini(!self.timer.cfg.mini, window, cx),
            "escape" if self.settings => {
                self.settings = false;
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// How brightly the nudge glows right now, 0 to 1, over a few soft pulses.
    fn glow(&self) -> f32 {
        let Some(t) = self.flash.map(|f| f.elapsed().as_secs_f32() / FLASH.as_secs_f32()) else { return 0. };
        if t < 1. { (t * PULSES * PI).sin().powi(2) } else { 0. }
    }

    /// The music button: mutes, or unmutes and plays right away.
    fn toggle_music(&mut self, cx: &mut Context<Self>) {
        let on = self.timer.toggle_music();
        self.music.button(on);
        cx.notify();
    }

    /// The music button, in the mode's color while on and `off` while
    /// muted. Left out when there is
    /// no audio file to play.
    fn music_button(&self, box_px: f32, off: u32, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let on = self.timer.cfg.music;
        let button = if on {
            ghost_in("music", "music", box_px, 18., 10., self.color())
        } else {
            ghost_in("music", "music-off", box_px, 18., 10., off)
        };
        self.music
            .available()
            .then(|| button.on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_music(cx))))
    }

    /// Shrinks the window to the slim bar or back. The top-left corner stays put.
    fn set_mini(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let was = self.timer.cfg.mini;
        if was == on {
            return;
        }
        // Each state keeps its own spot: save where this one is, then jump
        // to where the other was last left (if that monitor is still there).
        if let Some(tb) = &self.taskbar {
            if let Some(pos) = tb.position() {
                self.timer.remember_pos(was, pos, &self.layout);
            }
            if let Some(pos) = self.timer.saved_pos(on, &self.layout) {
                // Move before resizing: crossing to a monitor with another DPI
                // rescales the window, and the resize must use the new scale.
                tb.move_to(pos);
            }
        }
        self.seen_pos = None;
        self.seen_size = None;
        self.timer.set_mini(on);
        frame::set_mini(on);
        set_see_through(window, on);
        if on {
            self.settings = false;
            self.mini_h = mini_height(window);
            window.resize(size(px(W), px(self.mini_h)));
        } else {
            let (w, h) = full_size(&self.timer);
            window.resize(size(px(w), px(h)));
        }
        self.sync(window);
        cx.notify();
    }
}

impl Drop for Pomodoro {
    fn drop(&mut self) {
        if let Some(pos) = self.taskbar.as_ref().and_then(Taskbar::position) {
            if self.settling.is_none() {
                self.timer.remember_pos(self.timer.cfg.mini, pos, &self.layout);
            }
        }
        self.timer.on_quit();
        self.watch.save();
    }
}

/// The color `t` (0 to 1) of the way from `a` to `b`.
fn blend(a: u32, b: u32, t: f32) -> u32 {
    [16, 8, 0].into_iter().fold(0, |out, shift| {
        let (x, y) = ((a >> shift & 0xff) as f32, (b >> shift & 0xff) as f32);
        out | ((x + (y - x) * t).round() as u32) << shift
    })
}

/// Lets the desktop show through where the slim bar paints a translucent
/// background. The full window stays opaque.
fn set_see_through(window: &Window, on: bool) {
    window.set_background_appearance(if on {
        WindowBackgroundAppearance::Transparent
    } else {
        WindowBackgroundAppearance::Opaque
    });
}

/// The slim bar fills the taskbar's height, less a small margin above and below.
fn mini_height(window: &Window) -> f32 {
    frame::taskbar_thickness()
        .map(|t| t as f32 / window.scale_factor() - 2. * MINI_MARGIN)
        .unwrap_or(MINI_H)
        .clamp(28., 72.)
}

/// The full window's saved size, or the design's 340 x 640.
fn full_size(timer: &Timer) -> (f32, f32) {
    timer
        .cfg
        .size_full
        .map(|(w, h)| (w.max(frame::MIN_W), h.max(frame::MIN_H)))
        .unwrap_or((W, H))
}

fn icon(name: &'static str, size_px: f32) -> gpui::Svg {
    svg().path(SharedString::from(format!("icons/{name}.svg"))).size(px(size_px)).flex_none()
}

/// A square ghost button that lights up on hover, like the design's `.ico`.
fn ghost(id: &'static str, name: &'static str, box_px: f32, icon_px: f32, radius: f32) -> Stateful<Div> {
    ghost_in(id, name, box_px, icon_px, radius, MUTE)
}

/// A ghost button with its icon in `color` at rest.
fn ghost_in(
    id: &'static str,
    name: &'static str,
    box_px: f32,
    icon_px: f32,
    radius: f32,
    color: u32,
) -> Stateful<Div> {
    div()
        .id(id)
        .group(id)
        .size(px(box_px))
        .rounded(px(radius))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(rgb(BTN)))
        .child(icon(name, icon_px).text_color(rgb(color)).group_hover(id, |s| s.text_color(rgb(INK))))
}

/// The progress ring: a thin track plus an arc for the elapsed share,
/// starting at 12 o'clock and growing clockwise.
fn ring(fraction: f32, color: Rgba, diameter: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b: Bounds<Pixels>, _, window, _| {
            let stroke = 3.0;
            let c = b.center();
            // 116 of 244 in the design: the stroke sits 6px inside the box.
            let r = px(diameter / 2. - 6.);
            let at = |a: f32| point(c.x + r * a.cos(), c.y + r * a.sin());
            let pen = || {
                PathBuilder::stroke(px(stroke)).with_style(PathStyle::Stroke(StrokeOptions {
                    line_width: stroke,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                }))
            };
            // A full circle is two half arcs: one SVG arc can't start and end
            // at the same point.
            let mut track = pen();
            track.move_to(at(-PI / 2.));
            track.arc_to(point(r, r), px(0.), false, true, at(PI / 2.));
            track.arc_to(point(r, r), px(0.), false, true, at(-PI / 2.));
            if let Ok(p) = track.build() {
                window.paint_path(p, rgb(LINE));
            }
            if fraction <= 0.0005 {
                return;
            }
            let start = -PI / 2.;
            let mut arc = pen();
            arc.move_to(at(start));
            if fraction >= 0.9995 {
                arc.arc_to(point(r, r), px(0.), false, true, at(start + PI));
                arc.arc_to(point(r, r), px(0.), false, true, at(start));
            } else {
                let end = start + 2. * PI * fraction;
                arc.arc_to(point(r, r), px(0.), fraction > 0.5, true, at(end));
            }
            if let Ok(p) = arc.build() {
                window.paint_path(p, color);
            }
        },
    )
    .size(px(diameter))
}

impl Render for Pomodoro {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.timer;
        let c = rgb(self.color());
        let running = t.running();
        let glow = self.glow();

        // The dial grows with the window. At the design's 340 x 640 it is 244px:
        // 48px of side margin, and 234px of height for the bar, the controls
        // and the stats. Height only needs to leave the ring room to breathe.
        let vp = window.viewport_size();
        let (vw, vh) = (f32::from(vp.width), f32::from(vp.height));
        let diameter = (vw - 96.).min(vh - 234. - 24.).max(150.);
        let k = diameter / 244.;

        let root = div()
            .id("root")
            .key_context("Pomodoro")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(rgb(WIN))
            .text_color(rgb(INK))
            .font_family(SANS)
            .text_size(px(15.))
            .flex();

        if t.cfg.mini {
            // Sized to the taskbar's height: buttons and clock shrink on a slim taskbar.
            let b = (self.mini_h - 4.).min(36.);
            let font = (self.mini_h * 0.62).min(26.);
            let ink = blend(blend(MINI_IDLE_INK, MUTE, self.solid), INK, glow);
            let mini = div()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(10.))
                .pl(px(18.))
                .pr(px(10.))
                // Time and label drag the window; the buttons stay clickable.
                .map(|d| match self.watch.banner() {
                    // After a watch nudge the text takes both their places.
                    Some(text) => d.child(
                        div()
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .min_w_0()
                            .overflow_hidden()
                            .window_control_area(WindowControlArea::Drag)
                            // Two lines, to leave room for the buttons.
                            .text_size(px((self.mini_h * 0.36).clamp(10., 13.)))
                            .line_height(px((self.mini_h * 0.44).clamp(12., 16.)))
                            .text_color(rgb(blend(self.color(), INK, glow)))
                            .child(text.to_string()),
                    ),
                    None => d
                        .child(
                            div()
                                .flex_1()
                                .h_full()
                                .flex()
                                .items_center()
                                .window_control_area(WindowControlArea::Drag)
                                .font_family(MONO)
                                .font_weight(FontWeight::LIGHT)
                                .text_size(px(font))
                                .text_color(rgb(blend(self.color(), INK, glow)))
                                .child(clock(t.remaining())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h_full()
                                .flex()
                                .items_center()
                                .window_control_area(WindowControlArea::Drag)
                                .text_size(px(12.))
                                .text_color(rgb(ink))
                                .child(t.mode.name()),
                        ),
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .children(self.music_button(b, ink, cx))
                        .child(ghost_in("mini-go", if running { "pause" } else { "play" }, b, 18., 10., ink).on_click(
                            cx.listener(|this, _: &ClickEvent, window, cx| this.act(window, cx, Timer::toggle)),
                        ))
                        .child(ghost_in("restore", "restore", b, 18., 10., ink).on_click(cx.listener(
                            |this, _: &ClickEvent, window, cx| this.set_mini(false, window, cx),
                        )))
                        .child(ghost_in("mini-min", "minimize", b, 18., 10., ink).on_click(
                            |_: &ClickEvent, window, _| window.minimize_window(),
                        )),
                );
            let mut bg = rgb(blend(WIN, ACC, glow));
            let clear = if frame::on_dark_taskbar() { MINI_TASKBAR_BG } else { MINI_IDLE_BG };
            bg.a = clear + (1. - clear) * self.solid.max(glow);
            return root.bg(bg).rounded(px(8.)).child(mini);
        }

        let bar = div()
            .flex()
            .items_center()
            .pt(px(14.))
            .px(px(16.))
            .child(ghost("settings", "settings", 36., 18., 10.).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.settings = true;
                this.confirm = None;
                this.opened += 1;
                cx.notify();
            })))
            // The empty middle of the bar drags the window.
            .child(div().flex_1().h(px(36.)).window_control_area(WindowControlArea::Drag))
            .children(self.music_button(36., MUTE, cx))
            .child(ghost("compact", "compact", 36., 18., 10.).on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| this.set_mini(true, window, cx),
            )))
            .child(ghost("minimize", "minimize", 36., 18., 10.).on_click(|_: &ClickEvent, window, _| {
                window.minimize_window()
            }));

        let every = t.cfg.every;
        let on = t.dots_on();
        let dots = div().flex().gap(px(8.)).justify_center().mt(px(14.)).children(
            (0..every).map(|i| div().size(px(6.)).rounded_full().bg(if i < on { c } else { rgb(LINE) })),
        );

        let readout = div()
            .absolute()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .map(|d| match self.watch.banner() {
                // After a watch nudge the text takes the clock's place.
                Some(text) => d.child(
                    div()
                        .max_w(px(diameter - 56.))
                        .text_center()
                        .text_size(px(19. * k))
                        .line_height(px(26. * k))
                        .text_color(c)
                        .child(text.to_string()),
                ),
                None => d.child(
                    div()
                        .font_family(MONO)
                        .font_weight(FontWeight::LIGHT)
                        .text_size(px(58. * k))
                        .line_height(px(58. * k))
                        .flex()
                        // GPUI has no letter-spacing, so each glyph gets the
                        // design's -2px as a margin instead.
                        .children(clock(t.remaining()).chars().enumerate().map(|(i, ch)| {
                            div().when(i > 0, |d| d.ml(px(-2. * k))).child(ch.to_string())
                        })),
                ),
            })
            .child(div().text_color(rgb(MUTE)).text_size(px(13.)).mt(px(10.)).child(t.mode.name()))
            .child(dots);

        let dial = div()
            .flex_1()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .child(ring(t.fraction() as f32, c, diameter))
            .child(readout);

        let go = div()
            .id("go")
            .size(px(68.))
            .rounded_full()
            .bg(c)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .active(|s| s.opacity(0.85))
            .child(icon(if running { "pause" } else { "play" }, 24.).text_color(rgb(DARK)))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.act(window, cx, Timer::toggle)));

        let controls = div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(22.))
            .pt(px(26.))
            .pb(px(30.))
            .child(ghost("reset", "reset", 44., 20., 22.).on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.act(window, cx, Timer::reset)
            })))
            .child(go)
            .child(ghost("skip", "skip", 44., 20., 22.).on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.act(window, cx, Timer::skip)
            })));

        let stats = div()
            .flex()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(stat(duration(t.today()), "Today", false))
            .child(stat(duration(t.week()), "This week", true));

        let mut root = root
            .bg(rgb(blend(WIN, ACC, glow * 0.5)))
            .flex_col()
            .child(bar)
            .child(dial)
            .child(controls)
            .child(stats);

        if self.settings {
            root = root.child(self.sheet(vh, cx));
        }
        root
    }
}

fn stat(value: String, label: &'static str, divider: bool) -> Div {
    let d = div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(14.))
        .pb(px(18.))
        .child(div().font_family(MONO).text_size(px(18.)).line_height(px(27.)).child(value))
        .child(div().text_color(rgb(MUTE)).text_size(px(12.)).line_height(px(18.)).child(label));
    if divider { d.border_l_1().border_color(rgb(LINE)) } else { d }
}

impl Pomodoro {
    /// `height` is the window's, for the slide-up from the bottom edge.
    fn sheet(&self, height: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let cfg = &self.timer.cfg;
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .mt(px(-2.))
            .ml(px(-4.))
            .mb(px(12.))
            .child(ghost("close-settings", "close", 36., 18., 10.).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.settings = false;
                cx.notify();
            })))
            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Settings"));

        let steppers = Field::ALL.into_iter().map(|f| {
            let value = format!("{}{}", cfg.get(f), f.unit());
            let step = |sign: i32, glyph: &'static str| {
                div()
                    .id(SharedString::from(format!("{}-{sign}", f.label())))
                    .size(px(32.))
                    .rounded(px(8.))
                    .bg(rgb(BTN))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(DIM)))
                    .child(glyph)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.act(window, cx, |t| t.step(f, sign))
                    }))
            };
            row(f.label()).child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(step(-1, "−"))
                    .child(div().w(px(44.)).flex().justify_center().font_family(MONO).child(value))
                    .child(step(1, "+")),
            )
        });

        let switch = |id: &'static str, label: &'static str, on: bool, flip: fn(&mut Timer)| {
            row(label).child(
                div()
                    .id(id)
                    .w(px(44.))
                    .h(px(26.))
                    .rounded(px(13.))
                    .relative()
                    .cursor_pointer()
                    .bg(rgb(if on { ACC } else { DIM }))
                    .child(
                        div()
                            .absolute()
                            .top(px(3.))
                            .left(px(if on { 21. } else { 3. }))
                            .size(px(20.))
                            .rounded_full()
                            .bg(rgb(if on { 0xffffff } else { 0x8b8b94 })),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.act(window, cx, flip))),
            )
        };

        // Two clicks: the first turns the button into "Sure?".
        let reset = |id: &'static str, label: &'static str, run: fn(&mut Timer)| {
            let asking = self.confirm == Some(id);
            div()
                .id(id)
                .h(px(32.))
                .px(px(12.))
                .rounded(px(8.))
                .bg(rgb(BTN))
                .flex()
                .items_center()
                .text_size(px(13.))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(DIM)))
                .when(asking, |d| d.text_color(rgb(ACC)))
                .child(if asking { "Sure?" } else { label })
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    if this.confirm.take() == Some(id) {
                        this.act(window, cx, run);
                    } else {
                        this.confirm = Some(id);
                        cx.notify();
                    }
                }))
        };
        let resets = row("Reset stats").child(
            div()
                .flex()
                .gap(px(6.))
                .child(reset("reset-today", "Today", Timer::reset_today))
                .child(reset("reset-week", "Week", Timer::reset_week)),
        );

        let kbd = |k: &'static str| {
            div()
                .font_family(MONO)
                .text_size(px(11.))
                .text_color(rgb(MUTE))
                .bg(rgb(BTN))
                .rounded(px(4.))
                .px(px(5.))
                .child(k)
        };
        let keys = div()
            .flex_none()
            .pt(px(12.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(12.))
            .gap_y(px(5.))
            .text_size(px(12.))
            .text_color(rgb(0x55555c))
            .children(
                [("Space", "start / pause"), ("R", "reset"), ("S", "skip"), ("M", "slim bar")]
                    .map(|(k, does)| div().flex().items_center().gap(px(5.)).child(kbd(k)).child(does)),
            );

        div()
            .id("sheet")
            .absolute()
            .left_0()
            .size_full()
            .bg(rgb(WIN))
            .flex()
            .flex_col()
            .pt(px(16.))
            .px(px(20.))
            .pb(px(20.))
            // Swallow clicks so they don't reach the timer underneath.
            .occlude()
            .child(header)
            // The rows scroll when the window is too short for all of them.
            .child(
                div()
                    .id("rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(steppers)
                    .child(switch("auto", "Auto-start next", cfg.auto, Timer::toggle_auto))
                    .child(switch("sound", "Sound", cfg.sound, Timer::toggle_sound))
                    .child(switch("nudge", "Nudge me back", cfg.nudge, Timer::toggle_nudge))
                    .child(switch("login", "Start at login", cfg.login, Timer::toggle_login))
                    .child(resets),
            )
            .child(keys)
            .with_animation(
                ("sheet-in", self.opened),
                Animation::new(Duration::from_millis(300)).with_easing(gpui::ease_out_quint()),
                move |el, d| el.top(px(height * (1. - d))),
            )
    }
}

fn row(label: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .py(px(14.))
        .border_b_1()
        .border_color(rgb(LINE))
        .child(div().text_color(rgb(MUTE)).text_size(px(14.)).child(label))
}

fn main() {
    taskbar::use_own_identity();
    // The login item passes this, so sign-in doesn't throw a window in your face.
    let minimized = std::env::args().any(|a| a == autostart::MINIMIZED_FLAG);
    gpui_platform::application().with_assets(Assets).run(move |cx: &mut App| {
        let fonts: Vec<Cow<'static, [u8]>> = vec![
            Cow::Borrowed(include_bytes!("../assets/fonts/inter-latin-400-normal.ttf")),
            Cow::Borrowed(include_bytes!("../assets/fonts/inter-latin-500-normal.ttf")),
            Cow::Borrowed(include_bytes!("../assets/fonts/inter-latin-600-normal.ttf")),
            Cow::Borrowed(include_bytes!("../assets/fonts/jetbrains-mono-latin-300-normal.ttf")),
            Cow::Borrowed(include_bytes!("../assets/fonts/jetbrains-mono-latin-400-normal.ttf")),
        ];
        if let Err(e) = cx.text_system().add_fonts(fonts) {
            eprintln!("fonts: {e}");
        }

        let timer = Timer::load();
        // The slim bar gets its exact height from the taskbar once the window exists.
        let (w, h) = if timer.cfg.mini { (W, MINI_H) } else { full_size(&timer) };
        let bounds = Bounds::centered(None, size(px(w), px(h)), cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Pomodoro".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                is_resizable: true,
                is_minimizable: true,
                focus: !minimized,
                window_background: WindowBackgroundAppearance::Opaque,
                ..Default::default()
            },
            move |window, cx| {
                let view = cx.new(|cx| Pomodoro::new(timer, window, cx));
                let focus = view.read(cx).focus.clone();
                window.focus(&focus, cx);
                if minimized {
                    window.minimize_window();
                }
                view
            },
        );
        if let Err(e) = opened {
            eprintln!("could not open the window: {e}");
            cx.quit();
        }
        if !minimized {
            cx.activate(true);
        }
    });
}
