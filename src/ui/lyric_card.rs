//! The lyrics card: a few lines of the song's lyrics on a coloured card with its title and
//! artist, saved as a picture or copied, to share. Opened from the lyrics options menu. The
//! card is drawn like everything else and cut out of a screenshot of the window, so it
//! looks the same on the screen and in the file.

use std::sync::{Arc, Mutex};

use egui::{Align2, Color32, Context, Rect, Sense, Ui, pos2, vec2};

use super::{App, theme, widgets};

const W: f32 = 460.0;
const H: f32 = 460.0;
const MAX_LINES: usize = 6;

/// What the open card shows: from which line, how many, and what the last save said.
pub struct Card {
    id: String,
    track: crate::model::Track,
    lines: Vec<String>,
    start: usize,
    count: usize,
    said: Arc<Mutex<Option<String>>>,
}

/// The lines of the lyrics worth putting on a card: sung and with words.
fn card_lines(lyrics: &crate::lyrics::Lyrics) -> (Vec<String>, Vec<i32>) {
    lyrics.lines.iter().filter(|l| !l.instrumental && !l.text.trim().is_empty()).map(|l| (l.text.trim().to_owned(), l.start)).unzip()
}

/// The line the song is at: the last one that has started.
fn line_at(starts: &[i32], ms: i32) -> usize {
    starts.iter().rposition(|s| *s <= ms).unwrap_or(0)
}

/// The width of text in the card, in whole lines of a card this wide, kept to what fits.
fn wrap_rows(count: usize) -> usize {
    count.clamp(1, MAX_LINES)
}

pub fn open(app: &mut App, track: &crate::model::Track) {
    let Some((id, set)) = app.lyrics.as_ref() else { return };
    let Some(shown) = app.lyric_prefs.choose(id, set) else { return };
    let Some(lyrics) = set.get(shown) else { return };
    let (lines, starts) = card_lines(lyrics);
    if lines.is_empty() {
        return;
    }
    let at = if lyrics.sync == crate::lyrics::Sync::None || lyrics.estimated { 0 } else { line_at(&starts, app.audio.status.position_smooth().as_millis() as i32) };
    let count = 2.min(lines.len());
    app.lyric_card = Some(Card { id: id.clone(), track: track.clone(), start: at.min(lines.len() - count), count, lines, said: Arc::default() });
}

/// Dev hook: `YTM_CARD=1` opens the card on made-up lines, to look at it and try saving it.
fn dev_open(app: &mut App) {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if super::dev::dev_var("YTM_CARD").is_none() || DONE.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let lines = ["First test line of made up words", "Second test line, a little longer than the first one", "Third line", "Fourth line to end on"]
        .iter()
        .enumerate()
        .map(|(i, t)| crate::lyrics::Line { start: 1000 * i as i32, dur: 900, text: (*t).into(), ..Default::default() })
        .collect();
    let lyrics = crate::lyrics::Lyrics { lines, sync: crate::lyrics::Sync::Line, provider: crate::lyrics::Provider::LrclibSynced, language: None, songwriters: Vec::new(), estimated: false };
    app.lyrics = Some(("dev".into(), crate::lyrics::LyricsSet { sources: vec![lyrics] }));
    let track = crate::model::Track { id: "dev".into(), title: "Test Song".into(), artists: vec![crate::model::Link { name: "Test Artist".into(), id: None }], ..Default::default() };
    open(app, &track);
}

pub fn show(app: &mut App, ctx: &Context) {
    dev_open(app);
    let Some(mut taken) = app.lyric_card.take() else { return };
    let card = &mut taken;
    // The song changed under it: the card is for the one it was opened on.
    if app.lyrics.as_ref().is_none_or(|(id, _)| *id != card.id) {
        return;
    }
    let accent = app.accent_color();
    let screen = ctx.content_rect();
    let mut close = false;
    let mut shoot: Option<Rect> = None;
    // A scrim, then the card and its controls in the middle.
    egui::Area::new(egui::Id::new("lyric-card-scrim")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
        let r = ui.allocate_rect(screen, Sense::click());
        ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(150));
        if r.clicked() {
            close = true;
        }
    });
    let origin = pos2(screen.center().x - W / 2.0, (screen.center().y - (H + 80.0) / 2.0).max(8.0));
    egui::Area::new(egui::Id::new("lyric-card")).order(egui::Order::Tooltip).fixed_pos(origin).show(ctx, |ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(W, H), Sense::hover());
        draw(ui, rect, card, accent);
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let n = card.lines.len();
            if step(ui, "‹", crate::tr!("lyric-card-earlier"), card.start > 0) {
                card.start -= 1;
            }
            if step(ui, "›", crate::tr!("lyric-card-later"), card.start + card.count < n) {
                card.start += 1;
            }
            if step(ui, "−", crate::tr!("lyric-card-fewer"), card.count > 1) {
                card.count -= 1;
            }
            if step(ui, "+", crate::tr!("lyric-card-more"), card.count < MAX_LINES.min(n - card.start)) {
                card.count += 1;
            }
            ui.add_space(6.0);
            if widgets::pill(ui, crate::tr!("lyric-card-save"), None, true).clicked() {
                shoot = Some(rect);
            }
            if widgets::pill(ui, crate::tr!("ui-done"), None, false).clicked() {
                close = true;
            }
        });
        if let Some(said) = card.said.lock().ok().and_then(|s| s.clone()) {
            ui.add_space(8.0);
            ui.label(egui::RichText::new(said).font(theme::regular(13.0)).color(Color32::WHITE));
        }
    });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        close = true;
    }
    if let Some(rect) = shoot {
        save(ctx, rect, card);
    }
    if !close {
        app.lyric_card = Some(taken);
    }
}

/// One round control for the card's lines.
fn step(ui: &mut Ui, glyph: &str, tip: &str, enabled: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(38.0, 38.0), if enabled { Sense::click() } else { Sense::hover() });
    let resp = widgets::named(resp, tip);
    let resp = if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() && enabled, 0.12);
    if !widgets::liquid(ui, rect, 19.0, 2, None, h) {
        ui.painter().circle_filled(rect.center(), 19.0, theme::glass(0.12 + 0.08 * h));
    }
    let ink = if enabled { Color32::WHITE } else { Color32::from_white_alpha(90) };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, glyph, theme::semibold(18.0), ink);
    enabled && resp.clicked()
}

/// The card: the colour, the lines, and the song under them.
fn draw(ui: &mut Ui, rect: Rect, card: &Card, accent: Color32) {
    let top = accent;
    let bottom = theme::lerp_color(accent, Color32::BLACK, 0.5);
    let ink = theme::on_fill(theme::lerp_color(top, bottom, 0.5));
    let mut mesh = egui::Mesh::default();
    let uv = egui::epaint::WHITE_UV;
    for (p, c) in [(rect.left_top(), top), (rect.right_top(), top), (rect.right_bottom(), bottom), (rect.left_bottom(), bottom)] {
        mesh.vertices.push(egui::epaint::Vertex { pos: p, uv, color: c });
    }
    mesh.indices.extend([0, 1, 2, 0, 2, 3]);
    // Rounded: the gradient is clipped by drawing the corners back in the scrim's colour would
    // show in the file, so the card is square-cornered but for a thin inner edge.
    ui.painter().add(egui::Shape::mesh(mesh));
    let pad = 34.0;
    let width = W - 2.0 * pad;
    let mut y = rect.top() + pad;
    let rows = wrap_rows(card.count);
    let size = if card.count <= 2 { 30.0 } else if card.count <= 4 { 24.0 } else { 20.0 };
    for line in &card.lines[card.start..(card.start + card.count).min(card.lines.len())] {
        let g = widgets::galley_wrapped(ui, line, theme::bold(size), ink, width, rows);
        let h = g.size().y;
        ui.painter().galley(pos2(rect.left() + pad, y), g, ink);
        y += h + 10.0;
    }
    let dim = theme::with_alpha(ink, 0.75);
    let title = widgets::galley(ui, &card.track.title, theme::semibold(16.0), ink, width);
    let artist = widgets::galley(ui, &card.track.artist_line(), theme::regular(14.0), dim, width);
    let bottom_y = rect.bottom() - pad;
    ui.painter().galley(pos2(rect.left() + pad, bottom_y - artist.size().y), artist.clone(), dim);
    ui.painter().galley(pos2(rect.left() + pad, bottom_y - artist.size().y - 4.0 - title.size().y), title, ink);
    ui.painter().text(pos2(rect.right() - pad, rect.top() + 18.0), Align2::RIGHT_TOP, crate::appname::current(), theme::semibold(12.0), dim);
}

/// Saves the card to Pictures, from a screenshot of the window cut down to it.
fn save(ctx: &Context, rect: Rect, card: &Card) {
    let ppp = ctx.pixels_per_point();
    let said = card.said.clone();
    let name: String = card.track.title.chars().map(|c| if c.is_alphanumeric() || c == ' ' { c } else { '_' }).collect();
    let dir = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from).unwrap_or_default().join("Pictures").join("Rustle lyric cards");
    ctx.request_screenshot(move |img| {
        let cut = img.region(&rect, Some(ppp));
        let [w, h] = cut.size;
        let bytes: Vec<u8> = cut.pixels.iter().flat_map(|c| c.to_array()).collect();
        let result = std::fs::create_dir_all(&dir).map_err(|e| e.to_string()).and_then(|()| {
            let path = dir.join(format!("{}.png", name.trim()));
            image::RgbaImage::from_raw(w as u32, h as u32, bytes).ok_or_else(|| "empty".to_owned()).and_then(|i| i.save(&path).map_err(|e| e.to_string())).map(|()| path)
        });
        let text = match result {
            Ok(path) => crate::tr!("lyric-card-saved", path = path.display().to_string()).to_owned(),
            Err(e) => {
                log::warn!("lyric card: {e}");
                crate::tr!("lyric-card-failed").to_owned()
            }
        };
        if let Ok(mut s) = said.lock() {
            *s = Some(text);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_starts_at_the_line_the_song_is_at() {
        assert_eq!(line_at(&[0, 5000, 9000, 14000], 9500), 2);
        assert_eq!(line_at(&[2000, 5000], 1000), 0);
        assert_eq!(line_at(&[2000, 5000], 99_000), 1);
    }

    #[test]
    fn wrapping_rows_stay_within_the_card() {
        assert_eq!(wrap_rows(0), 1);
        assert_eq!(wrap_rows(3), 3);
        assert_eq!(wrap_rows(99), MAX_LINES);
    }
}
