//! The tablet style player: the full player as one column (artwork, song, seek line,
//! transport, volume and the panel buttons) with lyrics or Up next beside it, the slim
//! floating bar, and the sing along slider. The artwork stands back while paused.

use egui::{Align2, Color32, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, pos2, vec2};

use super::widgets::{self, icon_at, named, text_at};
use super::{Action, App, NpTab, Repeat, fmt_time};
use crate::model::Track;
use crate::theme::{self, icon};

/// Everything under the artwork, and the room between them.
const CONTROLS_H: f32 = 300.0;
const GAP: f32 = 30.0;

fn white(a: f32) -> Color32 {
    theme::with_alpha(Color32::WHITE, a.clamp(0.0, 1.0))
}

/// A clickable place with hover and press animations (0 to 1).
fn spot(ui: &mut Ui, rect: Rect, name: &str) -> (Response, f32, f32) {
    let resp = named(ui.interact(rect, ui.scope_id().with(("ipad", name)), Sense::click()), name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15).clamp(0.0, 1.0);
    let down = theme::anim_bool(ui.ctx(), resp.id.with("down"), resp.is_pointer_button_down_on(), 0.18);
    widgets::focus_ring(ui, &resp, rect, rect.height() / 2.0);
    (resp, h, down)
}

/// A round button: a soft disc (always, or only under the pointer), solid white while
/// `on`. Returns its response and the colour and scale to draw its glyph in.
fn disc(ui: &mut Ui, center: Pos2, radius: f32, name: &str, rest: f32, on: bool) -> (Response, Color32, f32) {
    let (resp, h, down) = spot(ui, Rect::from_center_size(center, Vec2::splat(radius * 2.0)), name);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("on"), on, 0.25).clamp(0.0, 1.0);
    let scale = 1.0 - 0.1 * down;
    ui.painter().circle_filled(center, radius * scale, theme::lerp_color(white(rest + 0.1 * h), white(0.85), s));
    let ink = theme::lerp_color(white(0.85 + 0.15 * h), Color32::from_gray(40), s);
    (resp, ink, scale)
}

/// A rounded line that swells under the pointer. Returns the place (0 to 1) it's dragged
/// to or clicked at, and whether that's final.
fn line(ui: &mut Ui, rect: Rect, salt: &str, name: &str, value: f32) -> Option<(f32, bool)> {
    let resp = ui.interact(rect.expand2(vec2(0.0, 6.0)), ui.scope_id().with(("ipad-line", salt)), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::slider(true, f64::from(value), name));
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || resp.dragged(), 0.22);
    let bar = Rect::from_center_size(rect.center(), vec2(rect.width() * (1.0 + 0.015 * h), 7.0 + 5.0 * h));
    let radius = bar.height() / 2.0;
    ui.painter().rect_filled(bar, radius, white(0.22));
    let fill = bar.width() * value.clamp(0.0, 1.0);
    if fill > 0.5 {
        // Cut from the whole bar, so its left end keeps the bar's round.
        let clip = Rect::from_min_size(bar.min, vec2(fill, bar.height()));
        ui.painter().with_clip_rect(clip.intersect(ui.clip_rect())).rect_filled(bar, radius, white(0.7 + 0.3 * h));
    }
    let p = resp.interact_pointer_pos()?;
    let at = ((p.x - bar.left()) / bar.width()).clamp(0.0, 1.0);
    if resp.drag_stopped() || resp.clicked() {
        Some((at, true))
    } else if resp.dragged() {
        Some((at, false))
    } else {
        None
    }
}

/// The middle of the time row: singing along, else what the song is playing as. Click it
/// for the stream quality and the stereo effects.
fn badge(app: &mut App, ui: &mut Ui, center: Pos2, track: &Track) {
    let heard = app.playing_track().map_or(track.id.as_str(), |t| t.id.as_str());
    let label = crate::quality::of(heard);
    let mixing = app.audio.mix_progress().is_some();
    if mixing {
        super::pace::smooth(ui.ctx(), 33);
    }
    let text = if mixing {
        (if app.automix { crate::tr!("settings-automix") } else { crate::tr!("settings-crossfade-songs-short") }).to_owned()
    } else if app.stereo.sing > 0 {
        crate::tr!("player-sing").to_owned()
    } else {
        label.clone().unwrap_or_else(|| crate::tr!("player-sound").to_owned())
    };
    let g = ui.painter().layout_no_wrap(text, theme::semibold(11.0), white(0.75));
    let pill = Rect::from_center_size(center, g.size() + vec2(18.0, 7.0));
    let resp = named(ui.interact(pill.expand2(vec2(4.0, 6.0)), ui.scope_id().with("quality-badge"), Sense::click()), crate::tr!("player-sound-options")).on_hover_text(crate::tr!("player-sound-options")).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12).clamp(0.0, 1.0);
    if !widgets::liquid(ui, pill, pill.height() / 2.0, 3, None, h) {
        ui.painter().rect_filled(pill, 5.0, white(0.1 + 0.08 * h));
    }
    ui.painter().galley(center - g.size() / 2.0, g, white(0.75 + 0.2 * h));
    let screen = ui.ctx().content_rect();
    let available = (resp.rect.top() - screen.top()).max(screen.bottom() - resp.rect.bottom());
    widgets::menu_popup(&resp)
        .align(egui::RectAlign::TOP)
        .align_alternatives(&[egui::RectAlign::BOTTOM])
        .gap(6.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| sound_menu(app, ui, label.as_deref(), (available - 26.0).max(80.0)));
}

/// Stats for nerds: what the song arrives as and what the output device is open at. The
/// two differ when Windows resamples.
fn stats_rows(app: &App, ui: &mut Ui, now: Option<&str>) {
    widgets::menu_divider(ui);
    widgets::menu_heading(ui, crate::tr!("player-stats"));
    if let Some(now) = now {
        widgets::menu_heading(ui, &crate::tr!("player-stats-source", label = now));
    }
    if let Some((rate, channels)) = app.audio.output_format() {
        let khz = format!("{:.1}", f64::from(rate) / 1000.0);
        widgets::menu_heading(ui, &crate::tr!("player-stats-output", khz = khz.as_str(), channels = channels));
    }
    let device = app.output_device.as_ref().map_or_else(|| crate::tr!("player-stats-default-device").to_owned(), |(_, name)| name.clone());
    widgets::menu_heading(ui, &crate::tr!("player-stats-device", name = device.as_str()));
}

/// What the badge opens: how this song streams and the stereo effects, each one a real
/// setting that acts on the sound at once (the quality, from the next song).
fn sound_menu(app: &mut App, ui: &mut Ui, now: Option<&str>, max_height: f32) {
    widgets::menu_body(ui, 252.0);
    ui.spacing_mut().item_spacing.y = 1.0;
    // A popup is first measured 400 points tall; this one may use all the room there is.
    ui.set_max_height(max_height);
    egui::ScrollArea::vertical().max_height(max_height).auto_shrink([false, true]).show(ui, |ui| {
        sound_rows(app, ui, now);
        stats_rows(app, ui, now);
    });
}

#[derive(Default)]
pub(super) struct AddonQualityMenu {
    key: Option<(String, Vec<String>)>,
    loaded: Option<std::time::Instant>,
    pending: Option<crossbeam_channel::Receiver<Vec<crate::addons::remote::Quality>>>,
    choices: Vec<crate::addons::remote::Quality>,
}

fn addon_quality_rows(app: &mut App, ui: &mut Ui) {
    use crate::addons::remote;

    let sources: Vec<_> = remote::list().into_iter().filter(|source| source.enabled).collect();
    if sources.is_empty() || app.jam.active() || app.shown_video().is_some() {
        return;
    }
    let Some(track) = app.current().cloned() else { return };
    widgets::menu_divider(ui);
    let key = (track.id.clone(), sources.iter().map(|source| source.id.clone()).collect());
    let menu = &mut app.addon_quality_menu;
    if menu.key.as_ref() != Some(&key) || menu.loaded.is_some_and(|at| at.elapsed().as_secs() >= 120) {
        let (send, receive) = crossbeam_channel::bounded(1);
        let ctx = ui.ctx().clone();
        *menu = AddonQualityMenu { key: Some(key), pending: Some(receive), ..Default::default() };
        app.backend.spawn(async move {
            let _ = send.send(remote::qualities(&track, sources).await);
            ctx.request_repaint();
        });
    }
    if let Some(pending) = &menu.pending {
        match pending.try_recv() {
            Ok(choices) => menu.choices = choices,
            Err(crossbeam_channel::TryRecvError::Empty) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    widgets::menu_heading(ui, crate::tr!("player-addon-quality-loading"));
                });
                return;
            }
            Err(crossbeam_channel::TryRecvError::Disconnected) => {}
        }
        menu.pending = None;
        menu.loaded = Some(std::time::Instant::now());
    }
    if menu.choices.is_empty() {
        widgets::menu_heading(ui, crate::tr!("player-addon-quality-empty"));
        return;
    }
    let choices = menu.choices.clone();
    let mut addon = None;
    for choice in &choices {
        if addon != Some(choice.addon.as_str()) {
            widgets::menu_heading(ui, &choice.addon);
            addon = Some(choice.addon.as_str());
        }
        let label = if choice.label.is_empty() { crate::tr!("player-addon-quality-default") } else { &choice.label };
        if super::pages::mac_option_row(ui, label, app.playing_id() == Some(choice.track.id.as_str())).clicked() {
            app.select_addon_audio(Some(choice.track.clone()));
            ui.close();
        }
    }
}

/// The popup's rows: quality, stereo effects, the equalizer.
fn sound_rows(app: &mut App, ui: &mut Ui, now: Option<&str>) {
    use crate::audio::stereo::Crossfeed;
    use super::pages::mac_option_row;
    widgets::menu_heading(ui, crate::tr!("player-stream-quality"));
    if let Some(now) = now {
        widgets::menu_heading(ui, &crate::tr!("player-quality-now", label = now));
    }
    let addon_override = app.playing_as().is_some_and(|t| crate::addons::remote::is_remote(&t.id));
    if app.current_id().is_some_and(crate::addons::remote::is_remote) {
        if mac_option_row(ui, crate::tr!("player-addon-quality-default"), !addon_override).clicked() && addon_override {
            app.select_addon_audio(None);
        }
    } else {
        for (high, name) in [(true, crate::tr!("player-quality-high")), (false, crate::tr!("player-quality-standard"))] {
            if mac_option_row(ui, name, !addon_override && app.high_quality == high).clicked() {
                if app.high_quality != high {
                    app.high_quality = high;
                }
                if addon_override {
                    app.select_addon_audio(None);
                }
            }
        }
        widgets::menu_heading(ui, crate::tr!("player-quality-note"));
    }
    addon_quality_rows(app, ui);
    widgets::menu_divider(ui);
    widgets::menu_heading(ui, crate::tr!("player-stereo-effects"));
    let before = app.stereo;
    if !app.stereo.mono && mac_option_row(ui, crate::tr!("settings-spatial"), app.stereo.wide).clicked() {
        app.stereo.wide = !app.stereo.wide;
    }
    if mac_option_row(ui, crate::tr!("settings-mono-audio"), app.stereo.mono).clicked() {
        app.stereo.mono = !app.stereo.mono;
    }
    if !app.stereo.mono {
        widgets::menu_heading(ui, crate::tr!("settings-headphone-crossfeed"));
        for c in Crossfeed::ALL {
            if mac_option_row(ui, c.label(), c == app.stereo.crossfeed).clicked() {
                app.stereo.crossfeed = c;
            }
        }
    }
    widgets::menu_heading(ui, crate::tr!("settings-balance"));
    let mut b = f32::from(app.stereo.balance);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        // Its value (Centre, L 20, R 35) and back to the middle on a double-click, as in Settings.
        let text = match b as i32 {
            0 => crate::tr!("settings-centre").to_owned(),
            v if v < 0 => format!("L {}", -v),
            v => format!("R {v}"),
        };
        let g = widgets::galley(ui, &text, theme::semibold(12.0), theme::text(), 60.0);
        let (rect, _) = ui.allocate_exact_size(vec2(50.0, 26.0), egui::Sense::hover());
        ui.painter().galley(pos2(rect.right() - g.size().x, rect.center().y - g.size().y / 2.0), g, theme::text());
        if super::pages::slider_track(ui, &mut b, (-100.0, 100.0, 5.0), Some(0.0), 168.0, &crate::tr!("settings-balance")).changed() {
            app.stereo.balance = b as i8;
        }
    });
    if app.stereo != before {
        app.audio.set_stereo(app.stereo);
    }
    // The equalizer: on or off, a preset, and the ten bands.
    widgets::menu_divider(ui);
    widgets::menu_heading(ui, crate::tr!("settings-equalizer"));
    if mac_option_row(ui, crate::tr!("player-eq-on"), app.eq_on).clicked() {
        app.eq_on = !app.eq_on;
        app.set_eq();
    }
    if app.eq_on {
        for (name, gains) in &crate::audio::eq::PRESETS {
            if mac_option_row(ui, name, app.eq_gains == *gains).clicked() {
                app.eq_gains = *gains;
                app.set_eq();
            }
        }
        if super::pages::eq_bands(ui, &mut app.eq_gains) {
            app.set_eq();
        }
    }
}

/// The artwork behind the player on its own (`solo` 1): filling the window, sharp at the
/// top and softening into a blur where the controls are, which start `CONTROLS_H` above
/// `bottom`. It gives way to the moving backdrop as a panel comes in.
pub(super) fn stage(ui: &Ui, track: &Track, bottom: f32, solo: f32) {
    use super::floating::{big_cover, cropped, shade, shape, smooth_step, soft_cover, steps};
    if solo <= 0.001 {
        return;
    }
    if solo >= 0.999 {
        let frame = ui.ctx().cumulative_frame_nr();
        ui.ctx().data_mut(|d| d.insert_temp(still_id(), frame));
    }
    let full = ui.ctx().content_rect();
    let flat = [0.0; 4];
    shape(ui, full, flat, &[], None, |_| theme::with_alpha(Color32::BLACK, 0.94 * solo));
    if let Some((id, uv)) = soft_cover(ui, &track.thumbs) {
        shape(ui, full, flat, &[], Some((id, cropped(uv, 1.0, full), full)), |_| Color32::WHITE.gamma_multiply(solo));
    }
    let controls = bottom - CONTROLS_H;
    let to = (controls + 50.0).min(full.bottom());
    let from = (controls - 220.0).max(full.top() + full.height() * 0.2).min(to - 60.0);
    // The largest the picture comes.
    if let Some((id, uv)) = big_cover(ui, &track.thumbs, 1200) {
        let sharp = Rect::from_min_max(full.min, pos2(full.right(), to));
        let bends: Vec<f32> = steps(from, to).collect();
        shape(ui, sharp, flat, &bends, Some((id, cropped(uv, 1.0, full), full)), |y| Color32::WHITE.gamma_multiply(solo * (1.0 - smooth_step(from, to, y))));
    }
    // Shade for the buttons along the top and the words below.
    let low = (controls - 90.0).max(full.top() + 100.0);
    let bends: Vec<f32> = steps(full.top(), full.top() + 100.0).chain(steps(low, full.bottom())).collect();
    shape(ui, full, flat, &bends, None, |y| {
        let top = 0.32 * (1.0 - smooth_step(full.top(), full.top() + 100.0, y));
        shade(solo * (top + 0.55 * smooth_step(low, full.bottom(), y)))
    });
}

/// The last frame the artwork alone filled the window.
fn still_id() -> egui::Id {
    egui::Id::unique("ipad-stage-still")
}

/// Whether the artwork alone filled the window last frame: a still picture, with nothing
/// behind it to see moving.
pub(super) fn still(ctx: &egui::Context) -> bool {
    let now = ctx.cumulative_frame_nr();
    ctx.data(|d| d.get_temp::<u64>(still_id())).is_some_and(|f| f + 1 >= now)
}

/// Where the artwork's square goes in `area`: its side while playing, and its top.
fn art_slot(area: Rect) -> (f32, f32) {
    let side = (area.height() - CONTROLS_H - GAP - 56.0).min(area.width() * 0.94).clamp(150.0, 620.0);
    let top = area.top() + ((area.height() - side - GAP - CONTROLS_H) / 2.0).max(0.0);
    (side, top)
}

/// Draw the column in `area`, centred in it.
/// `bleed`: how far the artwork has spread to fill the window behind it ([`stage`]), the
/// square cover gone and the controls down at the bottom.
pub(super) fn player(app: &mut App, ui: &mut Ui, area: Rect, track: &Track, now: f64, bleed: f32) {
    let (side, top) = art_slot(area);
    let width = egui::lerp(side.max(340.0)..=side.max(560.0), bleed).min(area.width() - 24.0 * bleed);
    let mid = area.center().x;
    let playing = app.playing() || app.buffering;

    // The artwork: full while playing, set back while paused, and growing out of the
    // bar's as the player opens.
    let p = theme::anim_bool_timed(ui.ctx(), "ipad-art-playing", playing, 0.6);
    let scale = 0.76 + 0.24 * p;
    let slot = Rect::from_min_size(pos2(mid - side / 2.0, top), Vec2::splat(side));
    let art = Rect::from_center_size(slot.center(), slot.size() * scale);
    let radius = (side * 0.028).clamp(8.0, 16.0);
    let frame = ui.ctx().cumulative_frame_nr();
    // Filling the window, the bar's cover grows into all of it.
    let screen = ui.ctx().content_rect();
    let flown = if bleed > 0.5 { (Rect::from_center_size(screen.center(), Vec2::splat(screen.width().max(screen.height()))), 0.0) } else { (art, radius) };
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("ipad-np-art"), (flown.0, flown.1, frame)));
    // The square cover makes way for the full one.
    let shown = (1.0 - bleed).clamp(0.0, 1.0);
    // Opening or closing, the cover is drawn on its way from or to the bar instead.
    let away = super::nowplaying::in_flight(ui.ctx());
    // Rustle's own motion: the cover stays sharp and still, and two soft fields of its
    // colour drift slowly behind it. They settle when paused, and stay put with Reduce
    // motion. Not over a plain-colour theme (Rustle Black): there the colour is a muddy
    // blot on the black.
    let fields = app.look().background.mode != crate::preset::BgMode::Solid;
    let k = theme::anim_bool_timed(ui.ctx(), "art-depth", fields && playing && theme::motion() > 0.0, 1.8).clamp(0.0, 1.0);
    let t = now as f32;
    let wave = |secs: f32| (t * std::f32::consts::TAU / secs).sin();
    if k > 0.0 && shown > 0.001 {
        super::pace::smooth(ui.ctx(), 33);
    }
    let [r, g, b, _] = app.accent.to_array();
    // A shadow's own offset is whole points, which would step: the shape moves instead.
    let drift = |x: f32, y: f32| vec2(x * k, 8.0 + y * k);
    for (offset, color, alpha, spread) in [
        (drift(34.0 * wave(19.0), 22.0 * wave(29.0)), app.accent, 0.16 + 0.22 * p.clamp(0.0, 1.0), 12),
        (drift(-42.0 * wave(23.0), -30.0 * wave(17.0)), Color32::from_rgb(b, r, g), 0.18 * k, 22),
    ]
    .into_iter()
    .filter(|_| fields && !away && shown > 0.001)
    {
        let glow = egui::epaint::Shadow { offset: [0, 0], blur: 255, spread, color: theme::with_alpha(color, alpha * shown) };
        ui.painter().add(glow.as_shape(art.translate(offset), egui::CornerRadius::same(radius as u8)));
    }
    if !away && shown > 0.001 {
        let mut cover = ui.new_child(egui::UiBuilder::new().max_rect(ui.max_rect()));
        cover.multiply_opacity(shown);
        widgets::soft_shadow(&cover, art.translate(vec2(0.0, 12.0)), radius, 34.0, 0.3);
        widgets::paint_cover_px(&cover, art, &track.thumbs, radius, 1.0, (side * ui.ctx().pixels_per_point()) as u32);
    }

    let left = mid - width / 2.0;
    let right = mid + width / 2.0;
    let mut y = egui::lerp(slot.bottom() + GAP..=area.bottom() - CONTROLS_H, bleed);

    // Title and artist, with the heart and the song's menu at the end.
    text_at(ui, pos2(left, y), &track.title, theme::bold(21.0), Color32::WHITE, width - 100.0);
    let byline = track.artist_line();
    widgets::linked_text(ui, pos2(left, y + 29.0), &byline, &track.artists, theme::regular(17.5), white(0.65), width - 100.0, &mut app.actions);
    let liked = app.liked.contains(&track.id);
    let heart = pos2(right - 62.0, y + 24.0);
    let (resp, ink, scale) = disc(ui, heart, 18.0, crate::tr!("ui-like"), 0.1, liked);
    icon_at(ui, heart, if liked { icon::HEART_FILL } else { icon::HEART }, 18.0 * scale, ink);
    if resp.clicked() {
        app.actions.push(Action::Like(track.clone(), !liked));
    }
    let more_at = Rect::from_center_size(pos2(right - 18.0, y + 24.0), Vec2::splat(36.0));
    ui.painter().circle_filled(more_at.center(), 18.0, white(0.1));
    let more = widgets::more_button(ui, more_at, ui.scope_id().with("ipad-more"), crate::tr!("ui-song-options"));
    widgets::menu_popup(&more).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| widgets::song_menu(ui, track, liked, None, &mut app.actions));
    y += 72.0;
    // The seek line, with the time gone, the quality and the time left under it.
    let status = app.audio.status.clone();
    let total = status.duration().map(|d| d.as_secs_f32()).or(track.duration.map(|d| d as f32)).unwrap_or(0.0);
    let pos = app.seek_drag.unwrap_or(status.position_smooth().as_secs_f32()).min(total.max(0.0));
    let seek = Rect::from_min_size(pos2(left, y), vec2(width, 12.0));
    if let Some((at, done)) = line(ui, seek, "seek", crate::tr!("ui-seek"), if total > 0.0 { pos / total } else { 0.0 })
        && total > 0.0
    {
        if done {
            app.seek_drag = None;
            app.actions.push(Action::Seek(at * total));
        } else {
            app.seek_drag = Some(at * total);
        }
    }
    let time = theme::semibold(11.5);
    widgets::time_at(ui, pos2(left, y + 26.0), Align2::LEFT_CENTER, &fmt_time(pos as u32), time.clone(), white(0.6));
    let remaining = format!("-{}", fmt_time((total - pos).max(0.0) as u32));
    widgets::time_at(ui, pos2(right, y + 26.0), Align2::RIGHT_CENTER, &remaining, time, white(0.6));
    badge(app, ui, pos2(mid, y + 26.0), track);
    y += 74.0;

    // Back, play or pause, forward.
    let spread = (width * 0.29).min(190.0);
    let back = pos2(mid - spread, y);
    let (resp, ink, scale) = disc(ui, back, 30.0, crate::tr!("ui-previous"), 0.0, false);
    icon_at(ui, back, icon::SKIP_BACK, 44.0 * scale, ink);
    if super::seek_wheel::skip_or_wind(app, ui.ctx(), &resp, true) {
        app.prev();
    }
    let center = pos2(mid, y);
    let name = if playing { crate::tr!("ui-pause") } else { crate::tr!("ui-play") };
    let (resp, ink, scale) = disc(ui, center, 36.0, name, 0.0, false);
    let morph = theme::anim_bool(ui.ctx(), "ipad-play-morph", playing, 0.22);
    if app.buffering {
        // A turning arc while the song loads.
        let from = now as f32 * 6.0;
        let arc = (0..20).map(|i| {
            let t = from + i as f32 * 0.22;
            center + vec2(t.cos(), t.sin()) * 16.0
        });
        ui.painter().add(Shape::line(arc.collect(), Stroke::new(3.0, Color32::WHITE)));
        super::pace::smooth(ui.ctx(), 33);
    } else if morph > 0.5 {
        icon_at(ui, center, icon::PAUSE, 52.0 * scale * (2.0 * morph - 1.0).clamp(0.5, 1.1), ink);
    } else {
        icon_at(ui, center + vec2(3.0, 0.0), icon::PLAY, 50.0 * scale * (1.0 - 2.0 * morph).clamp(0.5, 1.1), ink);
    }
    if resp.clicked() {
        app.toggle();
    }
    let forward = pos2(mid + spread, y);
    let (resp, ink, scale) = disc(ui, forward, 30.0, crate::tr!("ui-next"), 0.0, false);
    icon_at(ui, forward, icon::SKIP_FORWARD, 44.0 * scale, ink);
    if super::seek_wheel::skip_or_wind(app, ui.ctx(), &resp, false) {
        app.next();
    }
    y += 68.0;

    // Volume between a quiet and a loud speaker.
    let vol = app.audio.volume();
    icon_at(ui, pos2(left + 8.0, y), if vol == 0.0 { icon::VOLUME_X } else { icon::SPEAKER }, 15.0, white(0.65));
    icon_at(ui, pos2(right - 10.0, y), icon::VOLUME_2, 17.0, white(0.65));
    let track_r = Rect::from_min_max(pos2(left + 30.0, y - 6.0), pos2(right - 34.0, y + 6.0));
    if let Some((at, _)) = line(ui, track_r, "volume", crate::tr!("ui-volume"), vol) {
        app.audio.set_volume(at);
    }
    y += 58.0;

    // Lyrics, where it plays, and Up next.
    let step = (width * 0.31).min(210.0);
    let lyrics_on = app.np_tab == NpTab::Lyrics && !app.no_lyrics();
    let at = pos2(mid - step, y);
    let (resp, ink, _) = disc(ui, at, 22.0, crate::tr!("settings-lyrics"), 0.0, lyrics_on);
    icon_at(ui, at, icon::QUOTE_BUBBLE, 21.0, if lyrics_on { ink } else { white(0.65) });
    if resp.clicked() {
        app.np_tab = if lyrics_on { NpTab::Art } else { NpTab::Lyrics };
    }
    let airplay = app.output_device.as_ref().is_some_and(|(id, _)| id.starts_with(crate::airplay::PREFIX));
    let at = pos2(mid, y);
    let (out, ink, _) = disc(ui, at, 22.0, crate::tr!("settings-output-device"), 0.0, airplay);
    icon_at(ui, at, icon::MONITOR_SPEAKER, 20.0, if airplay { ink } else { white(0.65) });
    let popup = widgets::menu_popup(&out).align(egui::RectAlign::TOP).align_alternatives(&[egui::RectAlign::BOTTOM]);
    super::pages::output_device_menu(app, &out, popup, 300.0, &crate::airplay::speakers());
    let queue_on = app.np_tab == NpTab::UpNext;
    let at = pos2(mid + step, y);
    let (resp, ink, _) = disc(ui, at, 22.0, crate::tr!("ui-queue"), 0.0, queue_on);
    icon_at(ui, at, icon::LIST_BULLET, 21.0, if queue_on { ink } else { white(0.65) });
    if resp.clicked() {
        app.np_tab = if queue_on { NpTab::Art } else { NpTab::UpNext };
    }
    // The line moves while the music does: a pixel or so a second, so a few frames do.
    if app.playing() {
        super::pace::repaint_after(ui.ctx(), std::time::Duration::from_millis(200));
    }
}

/// Singing along, at the lower right of the lyrics: a mic button that grows upward into a
/// tall glass slider under the pointer. Click it to turn the voice down or back up; drag
/// up the slider for less of the voice.
pub(super) fn sing_slider(app: &mut App, ui: &mut Ui) {
    const FULL: u8 = 100;
    const D: f32 = 46.0;
    const TRACK: f32 = 124.0;
    let screen = ui.ctx().content_rect();
    let on = app.stereo.sing > 0;
    let before = app.stereo.sing;
    let id = ui.scope_id().with("sing");
    let rest = Rect::from_min_size(pos2(screen.right() - 79.0, screen.bottom() - 153.0), Vec2::splat(D));
    let tall = rest.with_min_y(rest.top() - TRACK);
    let (pointer, now) = ui.input(|i| (i.pointer.hover_pos(), i.time));
    let opened: f32 = ui.ctx().data(|d| d.get_temp(id.with("was-open"))).unwrap_or(0.0);
    // The whole slider holds it open once it's up; only the button opens it.
    let hovered = pointer.is_some_and(|p| if opened > 0.0 { tall.expand(10.0).contains(p) } else { rest.expand(4.0).contains(p) });
    let held = ui.ctx().is_being_dragged(id);
    // Stays up a moment after a change, to show where the voice is.
    let changed: f64 = ui.ctx().data(|d| d.get_temp(id.with("changed"))).unwrap_or(f64::MIN);
    let lingering = now - changed < 1.6;
    if lingering {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(1.6 - (now - changed)));
    }
    let open = theme::anim_bool(ui.ctx(), id.with("open"), hovered || held || lingering, 0.28).clamp(0.0, 1.0);
    ui.ctx().data_mut(|d| d.insert_temp(id.with("was-open"), open));
    let rect = rest.with_min_y(rest.top() - TRACK * open);
    let name = crate::tr!("player-sing-along");
    let mut resp = named(ui.interact(rect, id, Sense::click_and_drag()), name).on_hover_cursor(egui::CursorIcon::PointingHand);
    if open <= 0.0 && !on {
        resp = resp.on_hover_text(crate::tr!("player-sing-hint"));
    }
    resp.widget_info(|| egui::WidgetInfo::slider(true, f64::from(app.stereo.sing), name));

    let painter = ui.painter().clone();
    if let Some(look) = crate::preset::active().app.glass.menu.filter(|_| crate::shader::glass_ready()) {
        crate::shader::frost(&painter, rect, crate::shader::Frost { look, radius: D / 2.0, opacity: 1.0, fade: 0.0, lens: true });
    }
    painter.rect_filled(rect, D / 2.0, white(0.14));
    // The slider's white rises from the button; closed and on, the button alone is lit.
    let level = f32::from(app.stereo.sing) / f32::from(FULL);
    let lit = theme::anim_bool(ui.ctx(), id.with("on"), on, 0.2).clamp(0.0, 1.0);
    if lit > 0.0 {
        let h = D + (rect.height() - D) * level;
        let clip = Rect::from_min_max(pos2(rect.left(), rect.bottom() - h), rect.max);
        painter.with_clip_rect(clip.intersect(ui.clip_rect())).rect_filled(rect, D / 2.0, white(0.92 * lit));
    }
    let glyph = pos2(rect.center().x, rect.bottom() - D / 2.0);
    let ink = theme::lerp_color(white(0.95), Color32::from_gray(35), lit);
    icon_at(ui, glyph, icon::MIC_VOCAL, 20.0, ink);
    icon_at(ui, glyph + vec2(-10.0, -9.0), icon::SPARKLES, 9.0, ink);

    if let Some(p) = resp.interact_pointer_pos()
        && (resp.dragged() || resp.clicked())
    {
        let on_button = p.y > rect.bottom() - D;
        if resp.clicked() && on_button {
            app.stereo.sing = if on { 0 } else { 80 };
        } else if open > 0.5 {
            let v = ((rect.bottom() - D / 2.0 - p.y) / (rect.height() - D).max(1.0)).clamp(0.0, 1.0);
            app.stereo.sing = (v * f32::from(FULL)).round() as u8;
        }
        ui.ctx().data_mut(|d| d.insert_temp(id.with("changed"), now));
    }
    // The audio has to be told: Settings only does it while it's open.
    if app.stereo.sing != before {
        app.audio.set_stereo(app.stereo);
    }
}

/// One of the wide buttons over Up next.
fn wide_pill(ui: &mut Ui, rect: Rect, name: &str, on: bool) -> (Response, Color32) {
    let (resp, h, down) = spot(ui, rect, name);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("on"), on, 0.25).clamp(0.0, 1.0);
    let r = Rect::from_center_size(rect.center(), rect.size() * (1.0 - 0.05 * down));
    // The same glass as every other pill; lit, it's washed with the accent.
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let round = r.height() / 2.0;
    if !widgets::liquid(ui, r, round, 2, None, h) {
        ui.painter().rect_filled(r, round, white(0.1 + 0.08 * h));
    }
    if s > 0.0 {
        ui.painter().rect_filled(r, round, theme::with_alpha(accent, (0.3 + 0.08 * h) * s));
        ui.painter().rect_stroke(r, round, Stroke::new(1.0, theme::with_alpha(theme::lerp_color(accent, Color32::WHITE, 0.35), 0.8 * s)), egui::StrokeKind::Inside);
    }
    (resp.on_hover_text(name), theme::lerp_color(white(0.85), Color32::WHITE, s))
}

/// Over Playing Next, as the Mac has it: AutoPlay (lit when on) and the transition button
/// at the top right, a Clear link, and what's playing from. In the full player, with
/// `modes`, shuffle and repeat go at the left too.
pub(super) fn queue_head(app: &mut App, ui: &mut Ui, modes: bool) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
    let pill = |ui: &mut Ui, at: Rect, name: &str, on: bool| {
        let (resp, ink) = wide_pill(ui, at, name, on);
        (resp, ink)
    };
    if modes {
        let at = Rect::from_min_size(pos2(row.left(), row.top() + 3.0), vec2(46.0, 32.0));
        let (resp, ink) = pill(ui, at, crate::tr!("ui-shuffle"), app.queue.shuffled());
        icon_at(ui, at.center(), icon::SHUFFLE, 16.0, ink);
        if resp.clicked() {
            app.toggle_shuffle();
        }
        let (glyph, on) = match app.queue.repeat {
            Repeat::Off => (icon::REPEAT, false),
            Repeat::All => (icon::REPEAT, true),
            Repeat::One => (icon::REPEAT_1, true),
        };
        let at = at.translate(vec2(54.0, 0.0));
        let (resp, ink) = pill(ui, at, crate::tr!("ui-repeat"), on);
        icon_at(ui, at.center(), glyph, 16.0, ink);
        if resp.clicked() {
            app.queue.repeat = app.queue.repeat.next();
        }
    }
    // Right to left: the transition button, then AutoPlay.
    let label = crate::tr!("settings-crossfade-songs-short");
    let g = ui.painter().layout_no_wrap(label.to_owned(), theme::semibold(12.5), Color32::WHITE);
    let w = g.size().x + 26.0;
    let at = Rect::from_min_size(pos2(row.right() - w, row.top() + 3.0), vec2(w, 32.0));
    let (resp, ink) = pill(ui, at, crate::tr!("settings-crossfade-songs"), app.crossfade);
    ui.painter().galley_with_override_text_color(at.center() - g.size() / 2.0, g, ink);
    if resp.clicked() {
        app.crossfade = !app.crossfade;
        app.set_crossfade();
        app.audio.set_automix(app.automix);
    }
    let auto = Rect::from_min_size(pos2(at.left() - 8.0 - 46.0, row.top() + 3.0), vec2(46.0, 32.0));
    let (resp, ink) = pill(ui, auto, crate::tr!("ui-auto-similar"), app.autoplay);
    infinity(ui, auto.center(), ink);
    if resp.clicked() {
        app.autoplay = !app.autoplay;
    }
    ui.add_space(8.0);
    // What it's playing from, and Clear.
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    if let Some((label, name, _)) = app.playing_from() {
        text_at(ui, line.min, &format!("{label} {name}"), theme::regular(12.5), theme::text_dim(), line.width() - 70.0);
    }
    if app.queue.tracks.len() > usize::from(app.queue.index.is_some()) {
        let clear = crate::tr!("ui-clear-short");
        let g = ui.painter().layout_no_wrap(clear.to_owned(), theme::semibold(12.5), app.accent_color());
        let at = Rect::from_min_size(pos2(line.right() - g.size().x - 6.0, line.top() - 3.0), g.size() + vec2(12.0, 6.0));
        let resp = named(ui.interact(at, ui.scope_id().with("queue-clear"), Sense::click()), crate::tr!("ui-clear-queue")).on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.painter().galley(at.center() - g.size() / 2.0, g, theme::ink(app.accent_color()));
        if resp.clicked() {
            app.actions.push(Action::QueueClear);
        }
    }
    ui.add_space(6.0);
}
/// Two loops side by side.
fn infinity(ui: &Ui, c: Pos2, color: Color32) {
    let points: Vec<Pos2> = (0..48)
        .map(|i| {
            let t = i as f32 / 48.0 * std::f32::consts::TAU;
            let d = 1.0 + t.sin() * t.sin();
            c + vec2(11.0 * t.cos() / d, 11.0 * t.sin() * t.cos() / d * 1.25)
        })
        .collect();
    ui.painter().add(Shape::closed_line(points, Stroke::new(1.8, color)));
}

/// The floating playback bar, as in Music on the Mac: shuffle, previous, play, next and
/// repeat at the left; the song in the middle (artwork, title, artist, a line that
/// seeks); lyrics, Playing Next and volume at the right, with the song's menu.
pub(super) fn bar(app: &mut App, ui: &mut Ui) {
    let full = ui.max_rect();
    // A click on the bar's own space opens or closes the player, as the artwork does.
    let open = ui.interact(full, ui.scope_id().with("bar-np"), Sense::click());
    if open.clicked() {
        app.actions.push(Action::OpenNowPlaying(!app.np_open));
    }
    // The wheel over the bar turns the volume.
    let wheel = ui.input(|i| i.smooth_scroll_delta.y);
    if open.contains_pointer() && wheel != 0.0 {
        app.audio.set_volume((app.audio.volume() + wheel / 600.0).clamp(0.0, 1.0));
    }
    super::bar_swipe::swipe(app, ui.ctx(), full, "bar", None);
    let Some(track) = app.current().cloned() else { return };
    let ink = theme::text();
    let accent = app.accent_color();
    let cy = full.center().y;

    let button = |ui: &mut Ui, at: Pos2, name: &str| {
        let (resp, h, down) = spot(ui, Rect::from_center_size(at, Vec2::splat(36.0)), name);
        ui.painter().circle_filled(at, 18.0 * (1.0 - 0.1 * down), theme::glass(0.1 * h));
        (resp, 1.0 - 0.12 * down)
    };

    // Left: the transport.
    let x0 = full.left() + 30.0;
    let at = |i: f32| pos2(x0 + 38.0 * i, cy);
    let (glyph, on) = match app.queue.repeat {
        Repeat::Off => (icon::REPEAT, false),
        Repeat::All => (icon::REPEAT, true),
        Repeat::One => (icon::REPEAT_1, true),
    };
    let (resp, s) = button(ui, at(0.0), crate::tr!("ui-shuffle"));
    icon_at(ui, at(0.0), icon::SHUFFLE, 17.0 * s, if app.queue.shuffled() { accent } else { ink });
    if resp.clicked() {
        app.toggle_shuffle();
    }
    let (resp, s) = button(ui, at(1.0), crate::tr!("ui-previous"));
    icon_at(ui, at(1.0), icon::SKIP_BACK, 24.0 * s, ink);
    if super::seek_wheel::skip_or_wind(app, ui.ctx(), &resp, true) {
        app.prev();
    }
    let playing = app.playing() || app.buffering;
    let (resp, s) = button(ui, at(2.0), if playing { crate::tr!("ui-pause") } else { crate::tr!("ui-play") });
    icon_at(ui, at(2.0), if playing { icon::PAUSE } else { icon::PLAY }, 30.0 * s, ink);
    if resp.clicked() {
        app.toggle();
    }
    let (resp, s) = button(ui, at(3.0), crate::tr!("ui-next"));
    icon_at(ui, at(3.0), icon::SKIP_FORWARD, 24.0 * s, ink);
    if super::seek_wheel::skip_or_wind(app, ui.ctx(), &resp, false) {
        app.next();
    }
    let (resp, s) = button(ui, at(4.0), crate::tr!("ui-repeat"));
    icon_at(ui, at(4.0), glyph, 17.0 * s, if on { accent } else { ink });
    if resp.clicked() {
        app.queue.repeat = app.queue.repeat.next();
    }
    let left_end = x0 + 38.0 * 4.0 + 22.0;

    // Right: lyrics, Playing Next, volume, the song's menu.
    let wide = full.width() > 900.0;
    let mut rx = full.right() - 28.0;
    let more_at = pos2(rx, cy);
    let liked = app.liked.contains(&track.id);
    let more = widgets::more_button(ui, Rect::from_center_size(more_at, Vec2::splat(32.0)), ui.scope_id().with("bar-more"), crate::tr!("ui-song-options"));
    widgets::menu_popup(&more).align(egui::RectAlign::TOP_END).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        widgets::song_menu(ui, &track, liked, None, &mut app.actions);
        widgets::menu_divider(ui);
        if widgets::menu_action(ui, Some(icon::PICTURE_IN_PICTURE), if cfg!(target_os = "macos") { crate::tr!("ui-mini-shortcut-macos") } else { crate::tr!("ui-mini-shortcut") }) {
            app.actions.push(Action::Mini(true));
        }
    });
    rx -= 40.0;
    let vol = app.audio.volume();
    let glyph = if vol == 0.0 { icon::VOLUME_X } else if vol < 0.5 { icon::VOLUME_1 } else { icon::VOLUME_2 };
    if wide {
        let slider = Rect::from_min_max(pos2(rx - 92.0, cy - 10.0), pos2(rx, cy + 10.0));
        super::shell::volume_slider(app, ui, slider, "bar-vol");
        icon_at(ui, pos2(rx - 108.0, cy), glyph, 16.0, theme::text_dim());
        rx -= 130.0;
    } else {
        let at = pos2(rx - 8.0, cy);
        let (resp, s) = button(ui, at, crate::tr!("ui-volume"));
        icon_at(ui, at, glyph, 18.0 * s, ink);
        widgets::menu_popup(&resp).align(egui::RectAlign::TOP).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            widgets::menu_body(ui, 200.0);
            let (r, _) = ui.allocate_exact_size(vec2(200.0, 32.0), Sense::hover());
            super::shell::volume_slider(app, ui, r.shrink2(vec2(12.0, 6.0)), "bar-pop");
        });
        rx -= 44.0;
    }
    // Where it plays: this PC's devices and the speakers found, in a glass popover.
    if wide {
        let at = pos2(rx - 4.0, cy);
        let airplay = app.output_device.as_ref().is_some_and(|(id, _)| id.starts_with(crate::airplay::PREFIX));
        let (resp, s) = button(ui, at, crate::tr!("settings-output-device"));
        icon_at(ui, at, icon::MONITOR_SPEAKER, 19.0 * s, if airplay { accent } else { ink });
        let popup = widgets::menu_popup(&resp).align(egui::RectAlign::TOP).align_alternatives(&[egui::RectAlign::BOTTOM]);
        super::pages::output_device_menu(app, &resp, popup, 300.0, &crate::airplay::speakers());
        rx -= 38.0;
    }
    let at = pos2(rx - 4.0, cy);
    let queue_on = app.queue_shown();
    let (resp, s) = button(ui, at, crate::tr!("ui-up-next"));
    icon_at(ui, at, icon::LIST_BULLET, 19.0 * s, if queue_on { accent } else { ink });
    if resp.clicked() {
        app.toggle_queue();
    }
    rx -= 38.0;
    let at = pos2(rx - 4.0, cy);
    let lyrics_on = app.np_open && app.np_tab == NpTab::Lyrics;
    let (resp, s) = button(ui, at, crate::tr!("settings-lyrics"));
    icon_at(ui, at, icon::QUOTE_BUBBLE, 20.0 * s, if lyrics_on { accent } else { ink });
    if resp.clicked() {
        app.np_tab = if lyrics_on { NpTab::Art } else { NpTab::Lyrics };
        app.actions.push(Action::OpenNowPlaying(true));
    }
    let right_start = rx - 28.0;

    // Middle: the song, part of the pill itself, with a line along its foot that seeks.
    let room = (right_start - left_end - 24.0).max(0.0);
    let width = room.min(480.0);
    let centre = (left_end + right_start) / 2.0;
    let display = Rect::from_center_size(pos2(centre, cy), vec2(width, full.height() - 16.0));
    if display.width() > 120.0 {
        let art = Rect::from_min_size(display.min + vec2(4.0, 4.0), Vec2::splat(display.height() - 8.0));
        let open = spot(ui, art, crate::tr!("ui-now-playing"));
        // It lifts under the pointer and gives when pressed: the player opens out of it.
        let lifted = Rect::from_center_size(art.center(), art.size() * (1.0 + 0.12 * open.1 - 0.08 * open.2));
        // Its place is empty while the cover is on its way to or from the player.
        let away = super::nowplaying::in_flight(ui.ctx());
        if !away {
            widgets::soft_shadow(ui, lifted.translate(vec2(0.0, 3.0)), 6.0, 12.0, 0.35 * open.1);
            widgets::paint_cover_px(ui, lifted, &track.thumbs, 5.0, 1.0, (art.width() * ui.ctx().pixels_per_point()) as u32);
        }
        // The player's big cover, fetched while the bar shows: it flies up already sharp.
        let (side, _) = art_slot(ui.ctx().content_rect().shrink2(vec2(32.0, 48.0)));
        widgets::prefetch_cover(ui.ctx(), &track.thumbs, (side * ui.ctx().pixels_per_point()) as u32);
        if open.1 > 0.0 && !away {
            ui.painter().rect_filled(lifted, 5.0, Color32::from_black_alpha((110.0 * open.1) as u8));
            icon_at(ui, lifted.center(), icon::MAXIMIZE_2, 15.0, white(open.1));
        }
        if open.0.clicked() {
            app.actions.push(Action::OpenNowPlaying(!app.np_open));
        }
        ui.ctx().data_mut(|d| {
            d.insert_temp(egui::Id::unique("ipad-bar-rect"), full);
            d.insert_temp(egui::Id::unique("ipad-bar-art"), art);
        });
        let text_w = display.right() - art.right() - 16.0;
        let middle = art.right() + 10.0 + text_w / 2.0 - 5.0;
        let g = ui.painter().layout_no_wrap(track.title.clone(), theme::semibold(12.5), ink);
        let a = ui.painter().layout_no_wrap(track.artist_line(), theme::regular(11.5), theme::text_dim());
        let (top, shown) = (cy - 14.0, text_w);
        text_clip(ui, pos2(middle - g.size().x.min(shown) / 2.0, top), &track.title, theme::semibold(12.5), ink, shown);
        text_clip(ui, pos2(middle - a.size().x.min(shown) / 2.0, top + 15.0), &track.artist_line(), theme::regular(11.5), theme::text_dim(), shown);
        // While two songs crossfade: two overlapping discs hand over to each other, the
        // line along the foot lights up, and the name of the mix shows under the display.
        if let Some(p) = app.audio.mix_progress() {
            super::pace::smooth(ui.ctx(), 16);
            let appear = (p * 8.0).min((1.0 - p) * 8.0).clamp(0.0, 1.0);
            let c = pos2(display.center().x, display.top() - 11.0);
            let name = if app.automix { crate::tr!("settings-automix") } else { crate::tr!("settings-crossfade-songs-short") };
            let g = ui.painter().layout_no_wrap(name.to_owned(), theme::semibold(11.0), theme::with_alpha(accent, appear));
            let at = c - vec2(g.size().x / 2.0 - 10.0, g.size().y / 2.0);
            ui.painter().galley(at, g, theme::with_alpha(accent, appear));
            let d = at.x - 16.0;
            let (out, into) = (1.0 - theme::ease_in_out(p), theme::ease_in_out(p));
            ui.painter().circle_filled(pos2(d - 3.0 + 6.0 * p, c.y), 5.0, theme::with_alpha(accent, 0.75 * out * appear + 0.1 * appear));
            ui.painter().circle_filled(pos2(d + 3.0 + 6.0 * p, c.y), 5.0, theme::with_alpha(accent, 0.75 * into * appear + 0.1 * appear));
        }
        // The line along the foot.
        let status = app.audio.status.clone();
        let total = status.duration().map(|d| d.as_secs_f32()).or(track.duration.map(|d| d as f32)).unwrap_or(0.0);
        let pos = app.seek_drag.unwrap_or(status.position_smooth().as_secs_f32()).min(total.max(0.0));
        let line = Rect::from_min_max(pos2(art.right() + 8.0, display.bottom() - 5.0), pos2(display.right() - 8.0, display.bottom() - 2.0));
        ui.painter().rect_filled(line, 1.5, theme::glass(0.16));
        if total > 0.0 {
            ui.painter().rect_filled(Rect::from_min_size(line.min, vec2(line.width() * (pos / total).clamp(0.0, 1.0), line.height())), 1.5, ink);
        }
        let seek = ui.interact(line.expand2(vec2(0.0, 5.0)), ui.scope_id().with("bar-seek"), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
        if total > 0.0
            && let Some(p) = seek.interact_pointer_pos()
        {
            let at = ((p.x - line.left()) / line.width()).clamp(0.0, 1.0) * total;
            if seek.drag_stopped() || seek.clicked() {
                app.seek_drag = None;
                app.actions.push(Action::Seek(at));
            } else if seek.dragged() {
                app.seek_drag = Some(at);
            }
        }
        if app.playing() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}

/// Text cut off at `width`.
fn text_clip(ui: &Ui, pos: Pos2, text: &str, font: egui::FontId, color: Color32, width: f32) {
    text_at(ui, pos, text, font, color, width.max(0.0));
}
