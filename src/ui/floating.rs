//! The floating player: the mini player for music. The left side is the song on black:
//! its cover, title, progress, transport and volume. The right side, when there's room, is
//! the artist: their picture, latest release and top songs. Resized by any edge or corner;
//! the background moves it. Its picture helpers also draw the full player's backdrop.

use egui::{Color32, Pos2, Rect, Sense, Shape, Stroke, TextureId, Ui, Vec2, ViewportCommand, pos2, vec2};

use super::widgets::{self, icon_at, named, text_at};
use super::{Action, App, fmt_time, titlebar};
use crate::backend::{ArtistPage, Req, compact};
use crate::lyrics::Sync;
use crate::model::{Card, Target, Thumb, Track};
use crate::theme::{self, icon};

pub(super) mod search;
pub(super) mod sheet;

/// When first opened: both sides.
pub const SIZE: Vec2 = vec2(654.0, 568.0);
pub const MIN: Vec2 = vec2(300.0, 470.0);
pub const MAX: Vec2 = vec2(1100.0, 980.0);
/// Narrower than this there is only the song.
const WIDE: f32 = 560.0;
/// The window's corners.
pub const RADIUS: f32 = 36.0;
/// The song side's margins.
const PAD: f32 = 15.0;
/// A corner's grip: reaches past the rounding.
const GRIP: f32 = 22.0;

/// What fills the left side above the controls.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum View {
    #[default]
    Art,
    Lyrics,
    Queue,
}

#[derive(Default)]
pub struct Floating {
    view: View,
    /// The artist shown on the right.
    artist: Option<Box<ArtistPage>>,
    /// The artist asked for, and when.
    asked: Option<(String, f64)>,
    /// The system's default output, and when it was last asked.
    output: Option<(String, f64)>,
    /// The list last opened over the cover, still drawn while it closes.
    listed: View,
    pub(super) search: search::Search,
    pub(super) sheet: sheet::Sheets,
}

impl Floating {
    /// Whether `id` was asked for here.
    pub fn wants(&self, id: &str) -> bool {
        self.asked.as_ref().is_some_and(|(a, _)| a == id)
    }

    /// The default output's name, asked again every few seconds as it can change.
    fn default_output(&mut self, now: f64) -> String {
        if self.output.as_ref().is_none_or(|(_, at)| now - at > 5.0) {
            let name = crate::audio::default_output_name().unwrap_or_else(|| crate::tr!("settings-output-device").to_owned());
            self.output = Some((name, now));
        }
        self.output.as_ref().map(|(name, _)| name.clone()).unwrap_or_default()
    }

    pub fn take(&mut self, page: ArtistPage) {
        self.artist = Some(Box::new(page));
    }
}

/// How wide the song's side is beside the artist's.
fn side_width(r: Rect) -> f32 {
    (r.width() * 0.48).clamp(300.0, 480.0).round().min(r.width())
}

/// The song's side and, with room for it, the artist's.
fn split(r: Rect) -> (Rect, Option<Rect>) {
    if r.width() < WIDE {
        return (r, None);
    }
    let w = side_width(r);
    let mid = r.left() + w;
    (Rect::from_min_max(r.min, pos2(mid, r.bottom())), Some(Rect::from_min_max(pos2(mid, r.top()), r.max)))
}

/// How far in a corner of `radius` pushes the side, `dy` from its end.
fn inset(radius: f32, dy: f32) -> f32 {
    if dy >= radius {
        return 0.0;
    }
    let k = radius - dy.max(0.0);
    radius - (radius * radius - k * k).max(0.0).sqrt()
}

/// A rectangle with its own corners (top left, top right, bottom right, bottom left),
/// coloured down its height, with soft sides. `picture`: a texture, the part of it, and
/// the area that part covers (beyond it the picture's edge carries on).
pub(super) fn shape(ui: &Ui, rect: Rect, radii: [f32; 4], stops: &[f32], picture: Option<(TextureId, Rect, Rect)>, color: impl Fn(f32) -> Color32) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let [tl, tr, br, bl] = radii;
    let mut ys = vec![rect.top(), rect.bottom()];
    for i in 0..=10 {
        let k = 1.0 - (i as f32 / 10.0 * std::f32::consts::FRAC_PI_2).cos();
        ys.extend([rect.top() + tl.max(tr) * k, rect.bottom() - bl.max(br) * k]);
    }
    ys.extend(stops.iter().copied().filter(|y| *y > rect.top() && *y < rect.bottom()));
    ys.sort_by(f32::total_cmp);
    ys.dedup_by(|a, b| (*a - *b).abs() < 0.05);
    let soft = 0.5 / ui.ctx().pixels_per_point();
    let mut mesh = egui::Mesh::default();
    if let Some((id, ..)) = picture {
        mesh.texture_id = id;
    }
    for (row, &y) in ys.iter().enumerate() {
        let (from_top, from_bottom) = (y - rect.top(), rect.bottom() - y);
        let left = rect.left() + if from_top < tl { inset(tl, from_top) } else { inset(bl, from_bottom) };
        let right = rect.right() - if from_top < tr { inset(tr, from_top) } else { inset(br, from_bottom) };
        let c = color(y);
        for (x, c) in [(left - soft, Color32::TRANSPARENT), (left + soft, c), (right - soft, c), (right + soft, Color32::TRANSPARENT)] {
            let uv = picture.map_or(egui::epaint::WHITE_UV, |(_, uv, area)| uv.min + (pos2(x, y) - area.min) / area.size() * uv.size());
            mesh.vertices.push(egui::epaint::Vertex { pos: pos2(x, y), uv, color: c });
        }
        if row > 0 {
            let base = (row as u32 - 1) * 4;
            for k in 0..3 {
                let (a, b) = (base + k, base + 4 + k);
                mesh.indices.extend([a, a + 1, b + 1, a, b + 1, b]);
            }
        }
    }
    ui.painter().add(Shape::mesh(mesh));
}

/// The part of `uv` with `area`'s shape, about its middle (`top`: from its top).
pub(super) fn cropped(uv: Rect, picture: f32, area: Rect) -> Rect {
    let aspect = area.width() / area.height().max(1.0) / picture;
    let size = if aspect >= 1.0 { vec2(uv.width(), uv.height() / aspect) } else { vec2(uv.width() * aspect, uv.height()) };
    Rect::from_center_size(uv.center(), size)
}

fn loaded(ui: &Ui, url: &str) -> Option<TextureId> {
    match egui::Image::new(url).load_for_size(ui.ctx(), Vec2::splat(960.0)) {
        Ok(egui::load::TexturePoll::Ready { texture }) => Some(texture.id),
        _ => None,
    }
}

/// The cover at one large size, `px` (so resizing fetches nothing new), and its square part.
pub(super) fn big_cover(ui: &Ui, thumbs: &[Thumb], px: u32) -> Option<(TextureId, Rect)> {
    let t = crate::model::pick_thumb(thumbs, 544)?;
    if let Some(url) = crate::model::ytimg_max(&t.url)
        && let Some(id) = loaded(ui, &url)
    {
        return Some((id, Thumb { url: String::new(), width: 1280, height: 720 }.square_uv()));
    }
    loaded(ui, &crate::model::sized(&t.url, px)).or_else(|| loaded(ui, &crate::model::sized(&t.url, 544))).map(|id| (id, t.square_uv()))
}

/// The cover's blurred copy.
pub(super) fn soft_cover(ui: &Ui, thumbs: &[Thumb]) -> Option<(TextureId, Rect)> {
    let t = crate::model::pick_thumb(thumbs, 240)?;
    loaded(ui, &format!("{}{}", crate::model::sized(&t.url, 240), crate::images::SOFT)).map(|id| (id, t.square_uv()))
}

fn white(a: f32) -> Color32 {
    Color32::WHITE.gamma_multiply(a)
}

pub(super) fn shade(a: f32) -> Color32 {
    Color32::from_black_alpha((a.clamp(0.0, 1.0) * 255.0) as u8)
}

pub(super) fn smooth_step(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a).max(0.001)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The points a gradient bends at.
pub(super) fn steps(from: f32, to: f32) -> impl Iterator<Item = f32> {
    (0..=10).map(move |i| from + (to - from) * i as f32 / 10.0)
}

/// A place to click, `size` about `c`: the response and how big to draw it (it grows under
/// the pointer and gives when pressed).
fn spot(ui: &mut Ui, c: Pos2, size: Vec2, key: &str, name: &str) -> (egui::Response, f32) {
    let resp = ui.interact(Rect::from_center_size(c, size), egui::Id::unique(("float", key)), Sense::click());
    let resp = named(resp, name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = super::mini::spring(ui.ctx(), resp.id.with("h"), f32::from(resp.hovered()), 0.22).clamp(0.0, 1.0);
    let down = super::mini::spring(ui.ctx(), resp.id.with("p"), f32::from(resp.is_pointer_button_down_on()), 0.16).clamp(0.0, 1.0);
    if resp.has_focus() {
        ui.painter().rect_stroke(Rect::from_center_size(c, size), size.y / 2.0, Stroke::new(1.5, Color32::WHITE), egui::StrokeKind::Inside);
    }
    (resp, 1.0 + 0.07 * h - 0.12 * down)
}

/// A round glass button.
fn disc(ui: &mut Ui, c: Pos2, d: f32, key: &str, name: &str) -> (egui::Response, f32) {
    let (resp, k) = spot(ui, c, Vec2::splat(d), key, name);
    let r = Rect::from_center_size(c, Vec2::splat(d * k));
    let glass = crate::preset::active().app.glass.menu.filter(|_| crate::shader::glass_ready() && !theme::light());
    if let Some(look) = glass {
        crate::shader::frost(ui.painter(), r, crate::shader::Frost { look, radius: r.height() / 2.0, opacity: 1.0, fade: 0.0, lens: true });
    }
    ui.painter().circle_filled(c, r.width() / 2.0, white(if resp.hovered() { 0.22 } else { 0.14 }));
    (resp, k)
}

fn polygon(ui: &Ui, points: Vec<Pos2>, color: Color32, round: f32) {
    ui.painter().add(Shape::convex_polygon(points, color, Stroke::new(round, color)));
}

fn triangle(ui: &Ui, left: f32, y: f32, w: f32, h: f32, right: bool, color: Color32) {
    let (tip, back) = if right { (left + w, left) } else { (left, left + w) };
    polygon(ui, vec![pos2(back, y - h / 2.0), pos2(tip, y), pos2(back, y + h / 2.0)], color, 2.0);
}

/// Two triangles: back or on.
fn skip_mark(ui: &Ui, c: Pos2, k: f32, right: bool, color: Color32) {
    let (w, h) = (16.0 * k, 19.0 * k);
    triangle(ui, c.x - w, c.y, w, h, right, color);
    triangle(ui, c.x, c.y, w, h, right, color);
}

fn play_mark(app: &App, ui: &Ui, c: Pos2, k: f32, color: Color32, now: f64) {
    if app.buffering {
        let a = now as f32 * 6.0;
        let pts = (0..22).map(|i| c + vec2((a + i as f32 * 0.22).cos(), (a + i as f32 * 0.22).sin()) * 12.0 * k).collect();
        ui.painter().add(Shape::Path(egui::epaint::PathShape::line(pts, egui::epaint::PathStroke::new(3.0, color))));
        super::pace::smooth(ui.ctx(), 33);
    } else if app.playing() {
        for x in [-8.0, 8.0] {
            ui.painter().rect_filled(Rect::from_center_size(c + vec2(x * k, 0.0), vec2(8.0, 30.0) * k), 2.5 * k, color);
        }
    } else {
        triangle(ui, c.x - 10.0 * k, c.y, 25.0 * k, 29.0 * k, true, color);
    }
}

fn star(ui: &Ui, c: Pos2, r: f32, filled: bool, color: Color32) {
    let points: Vec<Pos2> = (0..10)
        .map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
            c + vec2(a.cos(), a.sin()) * if i % 2 == 0 { r } else { r * 0.45 }
        })
        .collect();
    if filled {
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(c, color);
        for p in &points {
            mesh.colored_vertex(*p, color);
        }
        for i in 0..10 {
            mesh.add_triangle(0, 1 + i, 1 + (i + 1) % 10);
        }
        ui.painter().add(Shape::mesh(mesh));
    }
    ui.painter().add(Shape::closed_line(points, Stroke::new(1.6, color)));
}

fn dots(ui: &Ui, c: Pos2, k: f32) {
    for x in [-6.0, 0.0, 6.0] {
        ui.painter().circle_filled(c + vec2(x * k, 0.0), 2.0 * k, Color32::WHITE);
    }
}

fn list_mark(ui: &Ui, c: Pos2, color: Color32) {
    for y in [-6.5, 0.0, 6.5] {
        ui.painter().circle_filled(c + vec2(-8.5, y), 1.7, color);
        ui.painter().line_segment([c + vec2(-3.5, y), c + vec2(9.5, y)], Stroke::new(2.2, color));
    }
}

/// A seek or volume bar: how far along it was clicked or dragged to.
fn bar(ui: &mut Ui, line: Rect, frac: f32, key: &str, name: &str, on: bool, fill: Color32) -> egui::Response {
    let resp = ui.interact(line.expand2(vec2(6.0, 9.0)), egui::Id::unique(("float", key)), Sense::click_and_drag());
    let resp = if on { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    resp.widget_info(|| egui::WidgetInfo::slider(on, f64::from(frac), name));
    let h = super::mini::spring(ui.ctx(), resp.id.with("h"), f32::from(on && (resp.hovered() || resp.dragged())), 0.2).clamp(0.0, 1.0);
    let track = Rect::from_center_size(line.center(), vec2(line.width(), line.height() + 4.0 * h));
    let radius = track.height() / 2.0;
    ui.painter().rect_filled(track, radius, white(0.17));
    let filled = Rect::from_min_size(track.min, vec2(track.width() * frac.clamp(0.0, 1.0), track.height()));
    ui.painter().with_clip_rect(filled).rect_filled(track, radius, theme::lerp_color(fill, Color32::WHITE, 0.18 * h));
    resp
}

fn along(line: Rect, p: Pos2) -> f32 {
    ((p.x - line.left()) / line.width()).clamp(0.0, 1.0)
}

pub fn show(app: &mut App, ui: &mut Ui, now: f64) {
    let ctx = ui.ctx().clone();
    let full = ctx.content_rect();
    let r = full.shrink(1.0);
    titlebar::drag_strip(ui, full, "float");
    let (mut left, mut right) = split(r);
    // Dragged past where the artist's side fits, it slides in or out rather than jumping.
    let t = theme::anim_bool(&ctx, "float-two", right.is_some(), 0.28);
    let t = t * t * (3.0 - 2.0 * t);
    let mut opacity = 1.0;
    if t > 0.0 && t < 1.0 {
        let w = side_width(r);
        let mid = egui::lerp(r.right()..=r.left() + w, t);
        left = Rect::from_min_max(r.min, pos2(mid, r.bottom()));
        right = Some(Rect::from_min_size(pos2(mid, r.top()), vec2(r.width() - w, r.height())));
        opacity = t;
    }
    let track = app.current().cloned();
    // The search covers the artist's side, or the song when that's all there is.
    let p = search::shown(app, &ctx);
    // An opened album or artist covers all of it.
    let up = sheet::shown(app, &ctx);
    let under = !app.floating.sheet.covers(up);
    let covered = app.floating.search.covers(p) || !under;
    if under && (right.is_some() || !covered) {
        song_side(app, ui, left, right.is_some(), track.as_ref(), now);
    }
    if let Some(right) = right {
        if !covered {
            let mut side = ui.new_child(egui::UiBuilder::new().scope_id(egui::Id::unique("float-artist")).max_rect(right));
            side.set_clip_rect(r);
            side.multiply_opacity(opacity);
            artist_side(app, &mut side, right, track.as_ref(), now);
        }
        if under {
            search::show(app, ui, right, [0.0, RADIUS, RADIUS, 0.0], p, now);
        }
    } else if under {
        search::show(app, ui, left, [RADIUS; 4], p, now);
    }
    sheet::show(app, ui, r, up);
    // Last, so nothing under them takes the pointer.
    grips(ui, full);
    // A hair of light round the edge, as glass has.
    ui.painter().rect_stroke(r, RADIUS, Stroke::new(1.0, white(0.12)), egui::StrokeKind::Inside);
    if app.playing() {
        // The progress line and the times move.
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
    }
}

/// How far in from an edge a drag resizes.
const EDGE: f32 = 6.0;

/// The edges and corners resize the player.
fn grips(ui: &mut Ui, r: Rect) {
    use egui::CursorIcon as C;
    let (w, h, s) = (r.width() - 2.0 * GRIP, r.height() - 2.0 * GRIP, Vec2::splat(GRIP));
    let at = |x: f32, y: f32, size: Vec2| Rect::from_min_size(pos2(x, y), size);
    let areas = [
        (at(r.left() + GRIP, r.top(), vec2(w, EDGE)), (0, -1), C::ResizeVertical),
        (at(r.left() + GRIP, r.bottom() - EDGE, vec2(w, EDGE)), (0, 1), C::ResizeVertical),
        (at(r.left(), r.top() + GRIP, vec2(EDGE, h)), (-1, 0), C::ResizeHorizontal),
        (at(r.right() - EDGE, r.top() + GRIP, vec2(EDGE, h)), (1, 0), C::ResizeHorizontal),
        (at(r.left(), r.top(), s), (-1, -1), C::ResizeNwSe),
        (at(r.right() - GRIP, r.top(), s), (1, -1), C::ResizeNeSw),
        (at(r.left(), r.bottom() - GRIP, s), (-1, 1), C::ResizeNeSw),
        (at(r.right() - GRIP, r.bottom() - GRIP, s), (1, 1), C::ResizeNwSe),
    ];
    for (i, (area, sides, cursor)) in areas.into_iter().enumerate() {
        let resp = ui.interact(area, egui::Id::unique(("float-grip", i)), Sense::drag()).on_hover_and_drag_cursor(cursor);
        // On the press itself: waiting for the pointer to have moved leaves it behind.
        if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
            super::live::begin(sides, None);
            ui.ctx().request_repaint();
        }
    }
}

/// Where the cover goes on the song side `r`: as big as the width and the room above the
/// controls allow, in the middle of that room.
fn cover_rect(r: Rect) -> Rect {
    let side = (r.width() - 2.0 * PAD).min(r.height() - 281.0).max(80.0);
    let room = r.height() - 2.0 * PAD - 251.0;
    Rect::from_min_size(pos2(r.center().x - side / 2.0, r.top() + PAD + ((room - side) / 2.0).max(0.0)), Vec2::splat(side))
}

/// The app's own icon, small, on the cover's corner.
fn badge(app: &App, ui: &Ui, cover: Rect) {
    let r = Rect::from_min_size(pos2(cover.left() + 13.0, cover.bottom() - 34.0), Vec2::splat(21.0));
    let mark = crate::appicon::get(app.app_icon);
    let png = mark.png((r.width() * ui.ctx().pixels_per_point()).ceil() as u32);
    egui::Image::from_bytes(format!("bytes://app-icon/{}-{}.png", mark.id, png.len()), png).paint_at(ui, r);
}

/// Minimize and the full window, at the top right of `r`.
fn window_buttons(app: &mut App, ui: &mut Ui, r: Rect) {
    let c = pos2(r.right() - 28.0, r.top() + 28.0);
    let key = if cfg!(target_os = "macos") { "⌘M" } else { "Ctrl+M" };
    let (resp, k) = disc(ui, c, 30.0, "maximize", &crate::tr!("player-with-shortcut", action = crate::tr!("player-full-window"), key = key));
    icon_at(ui, c, icon::MAXIMIZE_2, 14.0 * k, Color32::WHITE);
    if resp.clicked() {
        app.actions.push(Action::Mini(false));
    }
    let c = c - vec2(38.0, 0.0);
    let (resp, k) = disc(ui, c, 30.0, "minimize", crate::tr!("window-minimize"));
    ui.painter().line_segment([c - vec2(6.0 * k, 0.0), c + vec2(6.0 * k, 0.0)], Stroke::new(1.8, Color32::WHITE));
    if resp.clicked() {
        ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
    }
}

/// 0 to 1, eased, over `secs` from when `what` last changed: how far new content has
/// arrived, as iOS brings it in. Nothing moves the first time it's drawn.
fn arrive(ctx: &egui::Context, key: &str, what: u64, now: f64, secs: f64) -> f32 {
    let id = egui::Id::unique(("float-arrive", key));
    let (was, since) = ctx.data(|d| d.get_temp::<(u64, f64)>(id)).unwrap_or((what, f64::MIN));
    let since = if was == what { since } else { now };
    ctx.data_mut(|d| d.insert_temp(id, (what, since)));
    let t = ((now - since) / (secs * f64::from(theme::motion())).max(0.001)).clamp(0.0, 1.0) as f32;
    if t < 1.0 {
        ctx.request_repaint();
    }
    1.0 - (1.0 - t).powi(3)
}

/// The song: cover, title, star, singing and more, progress, transport, volume, and
/// queue, output and lyrics along the bottom.
fn song_side(app: &mut App, ui: &mut Ui, r: Rect, two: bool, track: Option<&Track>, now: f64) {
    let ctx = ui.ctx().clone();
    let radii = [RADIUS, if two { 0.0 } else { RADIUS }, if two { 0.0 } else { RADIUS }, RADIUS];
    shape(ui, r, radii, &[], None, |_| Color32::BLACK);
    let (l, rt, bottom) = (r.left() + PAD, r.right() - PAD, r.bottom());
    let cx = r.center().x;

    // The cover, or lyrics or the queue in its place.
    // With only the song showing, lists start below the window buttons.
    let top = r.top() + PAD + if two { 0.0 } else { 34.0 };
    let above = Rect::from_min_max(pos2(r.left() + 6.0, top), pos2(r.right() - 6.0, bottom - 262.0));
    let view = app.floating.view;
    if view != View::Art {
        app.floating.listed = view;
    }
    let open = super::mini::spring(&ctx, egui::Id::unique("float-list-open"), f32::from(view != View::Art), 0.42).clamp(0.0, 1.0);
    if open < 0.995 {
        // Smaller while paused, springing back up as it plays.
        let playing = app.playing() || app.buffering;
        let size = super::mini::spring(&ctx, egui::Id::unique("float-cover-size"), if playing { 1.0 } else { 0.84 }, 0.45);
        let whole = cover_rect(r);
        let cover = Rect::from_center_size(whole.center() - vec2(0.0, 36.0 * open), whole.size() * size * (1.0 - 0.45 * open));
        let mut art = ui.new_child(egui::UiBuilder::new().scope_id(egui::Id::unique("float-art")).max_rect(r));
        art.set_clip_rect(ui.clip_rect());
        art.multiply_opacity(1.0 - open);
        let ui = &mut art;
        let radius = (cover.width() * 0.12).min(34.0);
        ui.painter().rect_filled(cover, radius, white(0.07));
        match track {
            Some(t) => {
                let appear = theme::anim_bool(&ctx, ("float-song", &t.id), true, 0.4);
                if let Some((id, uv)) = big_cover(ui, &t.thumbs, 960) {
                    egui::Image::from_texture((id, cover.size())).uv(uv).corner_radius(radius).tint(white(appear)).paint_at(ui, cover);
                }
            }
            None => icon_at(ui, cover.center(), icon::MUSIC, 56.0, white(0.35)),
        }
        badge(app, ui, cover);
    }
    if open > 0.005 {
        let listed = app.floating.listed;
        // From one list straight to the other, the new one rises in too.
        let came = arrive(&ctx, "list", listed as u64, now, 0.32);
        let area = above.translate(vec2(0.0, (1.0 - open) * 44.0 + (1.0 - came) * 20.0));
        let mut list = ui.new_child(egui::UiBuilder::new().scope_id(egui::Id::unique("float-list")).max_rect(area));
        list.set_clip_rect(ui.clip_rect());
        list.multiply_opacity(open * came);
        match listed {
            View::Lyrics => lyrics_view(app, &mut list, area, track, now),
            View::Queue => queue_view(app, &mut list, area),
            View::Art => {}
        }
    }
    // With no artist side the window's buttons are here.
    if !two {
        window_buttons(app, ui, r);
    }

    // Title and artists; star, singing and the song's menu.
    let by = bottom - 223.0;
    let text_w = (rt - 130.0 - l).max(40.0);
    let came = arrive(&ctx, "song", track.map_or(0, |t| egui::Id::unique(&t.id).value()), now, 0.42);
    let slide = (1.0 - came) * 18.0;
    match track {
        Some(t) => {
            let (tr, elided) = widgets::text_at_elided(ui, pos2(l + slide, by - 24.0), &t.title, theme::bold(19.0), white(came), text_w);
            if elided {
                ui.interact(tr, egui::Id::unique("float-title"), Sense::hover()).on_hover_text(&t.title);
            }
            text_at(ui, pos2(l + slide, by + 3.0), &t.artist_line(), theme::regular(15.0), white(0.55 * came), text_w);
        }
        None => {
            text_at(ui, pos2(l, by - 10.0), crate::tr!("player-nothing-playing"), theme::semibold(16.0), white(0.7), text_w);
        }
    }
    if let Some(t) = track {
        let heard = app.playing_track().cloned().unwrap_or_else(|| t.clone());
        let liked = app.heard_liked();
        let c = pos2(rt - 101.0, by);
        let (resp, k) = disc(ui, c, 34.0, "star", if liked { crate::tr!("ui-unlike") } else { crate::tr!("ui-like") });
        let pop = theme::anim_bool(&ctx, ("float-liked", &heard.id), liked, 0.3);
        star(ui, c, 9.5 * k * (1.0 + 0.3 * (pop * std::f32::consts::PI).sin()), liked, Color32::WHITE);
        if resp.clicked()
            && let Some(action) = app.heard_like_action(!liked)
        {
            app.actions.push(action);
        }
        // Singing along: the voice turned down, or back.
        let singing = app.stereo.sing > 0;
        let c = pos2(rt - 59.0, by);
        let (resp, k) = disc(ui, c, 34.0, "sing", if singing { crate::tr!("floating-vocals-back") } else { crate::tr!("floating-vocals-down") });
        if singing {
            ui.painter().circle_filled(c, 17.0 * k, white(0.9));
        }
        icon_at(ui, c, icon::MIC_VOCAL, 17.0 * k, if singing { Color32::from_gray(30) } else { Color32::WHITE });
        if resp.on_hover_text(crate::tr!("player-sing")).clicked() {
            app.stereo.sing = if singing { 0 } else { 80 };
            app.audio.set_stereo(app.stereo);
        }
        let c = pos2(rt - 17.0, by);
        let (resp, k) = disc(ui, c, 34.0, "more", crate::tr!("ui-song-options"));
        dots(ui, c, k);
        more_menu(app, &resp, &heard, liked);
    }

    // Progress and the times.
    let total = app.audio.status.duration().map(|d| d.as_secs_f32()).or(track.and_then(|t| t.duration).map(|d| d as f32)).unwrap_or(0.0);
    let pos = app.seek_drag.unwrap_or(app.audio.status.position_smooth().as_secs_f32()).min(total.max(0.0));
    let line = Rect::from_center_size(pos2(cx, bottom - 179.0), vec2(rt - l, 9.0));
    let resp = bar(ui, line, if total > 0.0 { pos / total } else { 0.0 }, "seek", crate::tr!("ui-seek"), total > 0.0, white(0.9));
    app.seek_wheel.hover(&resp);
    if total > 0.0
        && let Some(p) = resp.interact_pointer_pos()
    {
        let at = along(line, p) * total;
        if resp.drag_stopped() || resp.clicked() {
            app.seek_drag = None;
            app.actions.push(Action::Seek(at));
        } else if resp.dragged() {
            app.seek_drag = Some(at);
        }
    }
    widgets::time_at(ui, pos2(l, bottom - 158.0), egui::Align2::LEFT_CENTER, &fmt_time(pos as u32), theme::regular(12.0), white(0.5));
    let left_over = if total > 0.0 { format!("-{}", fmt_time((total - pos).max(0.0) as u32)) } else { fmt_time(0) };
    widgets::time_at(ui, pos2(rt, bottom - 158.0), egui::Align2::RIGHT_CENTER, &left_over, theme::regular(12.0), white(0.5));

    // Back, play or pause, on.
    let cy = bottom - 122.0;
    let step = ((rt - l) * 0.255).min(92.0);
    let enabled = track.is_some();
    for (x, back) in [(cx - step, true), (cx + step, false)] {
        let c = pos2(x, cy);
        let (resp, k) = spot(ui, c, vec2(54.0, 44.0), if back { "previous" } else { "next" }, if back { crate::tr!("ui-previous") } else { crate::tr!("ui-next") });
        skip_mark(ui, c, k, !back, Color32::WHITE);
        if super::seek_wheel::skip_or_wind(app, &ctx, &resp, back) && enabled {
            if back {
                app.prev();
            } else {
                app.next();
            }
        }
    }
    let c = pos2(cx, cy);
    let (resp, k) = spot(ui, c, vec2(48.0, 48.0), "play", if app.playing() { crate::tr!("ui-pause") } else { crate::tr!("ui-play") });
    let turn = super::mini::spring(&ctx, egui::Id::unique("float-play-turn"), f32::from(app.playing()), 0.3).clamp(0.0, 1.0);
    play_mark(app, ui, c, k * (1.0 - 1.2 * turn * (1.0 - turn)), Color32::WHITE, now);
    if resp.clicked() && enabled {
        app.toggle();
    }

    // Volume between a quiet and a loud speaker.
    let vy = bottom - 71.0;
    let vol = app.audio.volume();
    let (resp, k) = spot(ui, pos2(l + 7.0, vy), Vec2::splat(24.0), "mute", if vol == 0.0 { crate::tr!("ui-unmute") } else { crate::tr!("ui-mute") });
    icon_at(ui, pos2(l + 7.0, vy), if vol == 0.0 { icon::VOLUME_X } else { icon::SPEAKER }, 14.0 * k, white(0.55));
    if resp.clicked() {
        super::mini::toggle_mute(app, ui);
    }
    let (resp, k) = spot(ui, pos2(rt - 8.0, vy), Vec2::splat(24.0), "louder", crate::tr!("ui-volume"));
    icon_at(ui, pos2(rt - 8.0, vy), icon::VOLUME_2, 16.0 * k, white(0.55));
    if resp.clicked() {
        app.audio.set_volume((vol + 0.1).min(1.0));
    }
    let line = Rect::from_min_max(pos2(l + 28.0, vy - 3.0), pos2(rt - 28.0, vy + 3.0));
    let resp = bar(ui, line, vol, "volume", crate::tr!("ui-volume"), true, white(0.9));
    if (resp.dragged() || resp.clicked())
        && let Some(p) = resp.interact_pointer_pos()
    {
        app.audio.set_volume(along(line, p));
    }
    if resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0 {
            app.audio.set_volume((vol + scroll / 600.0).clamp(0.0, 1.0));
        }
    }

    // Queue, where it plays, lyrics.
    let y = bottom - 36.0;
    let view = app.floating.view;
    let tab = |ui: &mut Ui, x: f32, key: &str, name: &str, on: bool| -> (egui::Response, Pos2, f32, Color32) {
        let c = pos2(x, y);
        let (resp, k) = spot(ui, c, vec2(40.0, 32.0), key, name);
        let lit = super::mini::spring(ui.ctx(), egui::Id::unique(("float-tab", key)), f32::from(on), 0.3).clamp(0.0, 1.0);
        if lit > 0.01 {
            ui.painter().rect_filled(Rect::from_center_size(c, vec2(36.0, 28.0) * k * (0.6 + 0.4 * lit)), 9.0, white(0.9 * lit));
        }
        let ink = if on { Color32::from_gray(30) } else { white(if resp.hovered() { 0.95 } else { 0.55 }) };
        (resp, c, k, ink)
    };
    let (resp, c, _, ink) = tab(ui, r.left() + 37.0, "queue", crate::tr!("ui-queue"), view == View::Queue);
    list_mark(ui, c, ink);
    if resp.clicked() {
        app.floating.view = if view == View::Queue { View::Art } else { View::Queue };
    }
    let (resp, c, k, ink) = tab(ui, r.right() - 38.0, "lyrics", crate::tr!("settings-lyrics"), view == View::Lyrics);
    icon_at(ui, c, icon::QUOTE_BUBBLE, 20.0 * k, ink);
    if resp.clicked() {
        app.floating.view = if view == View::Lyrics { View::Art } else { View::Lyrics };
    }
    // The output's icon and name, in the middle.
    let device = match &app.output_device {
        Some((_, name)) => name.clone(),
        None => app.floating.default_output(ui.input(|i| i.time)),
    };
    let room = (r.width() - 140.0).max(40.0);
    let w = ui.painter().layout_no_wrap(device.clone(), theme::semibold(12.0), Color32::WHITE).size().x.min(room - 24.0);
    let (out, _) = spot(ui, pos2(cx, y), vec2(w + 30.0, 28.0), "output", &device);
    let ink = white(if out.hovered() { 0.95 } else { 0.55 });
    let x = cx - (w + 22.0) / 2.0;
    icon_at(ui, pos2(x + 8.0, y), icon::MONITOR_SPEAKER, 15.0, ink);
    text_at(ui, pos2(x + 22.0, y - 8.0), &device, theme::semibold(12.0), ink, w + 1.0);
    let popup = widgets::menu_popup(&out).align(egui::RectAlign::TOP).align_alternatives(&[egui::RectAlign::BOTTOM]);
    super::pages::output_device_menu(app, &out, popup, (r.width() - 40.0).min(300.0), &crate::airplay::speakers());
}

fn more_menu(app: &mut App, resp: &egui::Response, t: &Track, liked: bool) {
    let mut acts = Vec::new();
    let mut pin = false;
    let pinned = app.mini.pinned;
    widgets::menu_popup(resp).align(egui::RectAlign::BOTTOM_END).align_alternatives(&[egui::RectAlign::TOP_END]).show(|ui| {
        let max = ui.ctx().content_rect().height() - 40.0;
        egui::ScrollArea::vertical().max_height(max).show(ui, |ui| {
            widgets::song_menu(ui, t, liked, None, &mut acts);
            widgets::menu_divider(ui);
            let label = if pinned { crate::tr!("ui-unpin-window") } else { crate::tr!("settings-keep-on-top") };
            pin = widgets::menu_action(ui, Some(if pinned { icon::PIN_OFF } else { icon::PIN }), label);
            if widgets::menu_action(ui, Some(icon::MAXIMIZE_2), crate::tr!("player-full-window")) {
                acts.push(Action::Mini(false));
            }
        });
    });
    if pin {
        app.mini.set_pinned(&resp.ctx, !pinned);
    }
    // Albums and artists open here; the window stays the size it is.
    for act in acts {
        match act {
            Action::Open(target @ (Target::Album(_) | Target::Artist(_) | Target::Playlist(_))) => app.floating.sheet.open(target),
            act => app.actions.push(act),
        }
    }
}

/// The lyrics. Timed ones move as the full player's do, the sung words lighting up and
/// the lines gliding on; others are a plain list.
fn lyrics_view(app: &mut App, ui: &mut Ui, area: Rect, track: Option<&Track>, now: f64) {
    let id = app.playing_track().map(|t| t.id.clone()).unwrap_or_default();
    // Lent out for the frame: drawing them needs the whole app.
    let held = app.lyrics.take();
    let found = held.as_ref().filter(|(v, _)| *v == id).and_then(|(_, set)| app.lyric_prefs.choose(&id, set).and_then(|p| set.get(p)));
    match found {
        Some(lyrics) if lyrics.sync != Sync::None => {
            let mut child = ui.new_child(egui::UiBuilder::new().scope_id(egui::Id::unique("float-lyrics")).max_rect(area));
            child.set_clip_rect(area);
            super::nowplaying::synced(app, &mut child, area, &id, lyrics, now, false, true);
        }
        Some(lyrics) => {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area).id_salt(("float-plain", &id)));
            child.set_clip_rect(area);
            egui::ScrollArea::vertical().id_salt(("float-plain", &id)).auto_shrink(false).show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                for text in lyrics.lines.iter().map(|l| l.text.trim()).filter(|t| !t.is_empty()) {
                    let g = ui.painter().layout(text.to_owned(), theme::bold(16.0), white(0.85), area.width() - 28.0);
                    let (rect, _) = ui.allocate_exact_size(vec2(area.width(), g.size().y), Sense::hover());
                    ui.painter().galley(rect.min + vec2(14.0, 0.0), g, white(0.85));
                }
            });
        }
        None => {
            let waiting = track.is_some() && !app.no_lyrics() && held.as_ref().is_none_or(|(v, _)| *v != id);
            let text = if waiting { crate::tr!("floating-loading") } else { crate::tr!("floating-no-lyrics") };
            ui.painter().text(area.center(), egui::Align2::CENTER_CENTER, text, theme::semibold(15.0), white(0.6));
        }
    }
    app.lyrics = held;
}

/// A row of a song: cover, title and a line under it. Whether it was clicked.
#[allow(clippy::too_many_arguments)]
fn song_row(ui: &mut Ui, id: egui::Id, thumbs: &[Thumb], title: &str, line: &str, soft: Color32, on: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::hover());
    let resp = named(ui.interact(rect, id, Sense::click()).union(resp), title).on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() || on {
        ui.painter().rect_filled(rect.shrink2(vec2(0.0, 2.0)), 10.0, white(if resp.hovered() { 0.12 } else { 0.08 }));
    }
    let art = Rect::from_min_size(rect.min + vec2(6.0, 6.0), Vec2::splat(40.0));
    widgets::paint_cover(ui, art, thumbs, 6.0, 1.0);
    let x = art.right() + 11.0;
    let w = (rect.right() - 8.0 - x).max(20.0);
    text_at(ui, pos2(x, rect.top() + 9.0), title, theme::semibold(13.5), Color32::WHITE, w);
    text_at(ui, pos2(x, rect.top() + 28.0), line, theme::regular(11.5), soft, w);
    resp.clicked()
}

fn queue_view(app: &mut App, ui: &mut Ui, area: Rect) {
    let from = app.queue.index.unwrap_or(0);
    let mut jump = None;
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area.shrink2(vec2(6.0, 0.0))));
    child.set_clip_rect(area);
    let count = app.queue.tracks.len().saturating_sub(from);
    if count == 0 {
        ui.painter().text(area.center(), egui::Align2::CENTER_CENTER, crate::tr!("floating-queue-empty"), theme::semibold(15.0), white(0.6));
        return;
    }
    child.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical().id_salt("float-queue").auto_shrink(false).show_rows(&mut child, 52.0, count, |ui, rows| {
        for n in rows {
            let i = from + n;
            let Some(t) = app.queue.tracks.get(i) else { continue };
            if song_row(ui, egui::Id::unique(("float-queued", i)), &t.thumbs, &t.title, &t.artist_line(), white(0.6), n == 0) {
                jump = Some(i);
            }
        }
    });
    if let Some(i) = jump {
        app.actions.push(Action::QueueJump(i));
    }
}

/// The year at the end of a release's "Album • Artist • 2026".
fn release_year(c: &Card) -> Option<u16> {
    c.subtitle.rsplit(" • ").next()?.trim().parse().ok().filter(|y| (1900..2200).contains(y))
}

/// The newest release: the latest year, the first listed of it.
fn latest(albums: &[Card]) -> Option<&Card> {
    albums.iter().enumerate().max_by_key(|(i, c)| (release_year(c), std::cmp::Reverse(*i))).map(|(_, c)| c)
}

/// Ask for the playing song's artist, once.
fn want_artist(app: &mut App, id: &str, now: f64) {
    if app.floating.artist.as_ref().is_some_and(|a| a.id == id) || app.artist.as_ref().is_some_and(|a| a.id == id) {
        return;
    }
    // Again only a minute later, if it never came.
    if app.floating.asked.as_ref().is_some_and(|(a, at)| a == id && now - at < 60.0) {
        return;
    }
    app.floating.asked = Some((id.to_owned(), now));
    app.backend.request(Req::Artist(id.to_owned()));
}

/// What the artist side shows, taken out so the app can be changed while it's drawn.
struct Shown {
    banner: Option<Thumb>,
    subscribers: Option<u64>,
    top: Vec<Track>,
    latest: Option<Card>,
}

fn artist_side(app: &mut App, ui: &mut Ui, r: Rect, track: Option<&Track>, now: f64) {
    let ctx = ui.ctx().clone();
    let radii = [0.0, RADIUS, RADIUS, 0.0];
    let heard = app.playing_track().cloned().or_else(|| track.cloned());
    let artist_id = heard.as_ref().and_then(|t| t.first_artist_id()).map(str::to_owned);
    let name = heard.as_ref().and_then(|t| t.artists.first()).map(|a| a.name.clone()).unwrap_or_default();
    if let Some(id) = &artist_id {
        want_artist(app, id, now);
    }
    let shown = artist_id.as_ref().and_then(|id| {
        let page = app.floating.artist.as_deref().filter(|a| &a.id == id).or(app.artist.as_ref().filter(|a| &a.id == id))?;
        Some(Shown { banner: page.banner.iter().max_by_key(|t| t.width).cloned(), subscribers: page.subscribers, top: page.top.clone(), latest: latest(&page.albums).cloned() })
    });

    // The colours come from the picture: blurred and deepened behind everything.
    let banner = shown.as_ref().and_then(|s| s.banner.clone());
    let covers = heard.as_ref().map(|t| t.thumbs.clone()).unwrap_or_default();
    let head = Rect::from_min_size(r.min, vec2(r.width(), (r.height() * 0.43).clamp(180.0, 340.0)));
    shape(ui, r, radii, &[], None, |_| Color32::from_rgb(14, 30, 58));
    let (picture, aspect) = match &banner {
        Some(b) => (loaded(ui, &b.url).map(|id| (id, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)))), b.width.max(1) as f32 / b.height.max(1) as f32),
        None => (big_cover(ui, &covers, 960), 1.0),
    };
    let blurred = match &banner {
        Some(b) => loaded(ui, &format!("{}{}", b.url, crate::images::SOFT)).map(|id| (id, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)))),
        None => soft_cover(ui, &covers),
    };
    if let Some((id, uv)) = blurred {
        shape(ui, r, radii, &[], Some((id, cropped(uv, aspect, r), r)), |_| Color32::WHITE);
    }
    let stops: Vec<f32> = steps(r.top(), r.bottom()).collect();
    shape(ui, r, radii, &stops, None, |y| shade(0.42 + 0.3 * smooth_step(head.bottom(), r.bottom(), y)));
    if let Some((id, uv)) = picture {
        let from = head.top() + head.height() * 0.45;
        let stops: Vec<f32> = steps(from, head.bottom()).collect();
        // A cover's face is near its middle; a wide banner's too.
        shape(ui, head, [0.0, RADIUS, 0.0, 0.0], &stops, Some((id, cropped(uv, aspect, head), head)), |y| white(1.0 - smooth_step(from, head.bottom(), y)));
    }
    let warm = theme::lerp_color(app.accent_color(), Color32::WHITE, 0.55);

    // Search, minimize and the full window.
    let c = pos2(r.left() + 28.0, r.top() + 28.0);
    let (resp, k) = disc(ui, c, 30.0, "search", crate::tr!("floating-search"));
    icon_at(ui, c, icon::SEARCH, 15.0 * k, Color32::WHITE);
    if resp.clicked() {
        app.floating.search.open();
    }
    window_buttons(app, ui, r);

    // Name and what's known of them.
    let mid = r.center().x;
    let w = r.width() - 32.0;
    let g = ui.painter().layout_no_wrap(name.clone(), theme::bold(28.0), Color32::WHITE);
    let nw = g.size().x.min(w);
    text_at(ui, pos2(mid - nw / 2.0, head.bottom() - 42.0), &name, theme::bold(28.0), Color32::WHITE, w);
    if let Some(s) = shown.as_ref().and_then(|s| s.subscribers) {
        ui.painter().text(pos2(mid, head.bottom() + 11.0), egui::Align2::CENTER_CENTER, format!("{} subscribers", compact(s)), theme::regular(12.5), warm);
    }

    // Info, play or pause, link.
    let by = head.bottom() + 62.0;
    let c = pos2(mid, by);
    let (resp, k) = spot(ui, c, Vec2::splat(52.0), "artist-play", if app.playing() { crate::tr!("ui-pause") } else { crate::tr!("ui-play") });
    ui.painter().circle_filled(c, 26.0 * k, Color32::WHITE);
    play_mark(app, ui, c, 0.68 * k, Color32::from_rgb(18, 24, 40), now);
    if resp.clicked() && heard.is_some() {
        app.toggle();
    }
    if let Some(id) = &artist_id {
        let c = pos2(mid - 62.0, by);
        let (resp, k) = disc(ui, c, 36.0, "info", crate::tr!("player-go-to-artist"));
        ui.painter().circle_stroke(c, 9.0 * k, Stroke::new(1.6, Color32::WHITE));
        ui.painter().circle_filled(c + vec2(0.0, -4.2 * k), 1.4 * k, Color32::WHITE);
        ui.painter().line_segment([c + vec2(0.0, -0.8 * k), c + vec2(0.0, 4.6 * k)], Stroke::new(2.0, Color32::WHITE));
        if resp.clicked() {
            app.floating.sheet.open(Target::Artist(id.clone()));
        }
        let c = pos2(mid + 62.0, by);
        let (resp, k) = disc(ui, c, 36.0, "link", crate::tr!("ui-copy-link"));
        icon_at(ui, c, icon::LINK, 17.0 * k, Color32::WHITE);
        if resp.clicked() {
            app.actions.push(Action::Share(Target::Artist(id.clone())));
        }
    }

    let (l, rt) = (r.left() + 14.0, r.right() - 14.0);
    let mut y = by + 44.0;
    let Some(shown) = shown else {
        let text = if artist_id.is_some() { crate::tr!("floating-loading") } else { crate::tr!("floating-no-artist") };
        ui.painter().text(pos2(mid, y + 40.0), egui::Align2::CENTER_CENTER, text, theme::semibold(13.5), white(0.65));
        return;
    };

    // The latest release.
    if let Some(card) = &shown.latest {
        let cr = Rect::from_min_max(pos2(l, y), pos2(rt, y + 80.0));
        let open = named(ui.interact(cr, egui::Id::unique("float-latest"), Sense::click()), &card.title).on_hover_cursor(egui::CursorIcon::PointingHand);
        let hover = theme::anim_bool(&ctx, "float-latest-h", open.hovered(), 0.15);
        ui.painter().rect_filled(cr, 17.0, white(0.10 + 0.05 * hover));
        ui.painter().rect_stroke(cr, 17.0, Stroke::new(1.0, white(0.10)), egui::StrokeKind::Inside);
        let art = Rect::from_min_size(cr.min + vec2(10.0, 10.0), Vec2::splat(60.0));
        widgets::paint_cover(ui, art, &card.thumbs, 8.0, 1.0);
        let x = art.right() + 12.0;
        let tw = (cr.right() - 58.0 - x).max(20.0);
        let year = release_year(card).map(|y| format!("{} · {y}", crate::tr!("floating-latest"))).unwrap_or_else(|| crate::tr!("floating-latest").to_owned());
        text_at(ui, pos2(x, cr.top() + 14.0), &year, theme::regular(11.5), warm, tw);
        text_at(ui, pos2(x, cr.top() + 31.0), &card.title, theme::semibold(14.0), Color32::WHITE, tw);
        let kind = card.subtitle.split(" • ").next().unwrap_or_default();
        text_at(ui, pos2(x, cr.top() + 51.0), kind, theme::regular(11.5), warm, tw);
        let c = pos2(cr.right() - 28.0, cr.center().y);
        let (play, k) = disc(ui, c, 34.0, "latest-play", crate::tr!("ui-play"));
        triangle(ui, c.x - 4.0 * k, c.y, 11.0 * k, 12.0 * k, true, Color32::WHITE);
        if play.clicked() {
            app.actions.push(Action::PlayCollection(card.target.clone(), false));
        } else if open.clicked() {
            app.floating.sheet.open(card.target.clone());
        }
        y = cr.bottom() + 14.0;
    }

    // Top songs.
    if shown.top.is_empty() || r.bottom() - y < 60.0 {
        return;
    }
    text_at(ui, pos2(l + 2.0, y), crate::tr!("nav-top-songs"), theme::bold(17.0), Color32::WHITE, rt - l);
    let list = Rect::from_min_max(pos2(r.left() + 8.0, y + 28.0), pos2(r.right() - 8.0, r.bottom() - 14.0));
    let mut play = None;
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list));
    child.set_clip_rect(list);
    child.spacing_mut().item_spacing.y = 0.0;
    let playing_id = heard.as_ref().map(|t| t.id.as_str());
    egui::ScrollArea::vertical().id_salt("float-top").auto_shrink(false).show_rows(&mut child, 52.0, shown.top.len(), |ui, rows| {
        for i in rows {
            let Some(t) = shown.top.get(i) else { continue };
            let line = t.album.as_ref().map_or_else(|| t.artist_line(), |a| a.name.clone());
            if song_row(ui, egui::Id::unique(("float-top", i)), &t.thumbs, &t.title, &line, warm, playing_id == Some(t.id.as_str())) {
                play = Some(i);
            }
        }
    });
    if let Some(i) = play {
        app.actions.push(Action::Play(shown.top, i));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_artist_side_shows_only_with_room_for_it() {
        let wide = Rect::from_min_size(Pos2::ZERO, SIZE);
        let (left, right) = split(wide);
        assert_eq!(left.right(), right.unwrap().left());
        assert!(left.width() >= MIN.x);
        let narrow = Rect::from_min_size(Pos2::ZERO, vec2(WIDE - 1.0, 600.0));
        assert_eq!(split(narrow), (narrow, None));
    }

    #[test]
    fn the_cover_stays_above_the_controls() {
        for size in [MIN, SIZE, MAX] {
            let side = Rect::from_min_size(Pos2::ZERO, size);
            let left = split(side).0;
            let cover = cover_rect(left);
            assert!(left.contains_rect(cover), "{size:?}");
            assert!(cover.bottom() <= left.bottom() - 262.0, "{size:?}");
        }
    }

    #[test]
    fn a_corner_pushes_the_side_in_only_near_its_end() {
        assert_eq!(inset(36.0, 0.0), 36.0);
        assert_eq!(inset(36.0, 36.0), 0.0);
        assert_eq!(inset(0.0, 0.0), 0.0);
        assert!(inset(36.0, 10.0) < inset(36.0, 5.0));
    }

    #[test]
    fn the_latest_release_is_the_newest_year_listed_first() {
        let card = |title: &str, sub: &str| Card { title: title.into(), subtitle: sub.into(), thumbs: Vec::new(), target: Target::Album(title.into()), round: false, links: Vec::new() };
        let all = [card("a", "Album • X • 2021"), card("b", "Album • X • 2025"), card("c", "Single • X • 2025"), card("d", "Single • X")];
        assert_eq!(latest(&all).map(|c| c.title.as_str()), Some("b"));
        assert_eq!(latest(&[]).map(|c| c.title.as_str()), None);
    }
}
