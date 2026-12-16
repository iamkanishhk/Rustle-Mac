//! The floating player's stage: one see-over window as big as the screen's work area,
//! opened when the player comes up and left alone while it's there. The player is the
//! part of it that shows (`SetWindowRgn`); moving and resizing it change only that part
//! and what's drawn in it, once per screen refresh.
//!
//! A window moved or sized by Windows gets a new drawing surface, shown before or after
//! the app has drawn it: the picture blinked, jumped or doubled, most of all on a left or
//! top edge. Here the window changes only as the player comes and goes.

use egui::{Pos2, Rect, Vec2, pos2, vec2};

/// Which sides a drag moves: -1 the left or top one, 1 the right or bottom one, 0 neither.
pub type Sides = (i8, i8);

/// A drag of the whole player.
pub const MOVE: Sides = (0, 0);

/// How much of a moved player stays on the stage, so it can be taken hold of again.
#[cfg(any(windows, test))]
const KEPT: f32 = 80.0;

/// `start` (left, top, right, bottom) with the dragged sides moved by `by`, between `min`
/// and `max` in size. The sides across stay where they are.
fn dragged(start: Rect, sides: Sides, by: Vec2, min: Vec2, max: Vec2) -> Rect {
    let axis = |lo: f32, hi: f32, side: i8, by: f32, min: f32, max: f32| match side {
        -1 => (hi - (hi - lo - by).clamp(min, max.max(min)), hi),
        1 => (lo, lo + (hi - lo + by).clamp(min, max.max(min))),
        _ => (lo, hi),
    };
    let (l, r) = axis(start.left(), start.right(), sides.0, by.x, min.x, max.x);
    let (t, b) = axis(start.top(), start.bottom(), sides.1, by.y, min.y, max.y);
    Rect::from_min_max(pos2(l, t), pos2(r, b))
}

/// `start` carried along by `by`, its top kept on `stage` and some of it left and right.
#[cfg(any(windows, test))]
fn carried(start: Rect, by: Vec2, stage: Rect) -> Rect {
    let r = start.translate(by);
    let kept = KEPT.min(r.width());
    let left = stage.left() + kept - r.width();
    let x = r.left().clamp(left, (stage.right() - kept).max(left));
    let y = r.top().clamp(stage.top(), (stage.bottom() - KEPT).max(stage.top()));
    Rect::from_min_size(pos2(x, y), r.size())
}

/// The stage for a player at `card` on a screen whose usable part is `area` (`screen` is
/// all of it). A player off that screen (a test's) gets a stage of the same size about it.
#[cfg(any(windows, test))]
fn stage_for(card: Rect, area: Rect, screen: Rect) -> Rect {
    let mut stage = if area.intersects(card) { area.union(card.intersect(screen)) } else { Rect::from_center_size(card.center(), area.size().max(card.size())) };
    // A window covering the screen exactly is taken for exclusive full screen (see
    // `fullscreen`), by docks too: one row short of it.
    if stage.width() >= screen.width() && stage.height() >= screen.height() {
        stage.max.y -= 1.0;
    }
    Rect::from_min_max(stage.min.floor(), stage.max.ceil())
}

#[cfg(windows)]
mod imp {
    use std::sync::Mutex;

    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetSystemMetrics, GetWindowRect, SM_CMONITORS, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_SWAPBUTTON, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOCOPYBITS,
        SWP_NOZORDER, SetWindowPos,
    };

    use super::*;

    #[derive(Clone, Copy)]
    struct Drag {
        sides: Sides,
        /// The pointer and the player when it started, in screen pixels.
        from: Pos2,
        start: Rect,
    }

    #[derive(Clone, Copy)]
    struct Stage {
        window: Rect,
        /// The player, in screen pixels.
        card: Rect,
        /// Radius of its corners, in pixels.
        radius: i32,
        drag: Option<Drag>,
    }

    impl Stage {
        /// The player's place inside the window.
        fn inside(&self) -> Rect {
            self.card.translate(-self.window.min.to_vec2())
        }
    }

    struct State {
        /// A drag asked for, and where the pointer was pressed (in the window's pixels).
        wanted: Option<(Sides, Option<Pos2>)>,
        stage: Option<Stage>,
        /// Dev hook: how far the pointer has gone, instead of the mouse.
        fake: Option<Vec2>,
    }

    static STATE: Mutex<State> = Mutex::new(State { wanted: None, stage: None, fake: None });

    fn cursor() -> Pos2 {
        let mut p = POINT::default();
        // SAFETY: the point is ours.
        let _ = unsafe { GetCursorPos(&mut p) };
        pos2(p.x as f32, p.y as f32)
    }

    fn button_down() -> bool {
        // SAFETY: plain queries.
        unsafe {
            let key = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
            GetAsyncKeyState(i32::from(key.0)) as u16 & 0x8000 != 0
        }
    }

    fn rect(r: RECT) -> Rect {
        Rect::from_min_max(pos2(r.left as f32, r.top as f32), pos2(r.right as f32, r.bottom as f32))
    }

    /// The usable part of the screen and all of it: with more screens than one, the whole
    /// desktop, so the player can be carried between them.
    fn screens(hwnd: HWND) -> Option<(Rect, Rect)> {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: the app's own window; `info` is ours and sized.
        unsafe {
            if GetSystemMetrics(SM_CMONITORS) > 1 {
                let at = pos2(GetSystemMetrics(SM_XVIRTUALSCREEN) as f32, GetSystemMetrics(SM_YVIRTUALSCREEN) as f32);
                let all = Rect::from_min_size(at, vec2(GetSystemMetrics(SM_CXVIRTUALSCREEN) as f32, GetSystemMetrics(SM_CYVIRTUALSCREEN) as f32));
                return Some((all, all));
            }
            GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info).as_bool().then(|| (rect(info.rcWork), rect(info.rcMonitor)))
        }
    }

    fn place(hwnd: HWND, r: Rect) {
        // SAFETY: the app's own window, on its UI thread.
        let _ = unsafe { SetWindowPos(hwnd, None, r.left() as i32, r.top() as i32, r.width() as i32, r.height() as i32, SWP_NOCOPYBITS | SWP_NOACTIVATE | SWP_NOZORDER) };
    }

    fn shape(r: Rect, radius: i32) {
        let shape = (r.left() as i32, r.top() as i32, r.right() as i32, r.bottom() as i32, 2 * radius);
        crate::fullscreen::set_window_shape(Some(shape), false);
    }

    /// The player's place inside the window while on its stage: left, top, right, bottom.
    pub fn region() -> Option<(i32, i32, i32, i32)> {
        let r = STATE.lock().unwrap().stage?.inside();
        Some((r.left() as i32, r.top() as i32, r.right() as i32, r.bottom() as i32))
    }

    /// The player's place on the screen while on its stage.
    pub fn card() -> Option<Rect> {
        STATE.lock().unwrap().stage.map(|s| s.card)
    }

    /// Ask for a drag, pressed at `at` (pixels in the window; the pointer's now if None).
    pub fn begin(sides: Sides, at: Option<Pos2>) {
        STATE.lock().unwrap().wanted = Some((sides, at));
    }

    /// A drag is on.
    pub fn active() -> bool {
        STATE.lock().unwrap().stage.is_some_and(|s| s.drag.is_some())
    }

    pub fn fake(by: Option<Vec2>) {
        STATE.lock().unwrap().fake = by;
    }

    /// Before the frame's layout. `enter`: the player may take the stage now; `stay`: it
    /// may keep it. Moves any drag on, and says where in the window the player is drawn
    /// (in pixels), or that the window is the player again (its last frame on the stage).
    pub fn step(hwnd: *mut std::ffi::c_void, enter: bool, stay: bool, min: Vec2, max: Vec2, radius: i32) -> Option<Rect> {
        let hwnd = HWND(hwnd);
        let (wanted, stage, fake) = {
            let mut s = STATE.lock().unwrap();
            (s.wanted.take(), s.stage, s.fake)
        };
        let Some(mut stage) = stage else {
            if !enter || radius <= 0 {
                return None;
            }
            let mut w = RECT::default();
            // SAFETY: the app's own window; the rectangle is ours.
            unsafe { GetWindowRect(hwnd, &mut w) }.ok()?;
            let card = rect(w);
            let (area, screen) = screens(hwnd)?;
            let stage = Stage { window: stage_for(card, area, screen), card, radius, drag: None };
            STATE.lock().unwrap().stage = Some(stage);
            // SAFETY: waits for the desktop to put up its next frame.
            let _ = unsafe { DwmFlush() };
            place(hwnd, stage.window);
            shape(stage.inside(), radius);
            return Some(stage.inside());
        };
        if !stay {
            STATE.lock().unwrap().stage = None;
            // SAFETY: as above.
            let _ = unsafe { DwmFlush() };
            place(hwnd, stage.card);
            let whole = Rect::from_min_size(Pos2::ZERO, stage.card.size());
            shape(whole, stage.radius);
            return Some(whole);
        }
        if radius > 0 {
            stage.radius = radius;
        }
        if stage.drag.is_none()
            && let Some((sides, at)) = wanted.filter(|_| fake.is_some() || button_down())
        {
            let from = at.map_or_else(cursor, |p| stage.window.min + p.to_vec2());
            stage.drag = Some(Drag { sides, from, start: stage.card });
        }
        if let Some(d) = stage.drag {
            // In step with the screen, so the new shape and its picture arrive together.
            // The pointer is read after the wait: as late as can be.
            // SAFETY: as above.
            let _ = unsafe { DwmFlush() };
            // Let go, it stays as last drawn: nothing moves with the release.
            if fake.is_some() || button_down() {
                let by = fake.unwrap_or_else(|| cursor() - d.from);
                let next = if d.sides == MOVE { carried(d.start, by, stage.window) } else { dragged(d.start, d.sides, by, min, max) };
                stage.card = Rect::from_min_max(next.min.round(), next.max.round());
                shape(stage.inside(), stage.radius);
            } else {
                stage.drag = None;
            }
        }
        STATE.lock().unwrap().stage = Some(stage);
        Some(stage.inside())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::sync::Mutex;

    use objc2::{MainThreadMarker, class, msg_send};
    use objc2_app_kit::NSView;
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    use super::*;

    #[derive(Clone, Copy)]
    struct Drag {
        sides: Sides,
        from: Pos2,
        start: NSRect,
    }

    #[derive(Default)]
    struct State {
        wanted: Option<(Sides, Option<Pos2>)>,
        drag: Option<Drag>,
        fake: Option<Vec2>,
    }

    static STATE: Mutex<State> = Mutex::new(State { wanted: None, drag: None, fake: None });

    fn button_down() -> bool {
        // SAFETY: class method on AppKit's NSEvent queried on the main thread.
        let buttons: usize = unsafe { msg_send![class!(NSEvent), pressedMouseButtons] };
        (buttons & 1) != 0
    }

    fn mouse_location() -> Pos2 {
        // SAFETY: class method returning screen-space points (bottom-left origin).
        let pt: NSPoint = unsafe { msg_send![class!(NSEvent), mouseLocation] };
        pos2(pt.x as f32, pt.y as f32)
    }

    pub fn region() -> Option<(i32, i32, i32, i32)> {
        None
    }

    pub fn card() -> Option<Rect> {
        None
    }

    pub fn begin(sides: Sides, at: Option<Pos2>) {
        STATE.lock().unwrap().wanted = Some((sides, at));
    }

    pub fn active() -> bool {
        STATE.lock().unwrap().drag.is_some()
    }

    pub fn fake(by: Option<Vec2>) {
        STATE.lock().unwrap().fake = by;
    }

    /// Resize the borderless floating player directly via its NSWindow frame so
    /// edge and corner grips work smoothly on macOS (winit leaves `drag_resize_window`
    /// unsupported on macOS).
    pub fn step(ns_view: *mut std::ffi::c_void, _enter: bool, stay: bool, min: Vec2, max: Vec2, _radius: i32) -> Option<Rect> {
        let (wanted, mut drag, fake) = {
            let mut s = STATE.lock().unwrap();
            (s.wanted.take(), s.drag, s.fake)
        };
        if !stay || ns_view.is_null() || MainThreadMarker::new().is_none() {
            STATE.lock().unwrap().drag = None;
            return None;
        }
        // SAFETY: main window's NSView kept alive by the event loop on the main thread.
        let view = unsafe { &*(ns_view as *const NSView) };
        let Some(window) = view.window() else {
            STATE.lock().unwrap().drag = None;
            return None;
        };
        if drag.is_none()
            && let Some((sides, _)) = wanted.filter(|(sides, _)| *sides != MOVE && (fake.is_some() || button_down()))
        {
            drag = Some(Drag { sides, from: mouse_location(), start: window.frame() });
        }
        if let Some(d) = drag {
            if fake.is_some() || button_down() {
                let scale = window.backingScaleFactor().max(1.0) as f32;
                let now = mouse_location();
                let by = fake.unwrap_or_else(|| vec2(now.x - d.from.x, d.from.y - now.y));
                let s = d.start;
                let start = Rect::from_min_max(pos2(s.origin.x as f32, -(s.origin.y + s.size.height) as f32), pos2((s.origin.x + s.size.width) as f32, -s.origin.y as f32));
                let next = dragged(start, d.sides, by, min / scale, max / scale);
                let frame = NSRect::new(
                    NSPoint::new(f64::from(next.left().round()), f64::from(-next.bottom().round())),
                    NSSize::new(f64::from(next.width().round()), f64::from(next.height().round())),
                );
                window.setFrame_display(frame, true);
            } else {
                drag = None;
            }
        }
        STATE.lock().unwrap().drag = drag;
        None
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use super::*;

    pub fn region() -> Option<(i32, i32, i32, i32)> {
        None
    }
    pub fn card() -> Option<Rect> {
        None
    }
    pub fn begin(_: Sides, _: Option<Pos2>) {}
    pub fn active() -> bool {
        false
    }
    pub fn fake(_: Option<Vec2>) {}
    pub fn step(_: *mut std::ffi::c_void, _: bool, _: bool, _: Vec2, _: Vec2, _: i32) -> Option<Rect> {
        None
    }
}

pub use imp::{active, begin, card, fake, region, step};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sides_across_stay_put() {
        let start = Rect::from_min_max(pos2(100.0, 100.0), pos2(700.0, 600.0));
        let (min, max) = (vec2(300.0, 400.0), vec2(1000.0, 900.0));
        let r = dragged(start, (-1, -1), vec2(-50.0, 40.0), min, max);
        assert_eq!((r.min, r.max), (pos2(50.0, 140.0), start.max));
        let r = dragged(start, (1, 0), vec2(-900.0, 300.0), min, max);
        assert_eq!((r.min, r.max), (start.min, pos2(400.0, 600.0)));
        let r = dragged(start, (-1, 1), vec2(-9000.0, 9000.0), min, max);
        assert_eq!((r.min, r.max), (pos2(-300.0, 100.0), pos2(700.0, 1000.0)));
    }

    #[test]
    fn a_carried_player_can_be_taken_hold_of_again() {
        let stage = Rect::from_min_max(pos2(0.0, 0.0), pos2(1920.0, 1040.0));
        let start = Rect::from_min_size(pos2(100.0, 100.0), vec2(600.0, 500.0));
        assert_eq!(carried(start, vec2(30.0, 40.0), stage).min, pos2(130.0, 140.0));
        assert_eq!(carried(start, vec2(-9000.0, -9000.0), stage).min, pos2(-520.0, 0.0));
        assert_eq!(carried(start, vec2(9000.0, 9000.0), stage).min, pos2(1840.0, 960.0));
    }

    #[test]
    fn the_stage_is_the_usable_screen() {
        let screen = Rect::from_min_max(pos2(0.0, 0.0), pos2(1920.0, 1080.0));
        let area = Rect::from_min_max(pos2(0.0, 30.0), pos2(1920.0, 1080.0));
        let card = Rect::from_min_size(pos2(100.0, 100.0), vec2(600.0, 500.0));
        assert_eq!(stage_for(card, area, screen), area);
        // Never the whole screen to the pixel.
        assert_eq!(stage_for(card, screen, screen).max, pos2(1920.0, 1079.0));
        // A test's player, off the screen.
        let away = card.translate(vec2(-5000.0, 0.0));
        assert!(stage_for(away, area, screen).contains_rect(away));
    }
}
