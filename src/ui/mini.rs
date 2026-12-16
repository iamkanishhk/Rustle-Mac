//! The mini player: the same window, made small and kept above other windows unless
//! unpinned. For music it's the floating player ([`super::floating`]); with a video on
//! show it's picture in picture. Ctrl+M or the player bar's button switches.
//!
//! Each keeps its own place and size: the full window goes back to exactly where it was
//! (maximized again if it was), and the mini player reopens where it was last left. Places
//! are kept in physical pixels with the monitor's scale, so they survive moving between
//! monitors with different scaling. Launching always opens the full window: closed in
//! the mini player, the app saves the full window's place for next time.
//!
//! Keeping on top is up to the window manager (Wayland has no way to ask).

use std::time::Duration;

use egui::{Color32, Pos2, Rect, Sense, Ui, Vec2, ViewportCommand, WindowLevel, pos2, vec2};
use serde::{Deserialize, Serialize};

use super::widgets::{self, icon_at, named, paint_cover};
use super::{Action, App, floating, titlebar};
use crate::theme::{self, icon};

// Decisions that are easy to change.

/// The size of the small window that listens for a song (`recognize`).
pub const SIZE: Vec2 = vec2(400.0, 112.0);
/// Kept above other windows until unpinned.
const PINNED_BY_DEFAULT: bool = false;
/// What the strip's × does.
const CLOSE: CloseButton = CloseButton::LikeFullWindow;
/// From the work area's corner, the first time.
const MARGIN: f32 = 16.0;
/// Picture in picture: the mini player for a video, when first opened, and as small and
/// as big as it goes. In between it takes the video's shape (#104).
const VIDEO_SIZE: Vec2 = vec2(480.0, 270.0);
const VIDEO_MIN: Vec2 = vec2(240.0, 135.0);
const VIDEO_MAX: Vec2 = vec2(1280.0, 720.0);

/// How long the window keeps one size before it's put in the video's shape: a resize
/// the app can't follow (Wayland's, done by the desktop) is over by then. Windows keeps
/// the shape as it's dragged instead, as mpv does.
const SNAP_AFTER: f64 = 0.3;

/// The size in the video's shape (`ratio`, width over height) and within `min` and `max`,
/// keeping the width, or with `by_height` the height.
fn in_shape(ratio: f32, size: Vec2, by_height: bool, min: Vec2, max: Vec2) -> Vec2 {
    let lo = min.x.max(min.y * ratio);
    let hi = max.x.min(max.y * ratio).max(lo);
    let w = if by_height { size.y * ratio } else { size.x }.clamp(lo, hi);
    vec2(w, w / ratio)
}

/// Whether a resize from `from` to `to` was mostly of the height, so that's the side to keep.
fn height_led(from: Vec2, to: Vec2) -> bool {
    (to.y - from.y).abs() / from.y.max(1.0) > (to.x - from.x).abs() / from.x.max(1.0)
}

/// The window is being dragged or resized (Windows' own loop for it): not the moment
/// to change its size. Only Windows says.
static MOVING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Picture in picture's shape for Windows, which keeps it while the edges are dragged:
/// the video's width over height, and the size limits, in physical pixels.
#[cfg(windows)]
static SHAPE: std::sync::Mutex<Option<(f32, Vec2, Vec2)>> = std::sync::Mutex::new(None);

/// The mini player is up and kept on top. Windows' Show desktop minimizes even windows
/// kept on top, so the window takes itself back then; only the user's own minimize counts.
static ON_TOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Keep the window above others or not, and say so to the window's own handling.
fn set_level(ctx: &egui::Context, on_top: bool) {
    ON_TOP.store(on_top, std::sync::atomic::Ordering::Relaxed);
    ctx.send_viewport_cmd(ViewportCommand::WindowLevel(if on_top { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal }));
}

/// Keeps picture in picture in the video's shape while it's resized (Windows; elsewhere it
/// takes the shape once the resize is over), and a kept-on-top mini player on top.
#[cfg_attr(not(windows), allow(unused_variables))]
pub fn set_hwnd(hwnd: *mut std::ffi::c_void) {
    let _ = WINDOW.set(hwnd as usize);
    #[cfg(windows)]
    shape::init(hwnd);
}

static WINDOW: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

fn own_window() -> Option<*mut std::ffi::c_void> {
    WINDOW.get().map(|&h| h as *mut std::ffi::c_void)
}

#[cfg(windows)]
mod shape {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetClientRect, GetWindowLongW, GetWindowRect, HWND_TOPMOST, IsIconic, PostMessageW, RegisterWindowMessageW, SC_MINIMIZE, SIZE_MINIMIZED, SW_SHOWNOACTIVATE,
        SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, ShowWindow, WINDOWPOS, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_SIZE, WM_SIZING, WM_SYSCOMMAND, WM_WINDOWPOSCHANGED, WM_WINDOWPOSCHANGING, WMSZ_BOTTOMLEFT,
        WMSZ_BOTTOM, WMSZ_LEFT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT, WS_EX_TOPMOST,
    };
    use windows::core::w;

    /// The user minimized the window (its taskbar button, Win+Down, the window menu), which
    /// Windows asks for first. Show desktop doesn't.
    static ASKED: AtomicBool = AtomicBool::new(false);

    /// Posted to bring the window back (after Show desktop, or onto the top again) once
    /// Windows is done with what it's doing to it.
    fn restore_msg() -> u32 {
        static MSG: OnceLock<u32> = OnceLock::new();
        // SAFETY: a constant, NUL-terminated name.
        *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("rustle mini player restore")) })
    }

    pub fn init(hwnd: *mut std::ffi::c_void) {
        restore_msg();
        // SAFETY: the app's own window, on the thread that made it; the subclass lives as
        // long as the window.
        if !unsafe { SetWindowSubclass(HWND(hwnd), Some(proc), 3, 0) }.as_bool() {
            log::warn!("picture in picture: couldn't subclass the window");
        }
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
        let on_top = super::ON_TOP.load(Ordering::Relaxed);
        match msg {
            // While being dragged to a new size, Windows copies the old picture into the new
            // frame before the app has drawn one: on a left or top edge that picture sits at
            // the wrong corner for a frame. Copy nothing; the next frame is drawn in full.
            WM_WINDOWPOSCHANGING if super::MOVING.load(Ordering::Relaxed) => {
                // SAFETY: for this message, lparam points at the window's proposed position.
                let wp = unsafe { &mut *(lparam.0 as *mut WINDOWPOS) };
                wp.flags |= SWP_NOCOPYBITS;
            }
            WM_ENTERSIZEMOVE => super::MOVING.store(true, Ordering::Relaxed),
            WM_EXITSIZEMOVE => super::MOVING.store(false, Ordering::Relaxed),
            WM_SYSCOMMAND if wparam.0 as u32 & 0xFFF0 == SC_MINIMIZE => ASKED.store(true, Ordering::Relaxed),
            // Minimized without being asked: Show desktop (or minimize all). Back, without
            // taking the keyboard from what the user went to.
            WM_SIZE if wparam.0 as u32 == SIZE_MINIMIZED => {
                if !ASKED.swap(false, Ordering::Relaxed) && on_top {
                    log::info!("mini player: minimized by the system while kept on top, showing it again");
                    // SAFETY: the app's own window.
                    let _ = unsafe { PostMessageW(Some(hwnd), restore_msg(), WPARAM(0), LPARAM(0)) };
                }
            }
            WM_SIZE => {
                ASKED.store(false, Ordering::Relaxed);
                if super::ROUND.load(Ordering::Relaxed) > 0 {
                    super::clip((lparam.0 & 0xFFFF) as i32, ((lparam.0 >> 16) & 0xFFFF) as i32);
                }
            }
            // Taken off the top by something else (the app's own unpin clears `ON_TOP` first):
            // back on top once Windows is done with this change.
            WM_WINDOWPOSCHANGED if on_top && !topmost(hwnd) => {
                log::info!("mini player: taken off the top while kept there, putting it back");
                // SAFETY: the app's own window.
                let _ = unsafe { PostMessageW(Some(hwnd), restore_msg(), WPARAM(0), LPARAM(0)) };
            }
            _ if msg == restore_msg() => {
                if on_top {
                    // SAFETY: the app's own window, on its thread.
                    unsafe {
                        if IsIconic(hwnd).as_bool() {
                            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        }
                        if !topmost(hwnd) {
                            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                        }
                    }
                }
                return LRESULT(0);
            }
            _ => {}
        }
        // SAFETY: the window's own message, passed on as it came.
        let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        // The window is being stretched and the app knows its new size: draw that frame now,
        // before the system shows the new frame, rather than when the message loop gets to
        // it. Otherwise the content trails the edge by a frame or more.
        if msg == WM_SIZE && wparam.0 as u32 != SIZE_MINIMIZED && super::MOVING.load(Ordering::Relaxed) {
            use windows::Win32::Graphics::Gdi::{RDW_INTERNALPAINT, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow};
            // SAFETY: the app's own window, on its UI thread.
            let _ = unsafe { RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_INTERNALPAINT | RDW_UPDATENOW) };
        }
        let shape = *super::SHAPE.lock().unwrap();
        let Some((ratio, min, max)) = shape.filter(|_| msg == WM_SIZING) else { return result };
        let (mut outer, mut inner) = (RECT::default(), RECT::default());
        // SAFETY: the app's own window; the rectangles are ours.
        if unsafe { GetWindowRect(hwnd, &mut outer).is_err() || GetClientRect(hwnd, &mut inner).is_err() } {
            return result;
        }
        // The frame around the inside, which the dragged rectangle includes.
        let fx = (outer.right - outer.left) - (inner.right - inner.left);
        let fy = (outer.bottom - outer.top) - (inner.bottom - inner.top);
        // SAFETY: for WM_SIZING, lparam points at the window's proposed rectangle.
        let r = unsafe { &mut *(lparam.0 as *mut RECT) };
        let edge = wparam.0 as u32;
        let size = egui::vec2((r.right - r.left - fx) as f32, (r.bottom - r.top - fy) as f32);
        // Like mpv: the top or bottom edge sets the height, any other the width.
        let fit = super::in_shape(ratio, size, edge == WMSZ_TOP || edge == WMSZ_BOTTOM, min, max);
        let (w, h) = (fit.x.round() as i32 + fx, fit.y.round() as i32 + fy);
        // The edges across from the one dragged stay put.
        if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
            r.left = r.right - w;
        } else {
            r.right = r.left + w;
        }
        if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
            r.top = r.bottom - h;
        } else {
            r.bottom = r.top + h;
        }
        LRESULT(1)
    }

    fn topmost(hwnd: HWND) -> bool {
        // SAFETY: a plain query on the app's own window.
        let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) };
        ex as u32 & WS_EX_TOPMOST.0 != 0
    }
}

/// The mini player is the video (picture in picture): a video was on show when it opened.
static VIDEO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The mini player up, or last up, is the video.
pub fn video_active() -> bool {
    VIDEO.load(std::sync::atomic::Ordering::Relaxed)
}

/// This run's window can be see-through, which smooths the floating player's corners.
/// Only OpenGL's can be.
pub fn init_floating(renderer: crate::renderer::Renderer) -> bool {
    renderer == crate::renderer::Renderer::OpenGl
}

/// The floating player's corner radius in pixels while it's up (0: the window is whole).
static ROUND: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Clip the window, `w` by `h` pixels, to the floating player's rounded corners, or leave it
/// whole. Windows draws no frame or shadow around a clipped window.
fn clip(w: i32, h: i32) {
    let r = ROUND.load(std::sync::atomic::Ordering::Relaxed);
    // While being resized the player is a part of a larger window.
    let (left, top, right, bottom) = super::live::region().unwrap_or((0, 0, w, h));
    // Mid-resize the app redraws the whole window itself; having Windows repaint it for the
    // new shape as well made it flicker.
    crate::fullscreen::set_window_shape((r > 0).then_some((left, top, right, bottom, 2 * r)), !MOVING.load(std::sync::atomic::Ordering::Relaxed));
}

const VIDEO_KEY: &str = "mini_video_window";
const FLOAT_KEY: &str = "mini_float_window";

/// The mini player's size when first opened.
fn mini_size() -> Vec2 {
    if video_active() { VIDEO_SIZE } else { floating::SIZE }
}

/// As small and as big as it goes.
fn size_limits() -> (Vec2, Vec2) {
    if video_active() { (VIDEO_MIN, VIDEO_MAX) } else { (floating::MIN, floating::MAX) }
}

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq)]
enum CloseButton {
    /// What the full window's × does: quit, or hide to the tray with "Close to tray".
    LikeFullWindow,
    /// Back to the full window (the expand button's job too).
    Expand,
}

/// Where a window was: its outer corner in physical pixels, its inner size in points,
/// and the monitor's scale and the app's zoom then (points are that big).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub scale: f32,
    #[serde(default = "unzoomed")]
    pub zoom: f32,
}

fn unzoomed() -> f32 {
    1.0
}

impl Place {
    /// The window's place now, once the platform has said. Wayland never tells apps
    /// where their windows are (nor lets them move them): there only the size counts.
    fn current(ctx: &egui::Context) -> Option<Place> {
        let ppp = ctx.pixels_per_point();
        let size = ctx.content_rect().size();
        let zoom = ctx.zoom_factor();
        // On its stage the window is the screen, and the player a part of it.
        let card = super::live::card();
        ctx.input(|i| {
            let vp = i.viewport();
            let pos = card.map_or_else(|| vp.outer_rect.map_or(Pos2::ZERO, |r| r.min * ppp), |c| c.min);
            Some(Place { x: pos.x, y: pos.y, w: size.x, h: size.y, scale: vp.native_pixels_per_point?, zoom })
        })
    }

    fn size(&self) -> Vec2 {
        vec2(self.w, self.h)
    }

    /// Its size in points at the app's zoom now (it may have changed since).
    fn size_at(&self, zoom: f32) -> Vec2 {
        self.size() * (self.zoom / zoom)
    }

    /// The outer rectangle in physical pixels, given the frame around the inside (points).
    fn rect_px(&self, frame: Vec2) -> Rect {
        Rect::from_min_size(pos2(self.x, self.y), (self.size() + frame) * self.scale * self.zoom)
    }

    /// eframe's saved-window format, so a launch after closing in the mini player opens
    /// the full window where it was.
    fn eframe_window(&self, maximized: bool) -> String {
        format!(
            "(normal_geometry:(outer_position_pixels:Some((x:{:?},y:{:?})),scale_factor:{:?},inner_size_points:(x:{:?},y:{:?})),fullscreen:false,maximized:{maximized})",
            self.x, self.y, self.scale, self.w, self.h
        )
    }
}

/// The strip's first place: the bottom right of `area` (physical pixels), clear of its
/// edges, for a window with `frame` (points) around its inside. A point is `scale`
/// times `zoom` pixels.
fn corner_place(area: Rect, frame: Vec2, scale: f32, zoom: f32) -> Place {
    let size = mini_size();
    let outer = (size + frame) * scale * zoom;
    let p = area.max - outer - Vec2::splat(MARGIN * scale);
    let p = p.max(area.min);
    Place { x: p.x.round(), y: p.y.round(), w: size.x, h: size.y, scale, zoom }
}

/// A window `size` (points) in the middle of `area` (physical pixels), kept inside it.
fn centered(area: Rect, size: Vec2, frame: Vec2, scale: f32, zoom: f32) -> Place {
    let outer = (size + frame) * scale * zoom;
    let p = (area.center() - outer / 2.0).max(area.min);
    Place { x: p.x.round(), y: p.y.round(), w: size.x, h: size.y, scale, zoom }
}

/// What the app can ask about the monitors (the system's; made up in tests).
#[derive(Clone, Copy)]
struct Screens {
    /// Whether some of a rectangle (physical pixels) is on a connected monitor.
    on_a_monitor: fn(Rect) -> bool,
    /// The window's monitor less the taskbar, in physical pixels.
    work_area: fn() -> Option<Rect>,
}

const SYSTEM: Screens = Screens { on_a_monitor: crate::fullscreen::on_a_monitor, work_area: crate::fullscreen::work_area };

/// A remembered size, within the limits (they may have changed since).
fn clamp_size(p: Place) -> Place {
    let (min, max) = size_limits();
    Place { w: p.w.clamp(min.x, max.x), h: p.h.clamp(min.y, max.y), ..p }
}

/// A switch moves the window as maximize does (`winanim`): the page fades into a plain
/// colour, the plain window glides to its new place, and the new page fades in. So nothing
/// is ever shown stretched, cut off or a frame behind. Seconds for each part.
const COVER_SECS: f64 = 0.09;
const GLIDE_SECS: f64 = 0.22;
const FADE_IN_SECS: f64 = 0.2;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// The old page fading out.
    Cover,
    /// The plain window on its way: from this corner (pixels) and size (points) to there,
    /// then maximized if it's to be.
    Glide { from: Pos2, size: Vec2, to: Place, maximize: bool, mini: bool },
    /// Waiting for a maximized full window to come down, so its normal place is known.
    Unmaximize,
    /// Move and resize now.
    Resize,
    /// Moved onto a monitor with another scale: size it once the window has that scale.
    Rescale(Place),
    /// Waiting for the window to reach its new size (None: to be maximized) before the
    /// new layout shows.
    Settle(Option<Vec2>),
}

struct Switch {
    to_mini: bool,
    step: Step,
    since: f64,
    /// The window's size when it began.
    from: Vec2,
}

/// What to draw this frame.
#[derive(Clone, Copy, PartialEq)]
pub enum Layout {
    Full,
    Mini,
    /// Just a plain colour: mid-switch, the window on its way to the new layout's size.
    Blank,
}

pub struct Mini {
    /// The strip is showing.
    on: bool,
    pub pinned: bool,
    /// The floating player's last place.
    place: Option<Place>,
    /// Picture in picture's.
    video_place: Option<Place>,
    /// The full window's, from before it shrank, and whether it was maximized.
    full: Option<(Place, bool)>,
    was_maximized: bool,
    switch: Option<Switch>,
    /// A switch asked for, started once the window is ready.
    wanted: Option<bool>,
    /// When the current layout appeared, for its fade-in.
    shown_at: f64,
    /// The scale the size limits were last sent at: winit keeps them in pixels.
    limits_scale: Option<f32>,
    screens: Screens,
    /// The full window's normal place after coming back maximized, until it's restored down.
    restored_max: Option<Place>,
    /// The shown video's width over height, while picture in picture has one.
    pub video_shape: Option<f32>,
    /// Picture in picture's last size in the video's shape, to tell which side a resize changed.
    shaped: Option<Vec2>,
    /// The window's size, and since when it's had it.
    sized: Option<(Vec2, f64)>,
    /// A size the video's shape was asked for from, so a desktop that says no isn't asked again.
    asked_from: Option<Vec2>,
}

impl Mini {
    pub fn load(get: impl Fn(&str) -> Option<String>) -> Self {
        Mini {
            on: false,
            pinned: get("mini_on_top").map_or(PINNED_BY_DEFAULT, |v| v == "1"),
            place: get(FLOAT_KEY).and_then(|v| serde_json::from_str::<Place>(&v).ok()).map(|p| {
                let (min, max) = (floating::MIN, floating::MAX);
                Place { w: p.w.clamp(min.x, max.x), h: p.h.clamp(min.y, max.y), ..p }
            }),
            video_place: get(VIDEO_KEY).and_then(|v| serde_json::from_str::<Place>(&v).ok()),
            full: None,
            was_maximized: false,
            switch: None,
            wanted: None,
            shown_at: f64::NEG_INFINITY,
            limits_scale: None,
            screens: SYSTEM,
            restored_max: None,
            video_shape: None,
            shaped: None,
            sized: None,
            asked_from: None,
        }
    }

    /// Picture in picture takes the video's shape: Windows keeps it while an edge is
    /// dragged, and any other resize gets it once it's over (keeping the side changed),
    /// as does a video of another shape coming on.
    fn keep_shape(&mut self, ctx: &egui::Context, now: f64, still: bool) {
        let ratio = self.video_shape.filter(|_| still && self.showing() && video_active() && self.switch.is_none());
        #[cfg(windows)]
        {
            let px = ctx.pixels_per_point();
            *SHAPE.lock().unwrap() = ratio.map(|r| (r, VIDEO_MIN * px, VIDEO_MAX * px));
        }
        let Some(ratio) = ratio else {
            if !self.showing() {
                self.video_shape = None;
            }
            (self.shaped, self.sized, self.asked_from) = (None, None, None);
            return;
        };
        let size = ctx.content_rect().size();
        if (size.x / ratio - size.y).abs() < 1.5 {
            (self.shaped, self.asked_from) = (Some(size), None);
            return;
        }
        let since = match self.sized {
            Some((s, since)) if (s - size).length() < 0.5 => since,
            _ => {
                self.sized = Some((size, now));
                now
            }
        };
        if self.asked_from.is_some_and(|a| (a - size).length() < 0.5) {
            return;
        }
        // Still being dragged: not yet. (The app may not see the button let go after a
        // resize the system did, so the pointer can't say.)
        if MOVING.load(std::sync::atomic::Ordering::Relaxed) {
            self.sized = Some((size, now));
            ctx.request_repaint_after(Duration::from_millis(50));
            return;
        }
        let wait = SNAP_AFTER - (now - since);
        if wait > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f64(wait.max(0.05)));
            return;
        }
        let by_height = self.shaped.is_some_and(|from| height_led(from, size));
        let target = in_shape(ratio, size, by_height, VIDEO_MIN, VIDEO_MAX);
        log::debug!("picture in picture: {size:?} to the video's shape, {target:?}");
        self.asked_from = Some(size);
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(target));
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        storage.set_string("mini_on_top", if self.pinned { "1" } else { "0" }.into());
        for (key, place) in [(FLOAT_KEY, &self.place), (VIDEO_KEY, &self.video_place)] {
            if let Some(p) = place {
                storage.set_string(key, serde_json::to_string(p).unwrap_or_default());
            }
        }
    }

    /// Ask for the strip (true) or the full window; started by [`Mini::take_request`].
    pub fn request(&mut self, on: bool) {
        self.wanted = Some(on);
    }

    /// The switch to start now, if any (not while one runs).
    pub fn take_request(&mut self) -> Option<bool> {
        if self.switch.is_some() {
            return None;
        }
        self.wanted.take()
    }

    /// Where it's headed once queued switches are done: what Ctrl+M flips.
    pub fn target(&self) -> bool {
        self.wanted.unwrap_or_else(|| self.active())
    }

    /// The strip is showing or on its way.
    pub fn active(&self) -> bool {
        self.switch.as_ref().map_or(self.on, |s| s.to_mini)
    }

    /// The strip is showing, or the window is switching either way: the full window's
    /// pages and now playing aren't up.
    pub fn busy(&self) -> bool {
        self.on || self.switch.is_some()
    }

    /// The strip is showing (not mid-switch).
    pub fn showing(&self) -> bool {
        self.on && self.switch.is_none()
    }

    /// The floating player is up, on the way back included (it's drawn until the window
    /// starts changing size): the window around its corners is see-through.
    pub fn floating_showing(&self) -> bool {
        !video_active() && self.on
    }

    /// Round the floating player's corners while it's up; whole again otherwise.
    fn set_round(&mut self, ctx: &egui::Context, on: bool) {
        let ppp = ctx.pixels_per_point();
        let r = if on { ((floating::RADIUS + 1.0) * ppp).round() as i32 } else { 0 };
        let prev = ROUND.swap(r, std::sync::atomic::Ordering::Relaxed);
        if prev != r {
            let size = ctx.content_rect().size() * ppp;
            clip(size.x.round() as i32, size.y.round() as i32);
            #[cfg(target_os = "macos")]
            if (prev > 0) != (r > 0) {
                ctx.send_viewport_cmd(ViewportCommand::Decorations(r == 0));
            }
        }
    }

    /// Before the frame is laid out: the floating player on its stage (see `live`), any
    /// drag of it moved on, and the frame laid out where it is in the window.
    pub fn live_resize(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let Some(hwnd) = own_window() else { return };
        let ppp = ctx.pixels_per_point();
        // It leaves the stage once the page has faded out on the way back, before the
        // window is moved to the full one's place.
        let stay = self.on && !video_active() && self.switch.as_ref().is_none_or(|s| s.step == Step::Cover);
        let enter = stay && self.switch.is_none() && ctx.input(|i| i.viewport().minimized != Some(true) && i.viewport().maximized != Some(true));
        let radius = ROUND.load(std::sync::atomic::Ordering::Relaxed);
        if let Some(r) = super::live::step(hwnd, enter, stay, floating::MIN * ppp, floating::MAX * ppp, radius) {
            raw.screen_rect = Some(egui::Rect::from_min_max((r.min.to_vec2() / ppp).to_pos2(), (r.max.to_vec2() / ppp).to_pos2()));
        }
        if super::live::active() {
            ctx.request_repaint();
        }
    }
    /// This mini player's last place.
    fn place(&self) -> Option<Place> {
        if video_active() { self.video_place } else { self.place }
    }

    fn set_place(&mut self, p: Place) {
        if video_active() {
            self.video_place = Some(clamp_size(p));
        } else {
            self.place = Some(p);
        }
    }

    /// The old layout stays until it has faded out and the window starts to change.
    pub fn layout(&self, ctx: &egui::Context) -> Layout {
        match &self.switch {
            Some(sw) if !matches!(sw.step, Step::Cover | Step::Unmaximize | Step::Resize) || (ctx.content_rect().size() - sw.from).length() > 1.0 => Layout::Blank,
            _ if self.on => Layout::Mini,
            _ => Layout::Full,
        }
    }

    /// The full window's place in eframe's format, while eframe's own would be wrong: with
    /// the strip up or on its way back (eframe's is the strip's), and while the full window
    /// is still maximized after it (eframe took the strip's as its normal size).
    pub fn full_window(&self) -> Option<String> {
        if self.active() || self.switch.is_some() {
            return self.full.map(|(p, max)| p.eframe_window(max));
        }
        self.restored_max.map(|p| p.eframe_window(true))
    }

    /// Which way a switch under way is going.
    pub fn switching(&self) -> Option<bool> {
        self.switch.as_ref().map(|s| s.to_mini)
    }

    /// The old page fading into `base` before the window moves.
    pub fn fade_out(&self, ctx: &egui::Context, now: f64, base: Color32) {
        let Some(sw) = &self.switch else { return };
        let t = match sw.step {
            Step::Cover => ((now - sw.since) / COVER_SECS).clamp(0.0, 1.0) as f32,
            Step::Unmaximize | Step::Resize => 1.0,
            _ => return,
        };
        let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("mini-fade"));
        ctx.layer_painter(layer).rect_filled(ctx.content_rect().expand(2.0), 0.0, base.gamma_multiply(t));
    }

    /// The new layout fades in from `base` (the background's own colour): drawn over
    /// everything, since pages and popups paint on layers of their own.
    pub fn fade_in(&self, ctx: &egui::Context, now: f64, base: Color32) {
        let t = ((now - self.shown_at) / FADE_IN_SECS).clamp(0.0, 1.0) as f32;
        if t >= 1.0 {
            return;
        }
        ctx.request_repaint();
        let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("mini-fade"));
        ctx.layer_painter(layer).rect_filled(ctx.content_rect(), 0.0, base.gamma_multiply(1.0 - theme::ease_out(t)));
    }

    /// Switch to the strip or back. The full window leaves full screen first (the caller's).
    /// `video`: going to the mini player with a video on show, which it then plays.
    pub fn toggle(&mut self, ctx: &egui::Context, now: f64, video: bool) {
        if self.switch.is_some() {
            return;
        }
        let to_mini = !self.on;
        if to_mini {
            VIDEO.store(video, std::sync::atomic::Ordering::Relaxed);
        }
        // The window's title follows (`App::sync_title`).
        if to_mini {
            self.was_maximized = ctx.input(|i| i.viewport().maximized == Some(true));
        }
        // Reduced motion: straight there.
        let step = if theme::motion() > 0.0 { Step::Cover } else { self.begin(ctx, to_mini) };
        self.switch = Some(Switch { to_mini, step, since: now, from: ctx.content_rect().size() });
        ctx.request_repaint();
    }

    /// The first step once the old page is out of sight.
    fn begin(&mut self, ctx: &egui::Context, to_mini: bool) -> Step {
        if to_mini && self.was_maximized {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
            Step::Unmaximize
        } else {
            Step::Resize
        }
    }

    pub fn set_pinned(&mut self, ctx: &egui::Context, on: bool) {
        self.pinned = on;
        if self.active() {
            set_level(ctx, on);
        }
    }

    /// Once a frame: drive a switch, note the strip's place, keep the size limits right.
    pub fn tick(&mut self, ctx: &egui::Context, now: f64) {
        let scale = ctx.input(|i| i.viewport().native_pixels_per_point);
        // winit keeps the limits in pixels: again after a move to another scale or a zoom.
        if self.limits_scale.is_some_and(|s| s != ctx.pixels_per_point()) && self.switch.is_none() {
            self.limits(ctx, self.on);
        }
        if self.restored_max.is_some() && self.switch.is_none() && ctx.input(|i| i.viewport().maximized == Some(false)) {
            self.restored_max = None;
        }
        let (minimized, maximized) = ctx.input(|i| (i.viewport().minimized == Some(true), i.viewport().maximized == Some(true)));
        // On the stage the corners are what keeps the rest of the window out of sight.
        let rounded = !video_active() && (super::live::card().is_some() || self.showing() && !minimized);
        self.set_round(ctx, rounded);
        // Win+Up or a drag onto the screen's top edge: the mini player isn't maximized.
        if self.showing() && maximized && !minimized {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
        }
        // Minimized, the platform says no place (and the strip's isn't one maximized).
        if self.showing()
            && !minimized
            && !maximized
            && !super::live::active()
            && let Some(p) = Place::current(ctx).filter(|p| p.w >= size_limits().0.x - 1.0)
        {
            self.set_place(clamp_size(p));
        }
        self.keep_shape(ctx, now, !minimized && !maximized);
        let Some(sw) = &mut self.switch else { return };
        super::pace::smooth(&ctx, 16);
        let waited = now - sw.since;
        let to_mini = sw.to_mini;
        let next = match sw.step {
            Step::Cover => (waited >= COVER_SECS).then(|| self.begin(ctx, to_mini)),
            Step::Glide { from, size, to, maximize, mini } => {
                ctx.request_repaint();
                let t = (waited / GLIDE_SECS).min(1.0) as f32;
                let e = if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 };
                let ppp = ctx.pixels_per_point();
                let at = from + (pos2(to.x, to.y) - from) * e;
                let end = to.size_at(ctx.zoom_factor());
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(at.x.round(), at.y.round()) / ppp));
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size + (end - size) * e));
                (t >= 1.0).then(|| {
                    self.limits(ctx, mini);
                    if maximize {
                        ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
                        Step::Settle(None)
                    } else {
                        ctx.send_viewport_cmd(ViewportCommand::InnerSize(end));
                        Step::Settle(Some(end))
                    }
                })
            }
            Step::Unmaximize => {
                let down = ctx.input(|i| i.viewport().maximized != Some(true));
                // Its normal place, at once: closing before the next step still saves it.
                if down {
                    self.full = Place::current(ctx).map(|p| (p, true));
                }
                (down || waited > 0.5).then_some(Step::Resize)
            }
            Step::Resize => Some(self.resize(ctx, to_mini)),
            Step::Rescale(target) => (scale.is_some_and(|s| (s - target.scale).abs() < 0.01) || waited > 0.6).then(|| {
                self.limits(ctx, to_mini);
                let size = target.size_at(ctx.zoom_factor());
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
                Step::Settle(Some(size))
            }),
            Step::Settle(size) => {
                let done = match size {
                    Some(size) => (ctx.content_rect().size() - size).length() < 2.0,
                    None => ctx.input(|i| i.viewport().maximized == Some(true)),
                };
                if done || waited > 0.4 {
                    log::info!("{}: {:?}{}", if to_mini { "mini player" } else { "full window" }, Place::current(ctx), if done { "" } else { " (timed out)" });
                    self.on = to_mini;
                    if !to_mini {
                        self.restored_max = self.full.take().filter(|(_, max)| *max).map(|(p, _)| p);
                    }
                    self.switch = None;
                    self.shown_at = now;
                    return;
                }
                None
            }
        };
        if let (Some(step), Some(sw)) = (next, &mut self.switch) {
            sw.step = step;
            sw.since = now;
        }
    }

    /// Whether a place is (at least partly) on a connected monitor. Test runs live off-screen.
    fn visible(&self, p: Place, frame: Vec2) -> bool {
        // Its top middle, where it can be grabbed: a sliver on screen isn't enough.
        let r = p.rect_px(frame);
        let grip = Rect::from_center_size(pos2(r.center().x, r.top() + 12.0 * p.scale), vec2(r.width().min(120.0 * p.scale), 16.0 * p.scale));
        std::env::var_os("YTM_BACKGROUND").is_some() || (self.screens.on_a_monitor)(grip)
    }

    /// Move and size the window for the new mode; the step to wait in after.
    fn resize(&mut self, ctx: &egui::Context, to_mini: bool) -> Step {
        let now_place = Place::current(ctx);
        let frame = ctx.input(|i| {
            let vp = i.viewport();
            vp.outer_rect.zip(vp.inner_rect).map_or(Vec2::ZERO, |(o, i)| o.size() - i.size())
        });
        self.set_round(ctx, false);
        if to_mini {
            let hidden = std::env::var_os("YTM_BACKGROUND").is_some();
            self.full = now_place.map(|p| (if hidden { Place { x: -5000.0, y: 0.0, ..p } } else { p }, self.was_maximized));
            let target = match (self.place(), now_place) {
                // Test runs stay off-screen, where they are; YTM_MINI_W tries other widths.
                (_, Some(here)) if std::env::var_os("YTM_BACKGROUND").is_some() => {
                    let w = std::env::var("YTM_MINI_W").ok().and_then(|w| w.parse().ok()).unwrap_or(mini_size().x);
                    let h = std::env::var("YTM_MINI_H").ok().and_then(|h| h.parse().ok()).unwrap_or(mini_size().y);
                    // Off-screen even if something put the window back on.
                    clamp_size(Place { x: -5000.0, y: 0.0, w, h, ..here })
                }
                (Some(p), _) if self.visible(p, frame) => p,
                (_, here) => {
                    let scale = here.map_or(1.0, |h| h.scale);
                    // Not Windows: the bottom right of the full window, where the player bar was.
                    let area = (self.screens.work_area)()
                        .or_else(|| here.map(|h| h.rect_px(frame)))
                        .unwrap_or(Rect::from_min_size(Pos2::ZERO, SIZE * scale));
                    corner_place(area, frame, scale, ctx.zoom_factor())
                }
            };
            set_level(ctx, self.pinned);
            self.go(ctx, target, false, true)
        } else {
            if let Some(p) = now_place {
                self.set_place(clamp_size(p));
            }
            set_level(ctx, false);
            // Kept until the window has settled: a save meanwhile still writes it.
            match self.full {
                Some((p, max)) if self.visible(p, frame) => self.go(ctx, p, max, false),
                // Its monitor is gone: its size, in the middle of the strip's monitor.
                full => {
                    let zoom = ctx.zoom_factor();
                    let size = full.map_or(Vec2::from(crate::DEFAULT_SIZE), |(p, _)| p.size_at(zoom));
                    let max = full.is_some_and(|(_, max)| max);
                    match ((self.screens.work_area)(), now_place) {
                        (Some(area), Some(here)) => {
                            // Its new place is the one to save (and restore down to).
                            let target = centered(area, size, frame, here.scale, zoom);
                            self.full = Some((target, max));
                            self.go(ctx, target, max, false)
                        }
                        _ => {
                            self.limits(ctx, false);
                            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
                            Step::Settle(Some(size))
                        }
                    }
                }
            }
        }
    }

    /// Move first, then the limits (changing them can resize the window at once, which
    /// could carry it onto another monitor before the move), then the size.
    fn go(&mut self, ctx: &egui::Context, target: Place, maximize: bool, mini: bool) -> Step {
        let ppp = ctx.pixels_per_point();
        // On the same monitor scale, glide there. To be maximized, glide to fill the work
        // area first.
        let here = Place::current(ctx).filter(|h| (h.scale - target.scale).abs() < 0.01);
        let to = match (maximize, (self.screens.work_area)()) {
            (false, _) => Some(target),
            (true, Some(area)) => Some(Place { x: area.min.x, y: area.min.y, w: area.width() / ppp, h: area.height() / ppp, zoom: ctx.zoom_factor(), ..target }),
            (true, None) => None,
        };
        if theme::motion() > 0.0
            && let (Some(here), Some(to)) = (here, to)
        {
            // Nothing holds the size back on the way; the mode's limits come at the end.
            ctx.send_viewport_cmd(ViewportCommand::MaxInnerSize(Vec2::INFINITY));
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(Vec2::splat(100.0)));
            return Step::Glide { from: pos2(here.x, here.y), size: here.size(), to, maximize, mini };
        }
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(target.x, target.y) / ppp));
        self.limits(ctx, mini);
        let scale = ctx.input(|i| i.viewport().native_pixels_per_point);
        if scale.is_some_and(|s| (s - target.scale).abs() >= 0.01) && !maximize {
            // Points mean another size there: wait for the move to land.
            return Step::Rescale(target);
        }
        let size = target.size_at(ctx.zoom_factor());
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
        if maximize {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
            return Step::Settle(None);
        }
        Step::Settle(Some(size))
    }

    /// The window's size limits for a mode. Shrinking sets them first, so the full
    /// window's minimum doesn't hold the strip up.
    fn limits(&mut self, ctx: &egui::Context, mini: bool) {
        if mini {
            let (min, max) = size_limits();
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(min));
            // The floating player's window grows to its stage (see `live`), which keeps
            // the player itself within its sizes.
            ctx.send_viewport_cmd(ViewportCommand::MaxInnerSize(if video_active() { max } else { Vec2::INFINITY }));
        } else {
            ctx.send_viewport_cmd(ViewportCommand::MaxInnerSize(Vec2::INFINITY));
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(Vec2::from(crate::MIN_SIZE)));
        }
        self.limits_scale = Some(ctx.pixels_per_point());
    }
}

/// What's on the play button, `k` times its usual size: play, pause or a spinner.
fn play_glyph(app: &App, ui: &Ui, c: Pos2, k: f32, glyph: Color32, now: f64) {
    let morph = theme::anim_bool(ui.ctx(), "mini-play-morph", app.playing() || app.buffering, 0.18);
    if app.buffering {
        let a = now as f32 * 6.0;
        let pts = (0..20).map(|i| c + vec2((a + i as f32 * 0.22).cos(), (a + i as f32 * 0.22).sin()) * 7.0 * k).collect();
        ui.painter().add(egui::Shape::Path(egui::epaint::PathShape::line(pts, egui::epaint::PathStroke::new(2.0, glyph))));
        super::pace::smooth(ui.ctx(), 33);
    } else if morph > 0.5 {
        widgets::pause_bars(ui, c, 6.5 * k * (2.0 * morph - 1.0).max(0.4), glyph);
    } else {
        widgets::play_triangle(ui, c + vec2(1.2 * k, 0.0), 7.0 * k * (1.0 - 2.0 * morph).max(0.4), glyph);
    }
}

/// A critically damped spring towards `target`, reached in about `secs`: it starts and
/// lands softly, never overshoots, and turns round smoothly if the target changes on
/// the way. Zero seconds puts it there at once.
pub(super) fn spring(ctx: &egui::Context, id: egui::Id, target: f32, secs: f32) -> f32 {
    let secs = secs * theme::speed() * theme::motion();
    let (mut x, mut v) = ctx.data(|d| d.get_temp::<(f32, f32)>(id)).unwrap_or((target, 0.0));
    if secs <= 0.0 {
        (x, v) = (target, 0.0);
    } else if x != target || v != 0.0 {
        let dt = ctx.input(|i| i.stable_dt).min(0.05);
        (x, v) = spring_step(x, v, target, 6.6 / secs, dt);
        if (x - target).abs() < 0.001 && v.abs() < 0.02 {
            (x, v) = (target, 0.0);
        }
        ctx.request_repaint();
    }
    ctx.data_mut(|d| d.insert_temp(id, (x, v)));
    x
}

/// The spring `dt` later, worked out exactly, so a long frame can't make it jump past.
fn spring_step(x: f32, v: f32, target: f32, rate: f32, dt: f32) -> (f32, f32) {
    let a = x - target;
    let b = v + rate * a;
    let decay = (-rate * dt).exp();
    (target + (a + b * dt) * decay, (b - rate * (a + b * dt)) * decay)
}

/// Mute, keeping the volume to go back to, or go back to it.
pub(super) fn toggle_mute(app: &mut App, ui: &Ui) {
    let vol = app.audio.volume();
    let stash = super::shell::unmute_id();
    if vol > 0.0 {
        ui.data_mut(|d| d.insert_temp(stash, vol));
        app.audio.set_volume(0.0);
    } else {
        app.audio.set_volume(ui.data(|d| d.get_temp::<f32>(stash)).unwrap_or(0.6));
    }
}

/// Picture in picture: the video filling the window (its cover for a song that plays
/// after it). Pointed at, previous / play / next over it, pin, the full window and close
/// at the top right, and a seek line. Drag to move, double-click for the full window.
pub fn video_pip(app: &mut App, ui: &mut Ui, now: f64) {
    let ctx = ui.ctx().clone();
    let r = ctx.content_rect();
    if titlebar::drag_strip(ui, r, "pip").double_clicked() {
        app.actions.push(Action::Mini(false));
    }
    ui.painter().rect_filled(r, 0.0, Color32::BLACK);
    let track = app.current().cloned();
    let video = app.shown_video().cloned();
    let frame = video.as_ref().and_then(|t| super::nowplaying::video_frame(app, &ctx, t));
    // The window takes its shape (see `keep_shape`); a song without a video leaves it be.
    app.mini.video_shape = frame.as_ref().map(|tex| tex.size_vec2()).filter(|s| s.x > 0.0 && s.y > 0.0).map(|s| s.x / s.y);
    match (&frame, &video, &track) {
        (Some(tex), _, _) => {
            let size = tex.size_vec2();
            let fit = size * (r.width() / size.x).min(r.height() / size.y);
            egui::Image::from_texture((tex.id(), fit)).paint_at(ui, Rect::from_center_size(r.center(), fit));
        }
        (None, Some(v), _) => {
            let fit = vec2(16.0, 9.0) * (r.width() / 16.0).min(r.height() / 9.0);
            super::nowplaying::video_placeholder(ui, Rect::from_center_size(r.center(), fit), v, 0.0);
        }
        (None, None, Some(t)) => paint_cover(ui, Rect::from_center_size(r.center(), Vec2::splat(r.height() - 24.0)), &t.thumbs, theme::thumb_radius() + 2.0, 1.0),
        (None, None, None) => icon_at(ui, r.center(), icon::MUSIC, 32.0, theme::text_faint()),
    }

    // The controls, while pointed at (or one has the keyboard).
    let keys = ["prev", "play", "next", "pin", "full", "close"];
    let btn_id = |key: &str| egui::Id::unique(("pip-btn", key));
    let focused = ctx.memory(|m| m.focused()).is_some_and(|f| keys.iter().any(|k| btn_id(k) == f));
    let over = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| r.contains(p));
    let reveal = theme::anim_bool(&ctx, "pip-controls", over || focused, 0.15);
    if reveal <= 0.0 {
        return;
    }
    ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha((110.0 * reveal) as u8));
    let enabled = track.is_some();
    let btn = |ui: &mut Ui, c: Pos2, side: f32, key: &str, name: &str| -> egui::Response {
        let b = Rect::from_center_size(c, Vec2::splat(side));
        let resp = named(ui.interact(b, btn_id(key), Sense::click()), name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
        if h > 0.0 {
            ui.painter().circle_filled(c, side / 2.0, Color32::WHITE.gamma_multiply(0.16 * h * reveal));
        }
        if resp.has_focus() {
            ui.painter().circle_stroke(c, side / 2.0 - 1.0, egui::Stroke::new(1.5, Color32::WHITE));
        }
        resp
    };
    // Not while still fading in: a quick click there was meant for the window.
    let live = |resp: &egui::Response| resp.clicked() && (reveal > 0.5 || resp.has_focus());
    let white = Color32::WHITE.gamma_multiply(reveal);

    // Previous, play, next, in the middle.
    let c = r.center();
    let gap = (r.width() * 0.16).clamp(48.0, 84.0);
    let prev = btn(ui, c - vec2(gap, 0.0), 44.0, "prev", crate::tr!("ui-previous"));
    icon_at(ui, c - vec2(gap, 0.0), icon::SKIP_BACK, 22.0, white);
    let skip = super::seek_wheel::skip_or_wind(app, ui.ctx(), &prev, true);
    if skip && (reveal > 0.5 || prev.has_focus()) && enabled {
        app.prev();
    }
    let next = btn(ui, c + vec2(gap, 0.0), 44.0, "next", crate::tr!("ui-next"));
    icon_at(ui, c + vec2(gap, 0.0), icon::SKIP_FORWARD, 22.0, white);
    let skip = super::seek_wheel::skip_or_wind(app, ui.ctx(), &next, false);
    if skip && (reveal > 0.5 || next.has_focus()) && enabled {
        app.next();
    }
    let play = btn(ui, c, 56.0, "play", if app.playing() { crate::tr!("ui-pause") } else { crate::tr!("ui-play") });
    ui.painter().circle_filled(c, 26.0, white);
    play_glyph(app, ui, c, 1.3, Color32::BLACK.gamma_multiply(reveal), now);
    if live(&play) && enabled {
        app.toggle();
    }

    // Top right: close (with no system frame to have one), the full window, pin.
    let mut x = r.right() - 22.0;
    let mut corner = |ui: &mut Ui, glyph: char, key: &str, name: &str| -> bool {
        let resp = btn(ui, pos2(x, r.top() + 22.0), 32.0, key, name);
        icon_at(ui, pos2(x, r.top() + 22.0), glyph, 16.0, white);
        x -= 36.0;
        live(&resp)
    };
    if titlebar::custom() && corner(ui, icon::X, "close", crate::tr!("ui-close")) {
        close_window(app, &ctx);
    }
    let full_key = if cfg!(target_os = "macos") { "⌘M" } else { "Ctrl+M" };
    if corner(ui, icon::MAXIMIZE_2, "full", &crate::tr!("player-with-shortcut", action = crate::tr!("player-full-window"), key = full_key)) {
        app.actions.push(Action::Mini(false));
    }
    let pinned = app.mini.pinned;
    if corner(ui, if pinned { icon::PIN } else { icon::PIN_OFF }, "pin", if pinned { crate::tr!("ui-unpin-window") } else { crate::tr!("settings-keep-on-top") }) {
        app.mini.set_pinned(&ctx, !pinned);
    }

    let mut faded = ui.new_child(egui::UiBuilder::new().max_rect(r));
    faded.multiply_opacity(reveal);
    seek_line(app, &mut faded, r, track.as_ref());
}

/// What the mini player's × does.
fn close_window(app: &mut App, ctx: &egui::Context) {
    match CLOSE {
        CloseButton::LikeFullWindow => ctx.send_viewport_cmd(ViewportCommand::Close),
        CloseButton::Expand => app.actions.push(Action::Mini(false)),
    }
}

/// The song's length in seconds: its stream's, else what it's listed with, else 0.
fn song_length(app: &App, track: Option<&crate::model::Track>) -> f32 {
    app.audio.status.duration().map(|d| d.as_secs_f32()).or(track.and_then(|t| t.duration).map(|d| d as f32)).unwrap_or(0.0)
}

/// A line along the bottom; thicker on hover, with the time under the pointer.
fn seek_line(app: &mut App, ui: &mut Ui, r: Rect, track: Option<&crate::model::Track>) {
    let status = app.audio.status.clone();
    let total = song_length(app, track);
    let pos = app.seek_drag.unwrap_or(status.position_smooth().as_secs_f32()).min(total.max(0.0));
    let hit = Rect::from_min_max(pos2(r.left(), r.bottom() - 10.0), r.max);
    let resp = ui.interact(hit, ui.scope_id().with("mini-seek"), Sense::click_and_drag());
    let resp = if total > 0.0 { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    resp.widget_info(|| egui::WidgetInfo::slider(total > 0.0, pos as f64, crate::tr!("ui-seek")));
    app.seek_wheel.hover(&resp);
    let h = theme::anim_bool(ui.ctx(), "mini-seek-h", total > 0.0 && (resp.hovered() || resp.dragged()), 0.15);
    let thick = 4.0 + 2.0 * h;
    let line = Rect::from_min_max(pos2(r.left(), r.bottom() - thick), r.max);
    ui.painter().rect_filled(line, 0.0, theme::glass(0.2));
    let frac = if total > 0.0 { pos / total } else { 0.0 };
    ui.painter().rect_filled(Rect::from_min_size(line.min, vec2(line.width() * frac, thick)), 0.0, app.accent_color());
    let at = |p: Pos2| ((p.x - r.left()) / r.width()).clamp(0.0, 1.0) * total;
    if h > 0.0
        && let Some(p) = resp.hover_pos().or(resp.interact_pointer_pos())
    {
        // With the time left on, what would be left from there.
        let txt = super::fmt_running(at(p), total, app.time_left);
        let g = widgets::time_galley(ui, &txt, theme::semibold(11.5), Color32::WHITE);
        let half = g.size().x / 2.0 + 6.0;
        let x = p.x.clamp(r.left() + half + 2.0, r.right() - half - 2.0);
        let bg = Rect::from_center_size(pos2(x, line.top() - 13.0), g.size() + vec2(12.0, 5.0));
        ui.painter().rect_filled(bg, 5.0, theme::shade(0.8).gamma_multiply(h));
        ui.painter().galley(bg.min + vec2(6.0, 2.5), g, Color32::WHITE.gamma_multiply(h));
    }
    if total > 0.0
        && let Some(p) = resp.interact_pointer_pos()
    {
        if resp.dragged() {
            app.seek_drag = Some(at(p));
        }
        if resp.drag_stopped() || resp.clicked() {
            app.seek_drag = None;
            app.actions.push(Action::Seek(at(p)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_in_picture_takes_the_videos_shape_within_its_limits() {
        let wide = 16.0 / 9.0;
        // A 4:3 video in the first 16:9 window: the width stays.
        assert_eq!(in_shape(4.0 / 3.0, vec2(480.0, 270.0), false, VIDEO_MIN, VIDEO_MAX), vec2(480.0, 360.0));
        // Made taller: the height stays.
        assert_eq!(in_shape(wide, vec2(480.0, 360.0), true, VIDEO_MIN, VIDEO_MAX), vec2(640.0, 360.0));
        // Never past the limits, in either direction, and still the video's shape.
        assert_eq!(in_shape(wide, vec2(2000.0, 100.0), false, VIDEO_MIN, VIDEO_MAX), vec2(1280.0, 720.0));
        assert_eq!(in_shape(wide, vec2(100.0, 100.0), false, VIDEO_MIN, VIDEO_MAX), vec2(240.0, 135.0));
        // A tall video can't be wider than the tallest window allows.
        let tall = in_shape(9.0 / 16.0, vec2(480.0, 270.0), false, VIDEO_MIN, VIDEO_MAX);
        assert!(tall.y <= VIDEO_MAX.y + 0.01 && (tall.x / tall.y - 9.0 / 16.0).abs() < 0.001);
    }

    #[test]
    fn the_side_a_resize_changed_more_is_the_one_kept() {
        assert!(height_led(vec2(480.0, 270.0), vec2(490.0, 400.0)));
        assert!(!height_led(vec2(480.0, 270.0), vec2(700.0, 280.0)));
        // Both by the same share: the width.
        assert!(!height_led(vec2(400.0, 200.0), vec2(800.0, 400.0)));
    }

    #[test]
    fn first_place_is_the_work_areas_corner() {
        let (w, h) = (floating::SIZE.x, floating::SIZE.y);
        let area = Rect::from_min_max(pos2(0.0, 0.0), pos2(2560.0, 1400.0));
        let p = corner_place(area, Vec2::ZERO, 1.0, 1.0);
        assert_eq!((p.x, p.y, p.w, p.h), (2560.0 - w - 16.0, 1400.0 - h - 16.0, w, h));
        // Scaled: pixels grow with the scale, points don't.
        let p = corner_place(area, vec2(0.0, 0.0), 1.5, 1.0);
        assert_eq!((p.x, p.y, p.w), ((2560.0 - w * 1.5 - 24.0).round(), (1400.0 - h * 1.5 - 24.0).round(), w));
        // A second monitor left of the main one has negative coordinates.
        let left = Rect::from_min_max(pos2(-1920.0, 100.0), pos2(0.0, 1140.0));
        let p = corner_place(left, vec2(2.0, 2.0), 1.0, 1.0);
        assert_eq!((p.x, p.y), (-(w + 2.0) - 16.0, 1140.0 - (h + 2.0) - 16.0));
        // Never past the area's top left, however small it is.
        let tiny = Rect::from_min_max(pos2(10.0, 20.0), pos2(200.0, 50.0));
        let p = corner_place(tiny, Vec2::ZERO, 1.0, 1.0);
        assert_eq!((p.x, p.y), (10.0, 20.0));
    }

    #[test]
    fn the_spring_lands_without_overshooting() {
        let (mut x, mut v) = (0.0, 0.0);
        for _ in 0..90 {
            (x, v) = spring_step(x, v, 1.0, 6.6 / 0.34, 1.0 / 144.0);
            assert!(x <= 1.0 + 1e-5);
        }
        assert!(x > 0.999, "{x}");
        // A frame that took half a second still ends short of the target.
        assert!(spring_step(0.0, 0.0, 1.0, 6.6 / 0.34, 0.5).0 <= 1.0);
    }

    #[test]
    fn a_lost_full_window_is_centred() {
        let area = Rect::from_min_max(pos2(1920.0, 0.0), pos2(3840.0, 1040.0));
        let p = centered(area, vec2(1200.0, 780.0), Vec2::ZERO, 1.0, 1.0);
        assert_eq!((p.x, p.y, p.w, p.h), (1920.0 + 360.0, 130.0, 1200.0, 780.0));
        // Bigger than the area: its top left stays on it.
        let p = centered(area, vec2(1000.0, 800.0), Vec2::ZERO, 2.0, 1.0);
        assert_eq!((p.x, p.y), (1920.0, 0.0));
    }

    #[test]
    fn remembered_sizes_stay_in_limits() {
        let p = Place { x: 5.0, y: 6.0, w: 2000.0, h: 300.0, scale: 1.25, zoom: 1.0 };
        assert_eq!(clamp_size(p), Place { w: floating::MAX.x, h: floating::MIN.y, ..p });
        assert_eq!(clamp_size(Place { w: 10.0, ..p }).w, floating::MIN.x);
    }

    #[test]
    fn full_window_is_saved_in_eframes_format() {
        let p = Place { x: 814.0, y: -183.0, w: 1200.0, h: 812.0, scale: 1.0, zoom: 1.0 };
        assert_eq!(
            p.eframe_window(false),
            "(normal_geometry:(outer_position_pixels:Some((x:814.0,y:-183.0)),scale_factor:1.0,inner_size_points:(x:1200.0,y:812.0)),fullscreen:false,maximized:false)"
        );
        let s = p.eframe_window(true);
        assert!(s.ends_with("maximized:true)"));
    }

    #[test]
    fn places_round_trip_through_settings() {
        let p = Place { x: -1500.0, y: 900.0, w: 620.0, h: 540.0, scale: 1.5, zoom: 1.25 };
        let back: Place = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back, p);
        // Saved before places had a zoom: unzoomed.
        let old: Place = serde_json::from_str(r#"{"x":1.0,"y":2.0,"w":400.0,"h":112.0,"scale":1.0}"#).unwrap();
        assert_eq!(old.zoom, 1.0);
        // A full window kept at 100% comes back the same size in pixels at 125%.
        assert_eq!(Place { w: 1250.0, h: 1000.0, zoom: 1.0, ..p }.size_at(1.25), vec2(1000.0, 800.0));
        let m = Mini::load(|k| (k == FLOAT_KEY).then(|| serde_json::to_string(&p).unwrap()));
        assert_eq!(m.place, Some(p));
        assert_eq!(m.pinned, PINNED_BY_DEFAULT);
        let m = Mini::load(|k| (k == "mini_on_top").then(|| "0".to_owned()));
        assert!(!m.pinned && m.place.is_none() && !m.active());
    }
}
