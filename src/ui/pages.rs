//! Page bodies. Every page fades and slides in when navigated to.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::Ordering;

use egui::{Align2, Color32, Rect, RichText, Sense, Ui, Vec2, pos2, vec2};

use super::arrive;
use super::widgets::{self, RowOpts, card, chip, h_scroll, named, paint_cover, pill, shelf_header, track_row};
use super::find::{ListFind, Sort};
use super::row_drag::{self, RowDrag};
use super::{Action, App, LibTab, Page, Selection};
use crate::backend::{PlaylistSort, SearchResults, compact};
use crate::model::{Card, Shelf, ShelfKind, Target, Track};
use crate::theme::{self, icon};
use crate::ytm::Scope;

const CARD: f32 = 196.0;

pub fn page(app: &mut App, ui: &mut Ui, now: f64) {
    arrive::page(ui.ctx(), app.page_changed);
    let t = theme::ease_out(((now - app.page_changed) / 0.32) as f32);
    let rise = app.look().app.page_rise_px * (1.0 - t);
    if rise > 0.0 {
        ui.add_space(rise);
    }
    if t < 1.0 {
        // The fade-in finishes even when nothing else is drawing frames.
        ui.ctx().request_repaint();
    }
    ui.set_opacity(0.15 + 0.85 * t);
    let page = app.page.clone();
    let insets = app.page_insets;
    if page == Page::Home && app.look().app.scrollbar_home_hidden {
        let bar = &mut ui.spacing_mut().scroll;
        (bar.dormant_handle_opacity, bar.active_handle_opacity, bar.interact_handle_opacity) = (0.0, 0.0, 0.0);
    }
    // Each page (each album, each search) keeps its own scroll position.
    let mut area = egui::ScrollArea::vertical().id_salt(("page", &page)).auto_shrink(false);
    // At the window's right edge: clear of where it resizes the window.
    ui.spacing_mut().scroll.bar_outer_margin += super::titlebar::edge_inset();
    // Dev hook: YTM_SCROLL=<px> pins the page scroll, for screenshots of lower sections.
    if let Some(y) = super::dev_var("YTM_SCROLL").and_then(|v| v.parse::<f32>().ok()) {
        area = area.vertical_scroll_offset(y);
    }
    // Its list of categories stays put while one scrolls.
    if page == Page::Settings {
        settings(app, ui);
        return;
    }
    let bar_hidden = app.look().app.hide_scrollbars || (page == Page::Home && app.look().app.scrollbar_home_hidden);
    let out = super::scroll_feel::show(ui, egui::Id::unique("page-feel"), area, bar_hidden, |ui| {
        ui.set_max_width((ui.available_width() - 20.0).max(0.0));
        ui.add_space(18.0 * (1.0 - t) + insets[0]);
        match &page {
            Page::Home => home(app, ui, now),
            Page::Explore => explore(app, ui, now),
            Page::Mood(p) => mood(app, ui, p, now),
            Page::Search(q) => search(app, ui, q, now),
            Page::Album(id) | Page::Playlist(id) => collection(app, ui, id, now),
            Page::Artist(id) => artist(app, ui, id, now),
            Page::Library(tab) => library(app, ui, *tab, now),
            Page::Settings => {}
            Page::Transfer => super::transfer::page(app, ui, now),
            Page::Jam => super::jam::page(app, ui),
            Page::Radio => super::radio::radio(app, ui),
            Page::Stats => super::radio::stats(app, ui),
            Page::Server => super::server::page(app, ui),
        }
        ui.add_space(40.0 + insets[1]);
    });
    app.page_scrolled = out.state.clamped_offset().y;
    // What there is more of fades into the window's foot instead of being cut off.
    if app.look().app.nav_item.sections && !theme::light() {
        let below = out.content_size.y - (out.state.clamped_offset().y + out.inner_rect.height());
        let a = ((below - insets[1] - 40.0) / 60.0).clamp(0.0, 1.0);
        if a > 0.0 {
            let foot = out.inner_rect.with_min_y(out.inner_rect.bottom() - 44.0);
            super::shell::vgradient(ui.painter(), foot, Color32::TRANSPARENT, Color32::from_black_alpha((110.0 * a) as u8));
        }
    }
    selection_bar(app, ui.ctx(), &page, out.inner_rect);
    // Infinite scroll on home: fetch the next shelves when nearing the bottom.
    if page == Page::Home {
        let remaining = out.content_size.y - (out.state.clamped_offset().y + out.inner_rect.height());
        if let Some(h) = &mut app.home {
            // A failed fetch reports nothing (it's a quiet request): allow a retry later.
            if h.loading_more.is_some_and(|t| now - t > 20.0) {
                h.loading_more = None;
            }
            if remaining < 700.0 && h.loading_more.is_none()
                && let Some(token) = h.continuation.clone()
            {
                h.loading_more = Some(now);
                app.backend.request(crate::backend::Req::HomeMore(token));
            }
        }
    }
}

/// What every song row needs from the app, gathered once per frame.
pub(super) struct Rows {
    current: Option<String>,
    playing: bool,
    accent: Color32,
    now: f64,
    hide_explicit: bool,
}

impl Rows {
    pub(super) fn new(app: &App, now: f64) -> Self {
        Self {
            current: app.current_id().map(str::to_owned),
            playing: app.audio.status.playing.load(Ordering::Relaxed),
            accent: app.accent_color(),
            now,
            hide_explicit: app.hide_explicit,
        }
    }

    /// `t` is listed: it isn't an explicit song while those are hidden.
    pub(super) fn shows(&self, t: &Track) -> bool {
        !(self.hide_explicit && t.explicit)
    }

    pub(super) fn opts(&self, liked: &HashSet<String>, t: &Track, number: Option<usize>, show_album: bool) -> RowOpts {
        RowOpts {
            number,
            lead: None,
            show_album,
            plays_col: t.plays.is_some(),
            current: self.current.as_deref() == Some(t.id.as_str()),
            playing: self.playing,
            accent: self.accent,
            time: self.now,
            liked: liked.contains(&t.id),
            added: None,
            pick: false,
            selected: None,
            remove: None,
            queue_remove: None,
        }
    }
}

/// A page's data hasn't arrived: shimmering placeholders while it loads, a retry if the
/// request failed.
fn placeholder(app: &mut App, ui: &mut Ui, now: f64, rows: usize, card: f32) {
    if app.load_failed {
        // Offline: asked again quietly, less often the longer it lasts; reachable, it loads (#366).
        if app.offline {
            let mut next = *app.online_check.get_or_insert(now + app.online_wait);
            if now >= next {
                app.online_wait = (app.online_wait * 2.0).min(super::ONLINE_WAIT_MOST);
                next = now + app.online_wait;
                app.online_check = Some(next);
                app.backend.request(crate::backend::Req::Reachable);
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((next - now).max(0.1)));
        }
        ui.add_space(40.0);
        let why = if app.offline { super::offline_text(false) } else { crate::tr!("nav-load-failed") };
        ui.add(egui::Label::new(RichText::new(why).color(theme::text_dim())).wrap());
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if pill(ui, crate::tr!("ui-try-again"), None, false).clicked() {
                app.refresh();
            }
            if app.offline {
                ui.add_space(8.0);
                if pill(ui, LibTab::Downloads.label(), Some(icon::DOWNLOAD), false).clicked() {
                    app.go(Page::Library(LibTab::Downloads));
                }
            }
        });
    } else {
        widgets::skeleton(ui, now, rows, card);
    }
}

/// A page's main Play button. Shows Pause while this page's album / playlist / artist
/// is playing, and toggles instead of restarting when it's already loaded.
fn play_pill(ui: &mut Ui, acts: &mut Vec<Action>, target: &Target, tracks: &[Track], find: &ListFind, page: &Page) {
    let active = widgets::active_state(ui, target);
    let (label, glyph) = if active == Some(true) { (crate::tr!("ui-pause"), icon::PAUSE) } else { (crate::tr!("ui-play"), icon::PLAY) };
    // Under the button, placed once the button has said where it is.
    let shadow_at = ui.painter().add(egui::Shape::Noop);
    // In the Mac layout it's the same glass as the buttons beside it.
    let resp = pill(ui, label, Some(glyph), !crate::preset::active().app.nav_item.sections);
    if let Some([y, blur, a]) = crate::preset::active().app.header_play_shadow {
        let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
        let s = egui::epaint::Shadow { offset: [0, y as i8], blur: blur as u8, spread: 0, color: theme::with_alpha(accent, a) };
        ui.painter().set(shadow_at, s.as_shape(resp.rect, egui::CornerRadius::same((resp.rect.height() / 2.0) as u8)));
    }
    if resp.clicked() {
        if active.is_some() {
            acts.push(Action::TogglePlay);
        } else if !tracks.is_empty() {
            acts.push(play_all(find, page, tracks));
        }
    }
}

/// A list's Play button: all of it from the top, in the order it's sorted on `page`.
fn play_all(find: &ListFind, page: &Page, tracks: &[Track]) -> Action {
    match find.sorted(page, tracks) {
        Some(order) => Action::PlayFound(order.iter().map(|&i| tracks[i].clone()).collect(), 0),
        None => Action::Play(tracks.to_vec(), 0),
    }
}

fn card_row(ui: &mut Ui, id: &str, title: &str, cards: &[Card], acts: &mut Vec<Action>) {
    if cards.is_empty() {
        return;
    }
    if tall_shelf(cards.iter()) {
        let cards: Vec<(&Card, Option<&str>)> = cards.iter().map(|c| (c, None)).collect();
        pick_row(ui, Tall { id, title, strap: None, thumb: None, lead: false, badge: None }, &cards, &HashSet::new(), acts);
        return;
    }
    let g = arrive::group(ui, id);
    let (l, r) = arrive::item(ui, g, 0, 10.0, |ui| shelf_header(ui, title, None, None, true));
    let nudge = r as i32 - l as i32;
    h_scroll(ui, id, nudge, cards.len(), CARD, 18.0, |ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        for (i, c) in cards.iter().enumerate() {
            arrive::item(ui, g, 1 + i, 16.0, |ui| card(ui, c, CARD, false, None, acts));
        }
    });
}

/// The large editorial cards that open a browse page: a small heading and two lines of
/// text over a wide picture, scrolling sideways. The picture grows a little under the
/// pointer and the card gives when pressed.
fn hero_row(ui: &mut Ui, id: &str, eyebrow: &str, cards: &[&Card], acts: &mut Vec<Action>) {
    if cards.is_empty() {
        return;
    }
    const GAP: f32 = 22.0;
    const TEXT: f32 = 66.0;
    let g = arrive::group(ui, id);
    let width = (ui.available_width() * 0.46).clamp(320.0, 520.0).min(ui.available_width());
    let height = TEXT + (width / 1.75).round();
    ui.add_space(10.0);
    h_scroll(ui, id, 0, cards.len(), width, GAP, |ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for (i, c) in cards.iter().enumerate() {
                arrive::item(ui, g, i, 18.0, |ui| {
                    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
                    if !ui.is_rect_visible(rect) {
                        return;
                    }
                    let resp = widgets::named(resp, &c.title).on_hover_cursor(egui::CursorIcon::PointingHand);
                    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.25);
                    let down = theme::anim_bool(ui.ctx(), resp.id.with("p"), resp.is_pointer_button_down_on(), 0.1);
                    widgets::text_at(ui, rect.min, &eyebrow.to_uppercase(), theme::semibold(10.5), theme::text_faint(), width);
                    widgets::text_at(ui, rect.min + vec2(0.0, 17.0), &c.title, theme::regular(17.0), theme::text(), width);
                    widgets::text_at(ui, rect.min + vec2(0.0, 40.0), &c.subtitle, theme::regular(15.0), theme::text_dim(), width);
                    let art = Rect::from_min_max(rect.min + vec2(0.0, TEXT), rect.max);
                    let art = Rect::from_center_size(art.center(), art.size() * (1.0 - 0.015 * down));
                    widgets::paint_cover_wide(ui, art, &c.thumbs, 12.0, 1.0 + 0.04 * h);
                    ui.painter().rect_stroke(art, 12.0, egui::Stroke::new(1.0, theme::glass(0.08 + 0.1 * h)), egui::StrokeKind::Inside);
                    widgets::focus_ring(ui, &resp, art, 12.0);
                    if resp.clicked() {
                        acts.push(Action::Open(c.target.clone()));
                    }
                });
            }
    });
}

/// How many tall cards the row that opens a page is filled to, when its own shelf has fewer.
const PICKS: usize = 14;

/// The tall row that opens a page: all of shelf `lead`, then, up to [`PICKS`], cards from
/// the far ends of the card shelves after it, each named for the shelf it came from. One
/// from each shelf in turn; no artists, and nothing twice.
fn top_picks<'a>(shelves: &'a [Shelf], lead: usize, shows: impl Fn(&Card) -> bool) -> Vec<(&'a Card, Option<&'a str>)> {
    let cards = |s: &'a Shelf| match &s.kind {
        ShelfKind::Cards(cards) => cards.as_slice(),
        ShelfKind::Songs { .. } => &[],
    };
    let Some(first) = shelves.get(lead) else { return Vec::new() };
    let mut picks: Vec<(&Card, Option<&str>)> = cards(first).iter().filter(|c| shows(c)).map(|c| (c, None)).collect();
    let rest = &shelves[lead + 1..];
    let most = rest.iter().map(|s| cards(s).len()).max().unwrap_or(0);
    for back in 0..most {
        for s in rest {
            if picks.len() >= PICKS {
                return picks;
            }
            let Some(c) = cards(s).iter().rev().nth(back) else { continue };
            if !c.round && shows(c) && !picks.iter().any(|(p, _)| p.target == c.target) {
                picks.push((c, Some(s.title.as_str())));
            }
        }
    }
    picks
}

/// A tall card's lines, centred, at most `rows` of them.
fn centred(ui: &Ui, text: &str, font: egui::FontId, color: Color32, width: f32, rows: usize) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, width);
    job.wrap.max_rows = rows;
    job.halign = egui::Align::Center;
    ui.painter().layout_job(job)
}

/// A tall row's heading. `lead`: it opens the page, so each card says what it is and
/// there are no arrows in the heading.
pub(super) struct Tall<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub strap: Option<&'a str>,
    pub thumb: Option<&'a str>,
    pub lead: bool,
    /// What a glass pill on each card's corner says; pressing it plays the card.
    pub badge: Option<&'a str>,
}

/// Whether a shelf of rows is of podcast episodes: most run ten minutes or more. YouTube
/// doesn't say so on the rows themselves.
fn episodes<'a>(tracks: impl Iterator<Item = &'a Track>) -> bool {
    let (mut long, mut all) = (0, 0);
    for t in tracks {
        all += 1;
        long += usize::from(t.duration.is_some_and(|d| d >= 600));
    }
    long * 2 > all
}

/// A shelf of podcast episodes as tall cards, one row, as the shows above it are. False
/// (nothing drawn) for songs, or outside the Mac layout.
#[allow(clippy::too_many_arguments)]
fn episode_row<'a>(ui: &mut Ui, tracks: impl Iterator<Item = &'a Track>, id: &str, title: &str, strap: Option<&str>, liked: &HashSet<String>, acts: &mut Vec<Action>) -> bool {
    if !crate::preset::active().app.nav_item.sections {
        return false;
    }
    let tracks: Vec<&Track> = tracks.collect();
    if !episodes(tracks.iter().copied()) {
        return false;
    }
    // Made once for the shelf's episodes, not on every frame.
    let key = egui::Id::unique(("episode-cards", id));
    let stamp: Vec<String> = tracks.iter().map(|t| t.id.clone()).collect();
    let kept = ui.ctx().data(|d| d.get_temp::<std::sync::Arc<(Vec<String>, Vec<Card>)>>(key)).filter(|k| k.0 == stamp);
    let kept = kept.unwrap_or_else(|| {
        let cards = tracks.iter().map(|t| Card { title: t.title.clone(), subtitle: t.artist_line(), thumbs: t.thumbs.clone(), target: Target::Song((*t).clone()), round: false, links: Vec::new() }).collect();
        let made = std::sync::Arc::new((stamp, cards));
        ui.ctx().data_mut(|d| d.insert_temp(key, made.clone()));
        made
    });
    let cards: Vec<(&Card, Option<&str>)> = kept.1.iter().map(|c| (c, None)).collect();
    pick_row(ui, Tall { id, title, strap, thumb: None, lead: false, badge: None }, &cards, liked, acts);
    true
}

/// Whether a shelf is shown as tall cards: in the Mac layout, unless it's of artists,
/// whose pictures are round.
fn tall_shelf<'a>(mut cards: impl Iterator<Item = &'a Card>) -> bool {
    crate::preset::active().app.nav_item.sections && !cards.any(|c| c.round)
}

/// Tall cards, as Apple Music's: the artwork over a foot of its own colours, with the song
/// or list named on it. Each lifts a little under the pointer.
pub(super) fn pick_row(ui: &mut Ui, row: Tall, cards: &[(&Card, Option<&str>)], liked: &HashSet<String>, acts: &mut Vec<Action>) {
    let Tall { id, title, strap, thumb, lead, badge } = row;
    if cards.is_empty() {
        return;
    }
    const GAP: f32 = 18.0;
    let g = arrive::group(ui, id);
    let (l, r) = arrive::item(ui, g, 0, 10.0, |ui| shelf_header(ui, title, strap, thumb, !lead));
    let nudge = r as i32 - l as i32;
    let width = (ui.available_width() * 0.19).clamp(200.0, 256.0).min(ui.available_width());
    let height = (width * 1.34).round();
    h_scroll(ui, id, nudge, cards.len(), width, GAP, |ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        for (i, (c, from)) in cards.iter().enumerate() {
            let tall = TallCard { c, from: *from, lead, size: vec2(width, height), badge, pin: None };
            arrive::item(ui, g, 1 + i, 18.0, |ui| tall_card(ui, tall, liked, acts));
        }
    });
}

/// One tall card: what it shows, and how.
struct TallCard<'a> {
    c: &'a Card,
    /// The shelf it came from, said over it in place of its kind.
    from: Option<&'a str>,
    /// Says what it is, over it.
    lead: bool,
    size: Vec2,
    badge: Option<&'a str>,
    /// Whether the playlist is pinned, where pinning it is offered.
    pin: Option<bool>,
}

fn tall_card(ui: &mut Ui, tall: TallCard, liked: &HashSet<String>, acts: &mut Vec<Action>) {
    let TallCard { c, from, lead, size, badge, pin } = tall;
    let (width, height) = (size.x, size.y);
    // Room above and below for it to grow into.
    let caption: f32 = if lead { 22.0 } else { 0.0 };
    let (slot, resp) = ui.allocate_exact_size(vec2(width, height + 8.0 + caption), Sense::click());
    if !ui.is_rect_visible(slot) {
        return;
    }
    let resp = widgets::named(resp, &c.title).on_hover_cursor(egui::CursorIcon::PointingHand);
    // contains_pointer: the buttons on the art take the hover from the card.
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.contains_pointer(), 0.25);
    let down = theme::anim_bool(ui.ctx(), resp.id.with("p"), resp.is_pointer_button_down_on(), 0.12);
    let kind = match (from, &c.target) {
        (Some(shelf), _) => browse_label(shelf),
        (None, Target::Song(_)) => crate::tr!("ui-song"),
        (None, Target::Album(_)) => crate::tr!("ui-album"),
        (None, Target::Playlist(_)) => crate::tr!("transfer-playlist"),
        (None, Target::Artist(_)) => crate::tr!("ui-artist"),
    };
    if lead {
        widgets::text_at(ui, slot.min, kind, theme::regular(13.0), theme::text_dim(), width);
    }
    let rect = Rect::from_center_size(slot.center() + vec2(0.0, caption / 2.0), vec2(width, height) * (1.0 + 0.012 * h - 0.025 * down));
    const R: f32 = 12.0;
    widgets::soft_shadow(ui, rect.translate(vec2(0.0, 6.0)), R, 20.0, 0.3 * h.clamp(0.0, 1.0));
    const FOOT: Color32 = Color32::from_rgb(0x2a, 0x27, 0x2e);
    ui.painter().rect_filled(rect, R, FOOT);
    let art = Rect::from_min_size(rect.min, Vec2::splat(rect.width()));
    let foot = Rect::from_min_max(art.left_bottom(), rect.max);
    if super::shell::glass_on() {
        // Behind the artwork's rounded lower corners too, so they don't show.
        widgets::paint_cover_mirrored_soft(ui, foot.with_min_y(foot.top() - R), &c.thumbs, R);
    }
    widgets::paint_cover_wide(ui, art, &c.thumbs, R, 1.0 + 0.03 * h);
    // Darker toward the foot, so the names read on a pale cover.
    let fade = Rect::from_min_max(pos2(rect.left(), art.bottom() - height * 0.14), pos2(rect.right(), art.bottom()));
    super::shell::vgradient(ui.painter(), fade, Color32::TRANSPARENT, Color32::from_black_alpha(115));
    ui.painter().rect_filled(foot, egui::CornerRadius { nw: 0, ne: 0, sw: R as u8, se: R as u8 }, Color32::from_black_alpha(115));
    let w = rect.width() - 28.0;
    let name = centred(ui, &c.title, theme::semibold(14.0), Color32::WHITE, w, 1);
    let more = centred(ui, &c.subtitle, theme::regular(12.5), Color32::from_white_alpha(200), w, 2);
    let top = foot.center().y - (name.size().y + 2.0 + more.size().y) / 2.0;
    let below = top + name.size().y + 2.0;
    ui.painter().galley(pos2(rect.center().x, top), name, Color32::WHITE);
    ui.painter().galley(pos2(rect.center().x, below), more, Color32::WHITE);
    ui.painter().rect_stroke(rect, R, egui::Stroke::new(1.0, theme::glass(0.12)), egui::StrokeKind::Inside);
    widgets::focus_ring(ui, &resp, rect, R);
    let is_liked = matches!(&c.target, Target::Song(t) if liked.contains(&t.id));
    widgets::card_controls(ui, c, &resp, art, R, h, is_liked, pin, acts);
    if let Some(label) = badge {
        card_pill(ui, c, &resp, art, label, acts);
    }
}

/// The glass pill on a card's top corner: the cover's own blurred colours behind the words,
/// with a lit rim. A blurred copy, not a live blur: there is one on every card.
fn card_pill(ui: &mut Ui, c: &Card, card: &egui::Response, art: Rect, label: &str, acts: &mut Vec<Action>) {
    let text = ui.painter().layout_no_wrap(label.to_owned(), theme::semibold(12.0), Color32::WHITE);
    let rect = Rect::from_min_size(pos2(art.right() - 34.0 - text.size().x, art.top() + 10.0), vec2(text.size().x + 24.0, 28.0));
    let resp = ui.interact(rect, card.id.with("pill"), Sense::click());
    let resp = widgets::named(resp, &format!("{label}: {}", c.title)).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15).clamp(0.0, 1.0);
    let rect = if resp.is_pointer_button_down_on() { rect.shrink(1.0) } else { rect };
    let r = rect.height() / 2.0;
    widgets::paint_cover_fill_soft(ui, rect, &c.thumbs, r, Color32::from_gray(170));
    ui.painter().rect_filled(rect, r, Color32::from_black_alpha((70.0 - 40.0 * h) as u8));
    ui.painter().rect_filled(rect, r, Color32::from_white_alpha((14.0 + 22.0 * h) as u8));
    ui.painter().rect_stroke(rect, r, egui::Stroke::new(1.0, Color32::from_white_alpha((crate::shader::edge(0.3 + 0.2 * h) * 255.0) as u8)), egui::StrokeKind::Inside);
    widgets::focus_ring(ui, &resp, rect, r);
    ui.painter().galley(rect.center() - text.size() / 2.0, text, Color32::WHITE);
    if resp.clicked() {
        acts.push(match &c.target {
            Target::Song(t) => Action::Radio(t.clone()),
            t => Action::PlayCollection(t.clone(), false),
        });
    }
}

/// Songs laid out in columns of `rows`, scrolling sideways (Quick picks). Clicking a
/// song starts its radio. Returns whether the arrows reached the end.
#[allow(clippy::too_many_arguments)]
fn song_grid(ui: &mut Ui, rows_ctx: &Rows, liked: &HashSet<String>, acts: &mut Vec<Action>, id: &str, title: &str, strap: Option<&str>, tracks: &[Track], rows: usize) -> bool {
    let g = arrive::group(ui, id);
    let (l, r) = arrive::item(ui, g, 0, 10.0, |ui| shelf_header(ui, title, strap, None, true));
    let nudge = r as i32 - l as i32;
    let col_w = (ui.available_width() / 2.6).clamp(300.0, 420.0);
    let tracks: Vec<&Track> = tracks.iter().filter(|t| rows_ctx.shows(t)).collect();
    let mut picked = None;
    let (_, reached_end) = h_scroll(ui, id, nudge, tracks.len().div_ceil(rows.max(1)), col_w, 16.0, |ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        for (c, col) in tracks.chunks(rows.max(1)).enumerate() {
            ui.allocate_ui(vec2(col_w, rows as f32 * 60.0), |ui| {
                ui.set_width(col_w);
                ui.vertical(|ui| {
                    for (i, t) in col.iter().enumerate() {
                        let o = rows_ctx.opts(liked, t, None, false);
                        let resp = arrive::item(ui, g, 1 + c + i, 10.0, |ui| track_row(ui, t, &o, acts));
                        if i + 1 < col.len() && crate::preset::active().app.nav_item.sections {
                            ui.painter().hline(egui::Rangef::new(resp.rect.left() + 60.0, resp.rect.right() - 8.0), resp.rect.bottom(), egui::Stroke::new(1.0, theme::glass(0.08)));
                        }
                        if resp.clicked() {
                            picked = Some(c * rows + i);
                        }
                    }
                });
            });
        }
    });
    if let Some(i) = picked {
        acts.push(Action::Radio(Track::clone(tracks[i])));
    }
    reached_end
}

/// Where a song list lives: the page its selection belongs to, and whether it's your own
/// playlist (so songs can be taken out of it).
struct ListCtx<'a> {
    sel: &'a mut Selection,
    find: &'a ListFind,
    drag: &'a mut Option<RowDrag>,
    /// Rows can be dragged into another order.
    movable: bool,
    page: &'a Page,
    own: bool,
}

/// A long song list; only the rows on screen are built. Clicking one plays `tracks` from it,
/// or picks it while selecting: Ctrl-click picks one song, Shift-click a run of them.
#[allow(clippy::too_many_arguments)]
fn list(ui: &mut Ui, rows: &Rows, liked: &HashSet<String>, tracks: &[Track], show_album: bool, number: impl Fn(usize, &Track) -> Option<usize>, cx: ListCtx, acts: &mut Vec<Action>) {
    let ListCtx { sel, find, drag, movable, page, own } = cx;
    let shown = find.rows(page, tracks);
    let selecting = sel.on(page);
    let mods = ui.input(|i| i.modifiers);
    let plays_col = tracks.iter().any(|t| t.plays.is_some());
    // Only the whole list in its own order has an order to change. Hidden explicit songs
    // aside: rows are dragged among the ones on show, then counted back in the whole list.
    let reordered = find.reordered(page);
    let movable = movable && !selecting && !find.searching(page) && !reordered;
    let n = shown.as_ref().map_or(tracks.len(), Vec::len);
    // Rows on show changing mid-drag (find typed into) make it another list: the drag ends.
    let (drag_list, top) = (egui::Id::unique(("list", page)).with(&shown), ui.cursor().top());
    let g = arrive::group(ui, ("list", page));
    let mac = crate::preset::active().app.nav_item.sections;
    // A playlist's songs are counted down its left edge.
    let numbered = mac && matches!(page, Page::Playlist(_));
    widgets::visible_rows(ui, n, |ui, k| {
        let i = shown.as_ref().map_or(k, |s| s[k]);
        let t = &tracks[i];
        // Keyed on the song as well as the place: a song's open menu closes when the order
        // changes under it, instead of turning into another song's.
        ui.push_id(&t.id, |ui| {
            // Any song can be dragged onto a playlist in the sidebar.
            row_drag::grip(ui, drag, drag_list, k, t);
            let o = RowOpts {
                selected: selecting.then(|| sel.rows.contains(&i)),
                remove: own.then_some(i),
                plays_col,
                lead: numbered.then_some(k + 1),
                ..rows.opts(liked, t, number(i, t), show_album)
            };
            let resp = arrive::item(ui, g, k, 10.0, |ui| track_row(ui, t, &o, acts));
            // A thin line between songs, from where their names start.
            if mac && k + 1 < n {
                let from = resp.rect.left() + if numbered { 100.0 } else if o.number.is_some() { 46.0 } else { 62.0 };
                ui.painter().hline(egui::Rangef::new(from, resp.rect.right() - 10.0), resp.rect.bottom(), egui::Stroke::new(1.0, theme::glass(0.07)));
            }
            if resp.clicked() {
                if selecting || mods.command || mods.shift {
                    // A run of picks is of the rows on show, in their order on screen.
                    sel.pick(page, i, mods.shift, shown.as_deref());
                } else if let Some(s) = shown.as_ref().filter(|_| reordered || find.searching(page)) {
                    // What's on show plays, in its order. (Hidden explicit songs alone: the queue
                    // leaves those out.)
                    acts.push(Action::PlayFound(s.iter().map(|&r| tracks[r].clone()).collect(), k));
                } else {
                    acts.push(Action::Play(tracks.to_vec(), i));
                }
            }
        });
    });
    if !movable {
        row_drag::carry(ui, drag, drag_list);
    } else if let Some(d) = row_drag::feedback(ui, drag, drag_list, row_drag::Rows { top, first: 0, lowest: 0, end: n, accent: rows.accent, spaced: None }) {
        // Past the last row on show is the end of the whole list.
        let whole = |r: usize| shown.as_ref().map_or(r, |s| s.get(r).copied().unwrap_or(tracks.len()));
        acts.push(Action::PlaylistMove { from: whole(d.from), gap: whole(d.gap), id: d.id });
    }
}

/// The Sort button and the box that narrow a page's song list, against the right edge of
/// its row of buttons.
fn find_box_right(ui: &mut Ui, find: &mut ListFind, sel: &mut Selection, page: &Page, tracks: &[Track]) {
    find_tools(ui, find, sel, page, tracks, &[], false, false, &mut Vec::new(), true);
}

/// The Sort button, then the find box; `right`: against the right edge of the row. Your own
/// playlist (`saved` has its orders) gets YouTube Music's Sort, the rest the app's own;
/// `busy`: it can't be sorted for now; `sorting`: because a sort of it is under way.
#[allow(clippy::too_many_arguments)]
fn find_tools(ui: &mut Ui, find: &mut ListFind, sel: &mut Selection, page: &Page, tracks: &[Track], saved: &[PlaylistSort], busy: bool, sorting: bool, acts: &mut Vec<Action>, right: bool) {
    let layout = if right { egui::Layout::right_to_left(egui::Align::Center) } else { egui::Layout::left_to_right(egui::Align::Center) };
    // A row of its own height: on a line of its own (under the page's buttons) the rest of
    // the page's height would be taken, with the row centred in it.
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 38.0), layout, |ui| {
        if right {
            find_field(ui, find, sel, page, tracks);
        }
        match page {
            Page::Playlist(id) if !saved.is_empty() => saved_sort_pill(ui, find, page, id, saved, busy, sorting, acts),
            _ => sort_pill(ui, find, page),
        }
        if !right {
            find_field(ui, find, sel, page, tracks);
        }
    });
}

/// What's looked for changing leaves no picks behind that can't be seen.
fn find_field(ui: &mut Ui, find: &mut ListFind, sel: &mut Selection, page: &Page, tracks: &[Track]) {
    if find.show(ui, page, tracks) && sel.page.as_ref() == Some(page) {
        sel.rows.clear();
        sel.anchor = None;
    }
}

/// The room [`sort_pill`] takes, at its widest.
const SORT_W: f32 = 175.0;

/// The orders `page`'s list can be shown in, its own order first. None for an album, which
/// keeps its track order.
fn sort_options(page: &Page) -> Vec<(Sort, &'static str)> {
    // Lists that come newest first can turn around. Loading YouTube Music's own sorts just to
    // look can't be used: past the first 100 songs its pages come back unsorted. (Your own
    // playlists use its menu instead, which saves the order: see `saved_sort_pill`.)
    let (own, newest_first) = match page {
        Page::Playlist(id) if id == super::LIKED_MUSIC => (crate::tr!("ui-recently-liked"), true),
        Page::Playlist(_) => (crate::tr!("ui-custom-order"), false),
        Page::Library(LibTab::Songs) => (crate::tr!("ui-recently-liked"), true),
        Page::Library(LibTab::Saved) => (crate::tr!("ui-recently-added"), true),
        Page::Library(LibTab::History) => (crate::tr!("ui-recently-played"), true),
        Page::Library(LibTab::Uploads) => (crate::tr!("ui-recently-added"), true),
        Page::Library(LibTab::Downloads) => (crate::tr!("ui-newest-first"), true),
        Page::Library(LibTab::Playlists | LibTab::Albums | LibTab::Artists | LibTab::Podcasts) => return vec![(Sort::Default, crate::tr!("ui-recent")), (Sort::Title, "A–Z"), (Sort::TitleDesc, "Z–A")],
        _ => return Vec::new(),
    };
    let mut options = vec![(Sort::Default, own)];
    if newest_first {
        options.push((Sort::Reversed, crate::tr!("ui-oldest-first")));
    }
    options.extend([(Sort::Title, crate::tr!("ui-title")), (Sort::Artist, crate::tr!("ui-artist")), (Sort::Album, crate::tr!("ui-album")), (Sort::Duration, crate::tr!("ui-duration"))]);
    options
}

/// A list's Sort button, with its orders in a menu. Away while the list is still coming in.
fn sort_pill(ui: &mut Ui, find: &mut ListFind, page: &Page) {
    let options = sort_options(page);
    if options.is_empty() || find.holding(page) {
        return;
    }
    let now = find.sort(page);
    let label = match options.iter().find(|(s, _)| *s == now && now != Sort::Default) {
        Some((_, name)) => tr!("ui-sort-by", name = *name),
        None => crate::tr!("ui-sort").to_owned(),
    };
    let resp = pill(ui, &label, None, false);
    widgets::menu_popup(&resp).show(|ui| {
        widgets::menu_body(ui, 190.0);
        for (s, name) in options {
            if widgets::menu_choice(ui, name, s == now) {
                find.set_sort(page, s);
            }
        }
    });
}

/// Your own playlist's Sort button: YouTube Music's orders, saved to the playlist as there,
/// which then loads again in the new order. Away while the list is still coming in.
#[allow(clippy::too_many_arguments)]
fn saved_sort_pill(ui: &mut Ui, find: &mut ListFind, page: &Page, id: &str, saved: &[PlaylistSort], busy: bool, sorting: bool, acts: &mut Vec<Action>) {
    if find.holding(page) {
        return;
    }
    // It comes in the order picked here: none of the app's own sorts on top.
    if find.sort(page) != Sort::Default {
        find.set_sort(page, Sort::Default);
    }
    // One sort at a time: what's ticked is stale until the playlist has loaded again.
    let label = match saved.iter().find(|s| s.on && !s.manual) {
        _ if sorting => crate::tr!("ui-sorting").to_owned(),
        Some(s) => tr!("ui-sort-by", name = s.name.as_str()),
        None => crate::tr!("ui-sort").to_owned(),
    };
    let resp = ui.add_enabled_ui(!busy, |ui| pill(ui, &label, None, false)).inner;
    widgets::menu_popup(&resp).show(|ui| {
        widgets::menu_body(ui, 190.0);
        for s in saved {
            if widgets::menu_choice(ui, &s.name, s.on) && !s.on {
                acts.push(Action::SortPlaylist(id.to_owned(), s.actions.clone()));
            }
        }
    });
}

/// A list page's "Select" button: turns select mode on and off.
fn select_pill(ui: &mut Ui, sel: &mut Selection, page: &Page) {
    let on = sel.on(page);
    if pill(ui, if on { crate::tr!("ui-done") } else { crate::tr!("ui-select") }, Some(icon::LIST_CHECKS), false).clicked() {
        if on { sel.clear() } else { sel.start(page) }
    }
}

/// The songs a page lists, and whether they're your own playlist's.
fn selectable<'a>(app: &'a App, page: &Page) -> Option<(&'a [Track], bool)> {
    match page {
        Page::Album(id) | Page::Playlist(id) => {
            app.opened(id).map(|o| &o.c).map(|c| (c.tracks.as_slice(), app.logged_in && c.owned && !c.is_album))
        }
        Page::Library(LibTab::Songs) => app.opened(super::LIKED_MUSIC).map(|o| (o.c.tracks.as_slice(), false)),
        Page::Library(LibTab::Saved) => app.opened(super::LIBRARY_SONGS).map(|o| (o.c.tracks.as_slice(), false)),
        Page::Library(LibTab::History) => app.history.as_deref().map(|h| (h, false)),
        Page::Library(LibTab::Uploads) => app.uploads.as_deref().map(|u| (u, false)),
        Page::Library(LibTab::Downloads) => app.downloads.as_deref().map(|d| (d, false)),
        _ => None,
    }
}

/// While selecting: a bar floating over the bottom of the page with what to do with the picks.
fn selection_bar(app: &mut App, ctx: &egui::Context, page: &Page, area: Rect) {
    if !app.selection.on(page) {
        return;
    }
    let Some((tracks, own)) = selectable(app, page) else { return };
    // With a list narrowed by find, "all" is what's on show.
    let shown = app.find.rows(page, tracks);
    let n = shown.as_ref().map_or(tracks.len(), Vec::len);
    // In the order on screen.
    let picked: Vec<Track> = match &shown {
        Some(s) => s.iter().filter(|i| app.selection.rows.contains(i)).map(|&i| tracks[i].clone()).collect(),
        None => app.selection.rows.iter().filter_map(|&i| tracks.get(i).cloned()).collect(),
    };
    let all = !picked.is_empty() && picked.len() == n;
    let all_liked = !picked.is_empty() && picked.iter().all(|t| app.liked.contains(&t.id));
    let unlike_target = all_liked.then(|| egui::Id::unique((page, picked.iter().map(|track| (&track.id, &track.stands_for)).collect::<Vec<_>>())));
    // Labelled buttons when there's room, icons with tooltips when the window is narrow.
    let wide = area.width() > 820.0;
    let button = |ui: &mut Ui, label: &str, glyph: char, primary: bool| {
        if wide { pill(ui, label, Some(glyph), primary) } else { widgets::icon_button(ui, glyph, 18.0, label, false) }
    };
    let mut acts = Vec::new();
    let mut toggle_all = false;
    let mut done = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    egui::Area::new(egui::Id::unique("selection-bar"))
        .order(egui::Order::Foreground)
        .pivot(Align2::CENTER_BOTTOM)
        // Above a floating player bar the page runs under.
        .fixed_pos(pos2(area.center().x, area.bottom() - 18.0 - app.page_insets[1]))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::menu_fill_solid())
                .corner_radius(ui.visuals().menu_corner_radius)
                .inner_margin(egui::Margin { left: 20, right: 10, top: 8, bottom: 8 })
                .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: theme::shade(0.22) })
                .show(ui, |ui| {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let count = if picked.is_empty() { crate::tr!("ui-select-songs").to_owned() } else { tr!("ui-selected-count", count = picked.len()) };
                        ui.label(RichText::new(count).font(theme::semibold(14.0)).color(theme::text()));
                        ui.add_space(10.0);
                        if !picked.is_empty() {
                            if button(ui, crate::tr!("ui-add-playlist"), icon::LIST_PLUS, true).clicked() {
                                acts.push(Action::AddToPlaylist(picked.clone()));
                            }
                            if own && button(ui, crate::tr!("ui-remove-playlist"), icon::LIST_MINUS, false).clicked() {
                                acts.push(Action::RemoveFromPlaylist(app.selection.rows.iter().copied().collect()));
                            }
                            let rate = match unlike_target {
                                Some(target) => widgets::unlike_pill(ui, crate::tr!("ui-unlike"), wide, target),
                                None => button(ui, crate::tr!("ui-like"), icon::HEART, false).clicked(),
                            };
                            if rate {
                                acts.push(Action::LikeMany(picked.clone(), !all_liked));
                            }
                            if button(ui, crate::tr!("ui-add-queue"), icon::LIST_MUSIC, false).clicked() {
                                acts.extend(picked.iter().cloned().map(Action::Enqueue));
                            }
                            if !matches!(page, Page::Library(LibTab::Downloads)) && button(ui, crate::tr!("settings-download"), icon::DOWNLOAD, false).clicked() {
                                acts.push(Action::DownloadMany(None, String::new(), Some(picked.clone())));
                            }
                        }
                        toggle_all = button(ui, if all { crate::tr!("ui-select-none") } else { crate::tr!("ui-select-all") }, icon::LIST_CHECKS, false).clicked();
                        done |= widgets::icon_button(ui, icon::X, 18.0, crate::tr!("ui-done-selecting"), false).clicked();
                    });
                });
        });
    if toggle_all {
        let page = page.clone();
        app.selection.start(&page);
        if !all {
            app.selection.rows = shown.map_or_else(|| (0..n).collect(), |s| s.into_iter().collect());
        }
    }
    if done || !acts.is_empty() {
        app.selection.clear();
    }
    app.actions.extend(acts);
}

// ------------------------------------------------------------------ home

/// Categories the home row leaves out (they're still under All categories).
fn left_out(title: &str) -> bool {
    title.eq_ignore_ascii_case("Hanukkah")
}

/// Explore's categories as the home row takes them: YouTube's order, with Marathi moved to
/// where the left-out one was (to the front when that one isn't there).
fn home_extras(groups: &[crate::ytm::MoodGroup]) -> Vec<&crate::ytm::Mood> {
    let mut all: Vec<_> = groups.iter().flat_map(|g| &g.moods).collect();
    let marathi = all.iter().position(|m| m.title.eq_ignore_ascii_case("Marathi")).map(|i| all.remove(i));
    let at = all.iter().position(|m| left_out(&m.title)).unwrap_or(0);
    all.retain(|m| !left_out(&m.title));
    if let Some(m) = marathi {
        all.insert(at.min(all.len()), m);
    }
    all
}

fn home(app: &mut App, ui: &mut Ui, now: f64) {
    let tablet = app.look().app.nav_item.sections;
    page_title(ui, crate::tr!("nav-listen-now"));
    // The Mac layout fills the row of moods out with Explore's categories: asked for once.
    let asked = egui::Id::unique("home-asked-moods");
    if tablet && app.explore.is_none() && app.home.is_some() && ui.ctx().data(|d| d.get_temp::<bool>(asked)).is_none() {
        ui.ctx().data_mut(|d| d.insert_temp(asked, true));
        let ids = app.preferred_artist_ids();
        app.backend.request(crate::backend::Req::Explore(ids));
    }
    if let Some(h) = &app.home
        && !h.chips.is_empty()
    {
        ui.add_space(6.0);
        let g = arrive::group(ui, "home-chips");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
            for (i, c) in h.chips.iter().filter(|c| !left_out(&c.title) || c.selected).enumerate() {
                if arrive::item(ui, g, i, 6.0, |ui| chip(ui, browse_label(&c.title), c.selected)).clicked() {
                    let params = if c.selected { None } else { c.params.clone() };
                    app.actions.push(Action::HomeChip(params));
                }
            }
            // As many categories as the line has room for, then the way to all of them.
            if let Some(e) = app.explore.as_ref().filter(|_| tablet) {
                let width = |ui: &Ui, label: &str| ui.painter().layout_no_wrap(label.to_owned(), theme::semibold(14.0), theme::text()).size().x + 28.0;
                let all = crate::tr!("home-all-categories");
                let keep = width(ui, all) + 10.0;
                let mut seen: HashSet<String> = h.chips.iter().map(|c| c.title.to_lowercase()).collect();
                let mut i = h.chips.len();
                for m in home_extras(&e.moods) {
                    if !seen.insert(m.title.to_lowercase()) {
                        continue;
                    }
                    if ui.available_size_before_wrap().x < width(ui, &m.title) + keep {
                        break;
                    }
                    if arrive::item(ui, g, i, 6.0, |ui| chip(ui, &m.title, false)).clicked() {
                        app.actions.push(Action::Go(Page::Mood(m.params.clone())));
                    }
                    i += 1;
                }
                if ui.available_size_before_wrap().x >= keep - 10.0 && arrive::item(ui, g, i, 6.0, |ui| chip(ui, all, false)).clicked() {
                    app.actions.push(Action::Go(Page::Explore));
                }
            }
        });
    }
    // A refresh keeps showing the current feed; the skeleton is only for an empty one.
    if app.home.as_ref().is_none_or(|h| app.home_loading && h.shelves.is_empty()) {
        placeholder(app, ui, now, 3, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    let Some(h) = &app.home else { return };
    if h.shelves.is_empty() {
        ui.add_space(40.0);
        ui.label(RichText::new(crate::tr!("nav-empty")).color(theme::text_dim()));
    }
    let mut more_picks = None;
    let mut led = false;
    let picks = crate::model::quick_picks(&h.shelves, app.locale.hl);
    for (i, s) in h.shelves.iter().enumerate() {
        let id = format!("home-{i}-{}", s.title);
        let title = match s.title.as_str() {
            "Listen again" => tr!("nav-listen-again"),
            "Quick picks" => tr!("nav-quick-picks"),
            "Your mixes" => tr!("nav-your-mixes"),
            _ => browse_label(&s.title),
        };
        match &s.kind {
            ShelfKind::Cards(cards) => {
                let cards: Vec<&Card> = cards.iter().filter(|c| !matches!(&c.target, Target::Song(t) if !rows.shows(t))).collect();
                if cards.is_empty() {
                    continue;
                }
                if !led {
                    led = true;
                    if tablet {
                        let picks = top_picks(&h.shelves, i, |c| !matches!(&c.target, Target::Song(t) if !rows.shows(t)));
                        pick_row(ui, Tall { id: &id, title, strap: None, thumb: None, lead: true, badge: None }, &picks, &app.liked, &mut app.actions);
                    } else {
                        hero_row(ui, &id, title, &cards, &mut app.actions);
                    }
                    continue;
                }
                let (strap, thumb) = if s.own { (None, None) } else { (s.strapline.as_deref(), s.strap_thumb.as_deref()) };
                cards_shelf(ui, &app.liked, &mut app.actions, &id, title, strap, thumb, &cards);
            }
            ShelfKind::Songs { tracks, rows: n } => {
                if picks != Some(i) && episode_row(ui, tracks.iter().filter(|t| rows.shows(t)), &id, title, s.strapline.as_deref(), &app.liked, &mut app.actions) {
                    continue;
                }
                let reached_end = song_grid(ui, &rows, &app.liked, &mut app.actions, &id, title, s.strapline.as_deref(), tracks, *n);
                if picks == Some(i) && reached_end && !h.picks_loading && !h.picks_expanded {
                    more_picks = tracks.last().map(|t| t.id.clone());
                }
            }
        }
    }
    let loading_more = h.loading_more.is_some();
    if let Some(seed) = more_picks
        && let Some(h) = &mut app.home
    {
        h.picks_loading = true;
        app.backend.request(crate::backend::Req::MoreQuickPicks(seed));
    }
    if loading_more {
        widgets::skeleton(ui, now, 1, CARD);
    }
}

/// Cards scrolling sideways under a shelf's title.
#[allow(clippy::too_many_arguments)]
fn cards_shelf(ui: &mut Ui, liked: &HashSet<String>, acts: &mut Vec<Action>, id: &str, title: &str, strap: Option<&str>, thumb: Option<&str>, cards: &[&Card]) {
    if tall_shelf(cards.iter().copied()) {
        let cards: Vec<(&Card, Option<&str>)> = cards.iter().map(|c| (*c, None)).collect();
        pick_row(ui, Tall { id, title, strap, thumb, lead: false, badge: None }, &cards, liked, acts);
        return;
    }
    let g = arrive::group(ui, id);
    let (l, r) = arrive::item(ui, g, 0, 10.0, |ui| shelf_header(ui, title, strap, thumb, true));
    let nudge = r as i32 - l as i32;
    h_scroll(ui, id, nudge, cards.len(), CARD, 18.0, |ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        for (i, c) in cards.iter().enumerate() {
            let is_liked = matches!(&c.target, Target::Song(t) if liked.contains(&t.id));
            arrive::item(ui, g, 1 + i, 16.0, |ui| card(ui, c, CARD, is_liked, None, acts));
        }
    });
}

// ------------------------------------------------------------------ explore

fn explore(app: &mut App, ui: &mut Ui, now: f64) {
    page_title(ui, crate::tr!("nav-browse"));
    if app.explore.is_none() {
        placeholder(app, ui, now, 2, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    let Some(e) = &app.explore else { return };
    let heading = if app.logged_in { crate::tr!("nav-new-releases-for-you") } else { crate::tr!("nav-new-releases") };
    if app.look().app.nav_item.sections {
        // One row that scrolls, under one heading.
        card_row(ui, "ex-hero", heading, &e.new_albums, &mut app.actions);
    } else {
        let lead: Vec<&Card> = e.new_albums.iter().take(5).collect();
        hero_row(ui, "ex-hero", heading, &lead, &mut app.actions);
        if e.new_albums.len() > 5 {
            card_row(ui, "ex-new", heading, &e.new_albums[5..], &mut app.actions);
        }
    }
    if !e.top.is_empty() {
        song_grid(ui, &rows, &app.liked, &mut app.actions, "ex-top", crate::tr!("nav-top-songs"), None, &e.top, 4);
    }
    card_row(ui, "ex-charts", crate::tr!("nav-charts"), &e.charts, &mut app.actions);
    for g in &e.moods {
        mood_grid(ui, g, &mut app.mood_art, &mut app.actions);
    }
    app.mood_art.pump(&app.backend);
}

/// Translate standard browse labels while keeping YouTube's titles and filter params intact.
pub(super) fn browse_label(title: &str) -> &str {
    match title {
        "Moods & genres" => tr!("nav-mood-genres"),
        "Podcasts" => tr!("nav-podcasts"),
        "Moods & moments" => tr!("mood-group-moments"),
        "Genres" => tr!("mood-group-genres"),
        "Autumn" => tr!("mood-autumn"),
        "Chill" => tr!("mood-chill"),
        "Commute" => tr!("mood-commute"),
        "Energize" => tr!("mood-energize"),
        "Feel good" => tr!("mood-feel-good"),
        "Focus" => tr!("mood-focus"),
        "Gaming" => tr!("mood-gaming"),
        "Party" => tr!("mood-party"),
        "Relax" => tr!("mood-relax"),
        "Romance" => tr!("mood-romance"),
        "Sad" => tr!("mood-sad"),
        "Sleep" => tr!("mood-sleep"),
        "Summer" => tr!("mood-summer"),
        "Winter" => tr!("mood-winter"),
        "Workout" => tr!("mood-workout"),
        "African" => tr!("genre-african"),
        "Arabic" => tr!("genre-arabic"),
        "Blues" => tr!("genre-blues"),
        "Bollywood & Indian" => tr!("genre-bollywood"),
        "Classical" => tr!("genre-classical"),
        "Country & Americana" => tr!("genre-country"),
        "Dance & electronic" => tr!("genre-dance"),
        "Decades" => tr!("genre-decades"),
        "Family" => tr!("genre-family"),
        "Folk & acoustic" => tr!("genre-folk"),
        "German hip-hop" => tr!("genre-german-hip-hop"),
        "German pop" => tr!("genre-german-pop"),
        "Hip-hop" => tr!("genre-hip-hop"),
        "Indie & alternative" => tr!("genre-indie"),
        "J-Pop" => tr!("genre-j-pop"),
        "Jazz" => tr!("genre-jazz"),
        "K-Pop" => tr!("genre-k-pop"),
        "Latin" => tr!("genre-latin"),
        "Mandopop & cantopop" => tr!("genre-mandopop"),
        "Metal" => tr!("genre-metal"),
        "Pop" => tr!("genre-pop"),
        "R&B & soul" => tr!("genre-rnb"),
        "Reggae & caribbean" => tr!("genre-reggae"),
        "Rock" => tr!("genre-rock"),
        "Schlager" => tr!("genre-schlager"),
        "Soundtracks & musicals" => tr!("genre-soundtracks"),
        "Throwback" => tr!("home-throwback"),
        "Song mixes" => tr!("home-song-mixes"),
        _ => title,
    }
}

/// A group of Moods & genres: its categories in as many columns as fit, each opening its page.
fn mood_grid(ui: &mut Ui, g: &crate::ytm::MoodGroup, art: &mut super::mood_art::MoodArt, acts: &mut Vec<Action>) {
    let arr = arrive::group(ui, ("moods", &g.title));
    arrive::item(ui, arr, 0, 10.0, |ui| shelf_header(ui, browse_label(&g.title), None, None, false));
    let gap = 14.0;
    let w = ui.available_width();
    let cols = ((w + gap) / (190.0 + gap)).floor().max(1.0);
    // A little under the exact share, so rounding never pushes the last one to a new line.
    let bw = ((w - gap * (cols - 1.0)) / cols - 0.5).max(60.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        for (i, m) in g.moods.iter().enumerate() {
            if arrive::item(ui, arr, 1 + i / 2, 10.0, |ui| mood_button(ui, m, bw, art)).clicked() {
                acts.push(Action::Go(Page::Mood(m.params.clone())));
            }
        }
    });
}

/// A category's button. In the Mac layout it's a tile: a picture from the category under a
/// wash of its own colour (the plain colour until the picture is here), its name in the
/// corner. Elsewhere, its name, and the stripe of its colour down the left edge.
fn mood_button(ui: &mut Ui, m: &crate::ytm::Mood, w: f32, art: &mut super::mood_art::MoodArt) -> egui::Response {
    let mac = crate::preset::active().app.nav_item.sections;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, if mac { 118.0 } else { 48.0 }), Sense::click());
    let title = browse_label(&m.title);
    let resp = named(resp, title).on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    if mac {
        let [_, r, g, b] = m.color.to_be_bytes();
        const R: f32 = 12.0;
        let colour = Color32::from_rgb(r, g, b);
        let down = theme::anim_bool(ui.ctx(), resp.id.with("p"), resp.is_pointer_button_down_on(), 0.12);
        let tile = Rect::from_center_size(rect.center() - vec2(0.0, 2.0 * h), rect.size() * (1.0 + 0.012 * h - 0.025 * down));
        widgets::soft_shadow(ui, tile.translate(vec2(0.0, 5.0)), R, 16.0, 0.3 * h.clamp(0.0, 1.0));
        ui.painter().rect_filled(tile, R, theme::lerp_color(colour, Color32::BLACK, 0.32 - 0.14 * h));
        if let Some(card) = art.get(&m.params) {
            widgets::paint_cover_wide(ui, tile, &card.thumbs, R, 1.0 + 0.05 * h);
            let dark = theme::lerp_color(colour, Color32::BLACK, 0.45);
            super::shell::cover_vgradient(ui.painter(), tile, egui::CornerRadius::same(R as u8), 0.0, theme::with_alpha(colour, 0.18), theme::with_alpha(dark, 0.94 - 0.1 * h));
        }
        ui.painter().rect_stroke(tile, R, egui::Stroke::new(1.0, theme::glass(0.1 + 0.1 * h)), egui::StrokeKind::Inside);
        widgets::text_at(ui, pos2(tile.left() + 14.0, tile.bottom() - 30.0), title, theme::bold(15.0), Color32::WHITE, w - 28.0);
        widgets::focus_ring(ui, &resp, tile, R);
        return resp;
    }
    let radius = (crate::preset::active().chrome.radius * 0.4).clamp(4.0, 12.0) as u8;
    let p = ui.painter();
    p.rect_filled(rect, radius, theme::glass(0.08 + 0.06 * h));
    let [_, r, g, b] = m.color.to_be_bytes();
    let stripe = Rect::from_min_size(rect.min, vec2(6.0, rect.height()));
    p.rect_filled(stripe, egui::CornerRadius { nw: radius, sw: radius, ne: 0, se: 0 }, Color32::from_rgb(r, g, b));
    let font = theme::semibold(14.5);
    let y = rect.center().y - ui.fonts_mut(|f| f.row_height(&font)) / 2.0;
    widgets::text_at(ui, pos2(rect.left() + 20.0, y), title, font, theme::text(), w - 28.0);
    resp
}

/// A Moods & genres category: its shelves of playlists.
fn mood(app: &mut App, ui: &mut Ui, params: &str, now: f64) {
    let Some(m) = app.mood.as_ref().filter(|m| m.params == params) else {
        placeholder(app, ui, now, 3, CARD);
        return;
    };
    page_title(ui, browse_label(&m.title));
    let rows = Rows::new(app, now);
    let mut led = !app.look().app.nav_item.sections;
    for (i, s) in m.shelves.iter().enumerate() {
        let id = format!("mood-{i}-{}", s.title);
        match &s.kind {
            ShelfKind::Cards(cards) => {
                let cards: Vec<&Card> = cards.iter().filter(|c| !matches!(&c.target, Target::Song(t) if !rows.shows(t))).collect();
                if !cards.is_empty() && !led {
                    // Opens with the tall cards, as Listen Now does.
                    led = true;
                    let picks = top_picks(&m.shelves, i, |c| !matches!(&c.target, Target::Song(t) if !rows.shows(t)));
                    pick_row(ui, Tall { id: &id, title: &s.title, strap: None, thumb: None, lead: true, badge: None }, &picks, &app.liked, &mut app.actions);
                } else if !cards.is_empty() {
                    cards_shelf(ui, &app.liked, &mut app.actions, &id, &s.title, s.strapline.as_deref(), s.strap_thumb.as_deref(), &cards);
                }
            }
            ShelfKind::Songs { tracks, rows: n } => {
                if !episode_row(ui, tracks.iter().filter(|t| rows.shows(t)), &id, &s.title, s.strapline.as_deref(), &app.liked, &mut app.actions) {
                    song_grid(ui, &rows, &app.liked, &mut app.actions, &id, &s.title, s.strapline.as_deref(), tracks, *n);
                }
            }
        }
    }
}

pub(super) fn page_title(ui: &mut Ui, title: &str) {
    ui.add_space(14.0);
    ui.label(RichText::new(title).font(theme::bold(34.0)).color(theme::text()));
    if crate::preset::active().app.nav_item.sections {
        ui.add_space(4.0);
        let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(line, 0.0, theme::glass(0.1));
    }
    // For the top bar, which shows it once this one has scrolled away.
    let pass = ui.ctx().cumulative_pass_nr();
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("page-title"), (title.to_owned(), pass)));
}

// ------------------------------------------------------------------ search

fn search(app: &mut App, ui: &mut Ui, q: &str, now: f64) {
    let pick = super::transfer::pick_banner(app, ui);
    if app.logged_in {
        scope_tabs(app, ui, q);
    }
    let scope = app.scope_for(q);
    if shown_results(&app.search, &app.scoped, q, scope).is_none() {
        placeholder(app, ui, now, 2, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    // A song played from here starts its radio, as in YouTube Music, rather than the other
    // results queued after it; the one playing pauses or resumes.
    let current = app.current_id().map(str::to_owned);
    let play = |t: &Track| {
        if pick {
            Action::TransferPick(t.clone())
        } else if current.as_deref() == Some(t.id.as_str()) {
            Action::TogglePlay
        } else {
            Action::Radio(t.clone())
        }
    };
    let Some(r) = shown_results(&app.search, &app.scoped, q, scope) else { return };
    let acts = &mut app.actions;
    let liked = &app.liked;
    // Songs here can be dragged onto a playlist in the sidebar, but not into another order.
    let drag = &mut app.row_drag;
    let ids = |section: &str| egui::Id::unique(("search", section));
    let tracks: Vec<&Track> = r.tracks.iter().filter(|t| rows.shows(t)).collect();
    let videos: Vec<&Track> = r.videos.iter().filter(|t| rows.shows(t)).collect();
    let episodes: Vec<&Track> = r.episodes.iter().filter(|t| rows.shows(t)).collect();
    let addons = crate::addons::remote::list();
    let addon_results: Vec<_> = r.addons.iter().filter(|result| !pick && addons.iter().any(|addon| addon.enabled && addon.id == result.source)).collect();
    if tracks.is_empty() && videos.is_empty() && r.artists.is_empty() && r.albums.is_empty() && r.playlists.is_empty() && r.community.is_empty() && r.podcasts.is_empty() && episodes.is_empty() && addon_results.is_empty() {
        page_title(
            ui,
            match scope {
                Scope::Everywhere => crate::tr!("nav-no-results"),
                Scope::Library => crate::tr!("nav-no-library-results"),
                Scope::Uploads => crate::tr!("nav-no-upload-results"),
            },
        );
        return;
    }
    ui.add_space(8.0);
    // Top result: the first artist when the query names one, otherwise the first song.
    let top_card = |ui: &mut Ui, acts: &mut Vec<Action>| {
        if let Some(top) = r.artists.first().filter(|a| a.title.eq_ignore_ascii_case(q.trim())) {
            top_result(ui, top, false, false, acts);
        } else if let Some(t) = tracks.first().copied() {
            let c = Card {
                title: t.title.clone(),
                subtitle: format!("{} • {}", tr!("ui-song"), t.artist_line()),
                thumbs: t.thumbs.clone(),
                target: Target::Song(t.clone()),
                round: false,
                links: t.artists.clone(),
            };
            top_result(ui, &c, liked.contains(&t.id), pick, acts);
        }
    };
    let mut songs = |ui: &mut Ui, acts: &mut Vec<Action>| {
        ui.vertical(|ui| {
            ui.label(RichText::new(crate::tr!("nav-songs")).font(theme::bold(24.0)));
            ui.add_space(8.0);
            let plays_col = tracks.iter().take(4).any(|t| t.plays.is_some());
            let g = arrive::group(ui, "search-songs");
            for (i, t) in tracks.iter().copied().take(4).enumerate() {
                // Its own scope, so a picked-up row dims alone.
                ui.push_id(i, |ui| {
                    row_drag::grip(ui, drag, ids("songs"), i, t);
                    let o = RowOpts { pick, plays_col, ..rows.opts(liked, t, None, false) };
                    if arrive::item(ui, g, i, 10.0, |ui| track_row(ui, t, &o, acts)).clicked() {
                        acts.push(play(t));
                    }
                });
            }
            row_drag::carry(ui, drag, ids("songs"));
        });
    };
    // Songs beside it while there's room for their rows, else under it.
    if !tracks.is_empty() && ui.available_width() >= TOP_RESULT_W + TOP_RESULT_GAP + SONGS_MIN_W {
        ui.horizontal_top(|ui| {
            top_card(ui, acts);
            ui.add_space(TOP_RESULT_GAP);
            songs(ui, acts);
        });
    } else {
        top_card(ui, acts);
        if !tracks.is_empty() {
            ui.add_space(26.0);
            songs(ui, acts);
        }
    }
    card_row(ui, "s-artists", crate::tr!("nav-artists"), &r.artists, acts);
    card_row(ui, "s-albums", crate::tr!("nav-albums"), &r.albums, acts);
    if !videos.is_empty() && !app.hide_search_videos {
        ui.add_space(26.0);
        ui.label(RichText::new(crate::tr!("nav-videos")).font(theme::bold(24.0)));
        ui.add_space(10.0);
        let plays_col = videos.iter().take(6).any(|t| t.plays.is_some());
        for (i, t) in videos.iter().copied().take(6).enumerate() {
            ui.push_id(("videos", i), |ui| {
                row_drag::grip(ui, drag, ids("videos"), i, t);
                let o = RowOpts { pick, plays_col, ..rows.opts(liked, t, None, false) };
                if track_row(ui, t, &o, acts).clicked() {
                    acts.push(play(t));
                }
            });
        }
        row_drag::carry(ui, drag, ids("videos"));
    }
    if tracks.len() > 4 {
        ui.add_space(26.0);
        ui.label(RichText::new(crate::tr!("nav-more-songs")).font(theme::bold(24.0)));
        ui.add_space(10.0);
        let plays_col = tracks.iter().skip(4).any(|t| t.plays.is_some());
        let g = arrive::group(ui, "search-more");
        for (i, t) in tracks.iter().copied().skip(4).enumerate() {
            ui.push_id(("more", i), |ui| {
                row_drag::grip(ui, drag, ids("more"), i, t);
                let o = RowOpts { pick, plays_col, ..rows.opts(liked, t, None, true) };
                if arrive::item(ui, g, i, 10.0, |ui| track_row(ui, t, &o, acts)).clicked() {
                    acts.push(play(t));
                }
            });
        }
        row_drag::carry(ui, drag, ids("more"));
    }
    card_row(ui, "s-pl", crate::tr!("nav-playlists"), &r.playlists, acts);
    card_row(ui, "s-community", crate::tr!("nav-community-playlists"), &r.community, acts);
    card_row(ui, "s-podcasts", crate::tr!("nav-podcasts"), &r.podcasts, acts);
    if !episodes.is_empty() {
        ui.add_space(26.0);
        ui.label(RichText::new(crate::tr!("nav-episodes")).font(theme::bold(24.0)));
        ui.add_space(10.0);
        for (i, t) in episodes.iter().copied().take(6).enumerate() {
            ui.push_id(("episodes", i), |ui| {
                row_drag::grip(ui, drag, ids("episodes"), i, t);
                let o = RowOpts { pick, ..rows.opts(liked, t, None, false) };
                if track_row(ui, t, &o, acts).clicked() {
                    // An episode plays alone: a radio from it would queue songs after it.
                    acts.push(match play(t) {
                        Action::Radio(t) => Action::Play(vec![t], 0),
                        other => other,
                    });
                }
            });
        }
        row_drag::carry(ui, drag, ids("episodes"));
    }
    for result in addon_results {
        ui.add_space(26.0);
        let name = result.name.as_str();
        ui.label(RichText::new(tr!("search-addon-results", name = name)).font(theme::bold(24.0)));
        ui.add_space(10.0);
        ui.push_id(&result.source, |ui| {
            widgets::visible_rows(ui, result.tracks.len(), |ui, i| {
                let track = &result.tracks[i];
                let options = rows.opts(liked, track, None, true);
                if track_row(ui, track, &options, acts).clicked() {
                    acts.push(Action::Play(result.tracks.clone(), i));
                }
            });
        });
    }
}

/// YT Music, Library and Uploads over a search's results, as on music.youtube.com: all of
/// YouTube Music, or only what's in your library or what you uploaded. Like the library's
/// tabs they swap in place, and the one shown refreshes.
fn scope_tabs(app: &mut App, ui: &mut Ui, q: &str) {
    let shown = app.scope_for(q);
    let mut picked = None;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let everywhere = if crate::addons::remote::list().iter().any(|addon| addon.enabled) { tr!("search-all-sources") } else { "YT Music" };
        for (scope, label) in [(Scope::Everywhere, everywhere), (Scope::Library, crate::tr!("nav-library")), (Scope::Uploads, crate::tr!("nav-uploads"))] {
            if chip(ui, label, scope == shown).clicked() {
                picked = Some(scope);
            }
        }
    });
    ui.add_space(6.0);
    match picked {
        Some(scope) if scope == shown => app.refresh(),
        Some(scope) => {
            app.search_scope = (q.to_owned(), scope);
            app.page_loaded();
        }
        None => {}
    }
}

/// The results of the search tab shown, once they're in.
fn shown_results<'a>(search: &'a Option<SearchResults>, scoped: &'a [SearchResults], q: &str, scope: Scope) -> Option<&'a SearchResults> {
    match scope {
        Scope::Everywhere => search.as_ref().filter(|r| r.query == q),
        _ => scoped.iter().find(|r| r.query == q && r.scope == scope),
    }
}

/// The Top result card's width, and the gap after it when Songs are beside it.
const TOP_RESULT_W: f32 = 420.0;
const TOP_RESULT_GAP: f32 = 24.0;
/// The narrowest Songs column shown beside Top result: below it, Songs go under it.
const SONGS_MIN_W: f32 = 320.0;

/// `pick`: choosing a transfer match, so clicking a song picks it.
fn top_result(ui: &mut Ui, c: &Card, liked: bool, pick: bool, acts: &mut Vec<Action>) {
    ui.vertical(|ui| {
        ui.label(RichText::new(crate::tr!("nav-top-result")).font(theme::bold(24.0)));
        ui.add_space(8.0);
        // Narrower in a window too narrow for it.
        let w = ui.available_width().clamp(260.0, TOP_RESULT_W);
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 236.0), Sense::click());
        let resp = named(resp, &c.title).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.contains_pointer(), 0.2);
        ui.painter().rect_filled(rect, 14.0, theme::glass(0.07 + 0.05 * h));
        let img = Rect::from_min_size(rect.min + vec2(20.0, 20.0), Vec2::splat(110.0));
        paint_cover(ui, img, &c.thumbs, if c.round { 55.0 } else { theme::card_radius() }, 1.0);
        let x = rect.left() + 20.0;
        widgets::text_at(ui, pos2(x, img.bottom() + 16.0), &c.title, theme::bold(26.0), theme::text(), rect.width() - 40.0);
        widgets::linked_text(ui, pos2(x, img.bottom() + 52.0), &c.subtitle, &c.links, theme::regular(14.0), theme::text_dim(), rect.width() - 40.0, acts);
        // Floating play button
        let pc = rect.right_bottom() + vec2(-44.0, -44.0 + 6.0 * (1.0 - h));
        let pr = Rect::from_center_size(pc, Vec2::splat(52.0));
        let active = widgets::active_state(ui, &c.target);
        let playing = active == Some(true);
        let label = if playing { tr!("player-pause-item", title = c.title.as_str()) } else { tr!("player-play-item", title = c.title.as_str()) };
        let p = named(ui.interact(pr, resp.id.with("play"), Sense::click()), &label).on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.painter().circle_filled(pc, 26.0, theme::with_alpha(Color32::WHITE, 0.4 + 0.6 * h));
        let nudge = if playing { 0.0 } else { 1.5 };
        widgets::play_pause_glyph(ui, pc + vec2(nudge, 0.0), 10.0, Color32::from_gray(15), playing);
        let behavior = if matches!(c.target, Target::Song(_)) { egui::PopupCloseBehavior::CloseOnClickOutside } else { egui::PopupCloseBehavior::CloseOnClick };
        // Right-click anywhere on the card opens its menu, even over the play button or a linked name.
        widgets::right_click_menu(&resp)
            .close_behavior(behavior)
            .show(|ui| widgets::card_menu_contents(ui, c, liked, None, acts));
        if p.clicked() {
            acts.push(match &c.target {
                _ if active.is_some() => Action::TogglePlay,
                Target::Song(t) => Action::Radio(t.clone()),
                t => Action::PlayCollection(t.clone(), false),
            });
        } else if resp.clicked() {
            acts.push(match &c.target {
                Target::Song(t) if pick => Action::TransferPick(t.clone()),
                t => Action::Open(t.clone()),
            });
        }
    });
}

// ------------------------------------------------------------------ album / playlist

/// The page's left margin, in the window's central panel.
const PAGE_MARGIN: f32 = 28.0;

fn collection(app: &mut App, ui: &mut Ui, id: &str, now: f64) {
    if app.opened(id).is_none() {
        placeholder(app, ui, now, 1, 232.0);
        return;
    }
    let rows = Rows::new(app, now);
    let downloaded = all_downloaded(app, id);
    let run = app.download_runs.iter().find(|r| r.key == id).map(|r| (r.done, r.total, r.cancelled));
    let Some(o) = app.lists.get(id) else { return };
    // Sorted once all of it is here: until then it plays as it arrives.
    app.find.hold(&app.page, !o.complete);
    let (c, more) = (&o.c, app.receiving(id));
    // A sort of it is under way. None starts while it loads (what's ticked may be stale) or a
    // drag is still being saved (the load after the sort would wait for it).
    let sorting = app.sorting.contains_key(id);
    let busy = sorting || app.lists.loading(id) || app.lists.moving(id);
    let acts = &mut app.actions;
    let tracks = &c.tracks;
    let is_album = c.is_album;
    let look = &crate::preset::active();
    // Under the art, fading out down the header: one more picture, already loaded for the cover.
    if let Some(a) = look.app.immersive_header {
        let top = ui.cursor().min;
        let band = Rect::from_min_max(pos2(ui.max_rect().left(), top.y), pos2(ui.max_rect().right(), top.y + 340.0));
        // On a pale page the picture stays faint: dark text goes over it.
        let shown = look.app.header_image_alpha.unwrap_or(a) * if theme::light() { 0.35 } else { 1.0 };
        widgets::paint_cover_fill(ui, band, &c.thumbs, theme::with_alpha(Color32::WHITE, shown));
        match look.app.header_gradient {
            Some([from, to]) => super::shell::vgradient(ui.painter(), band, theme::shade(from), theme::shade(to)),
            None => super::shell::vgradient(ui.painter(), band, Color32::TRANSPARENT, look.solid()),
        }
    }
    // How far down the cover and the buttons beside it reached last frame: the card goes
    // behind all of it, a description and a second line of buttons included.
    let reach_id = egui::Id::unique(("header-reach", id));
    let header_top = ui.cursor().min.y;
    let mac = look.app.nav_item.sections;
    if mac && look.app.immersive_header.is_none() {
        // The cover again, blurred far past knowing, fading into the page.
        let clip = ui.clip_rect();
        let band = Rect::from_min_max(pos2(ui.max_rect().left() - PAGE_MARGIN, header_top - 90.0), pos2(ui.max_rect().right() + 40.0, header_top + 380.0));
        let mut under = ui.new_child(egui::UiBuilder::new().max_rect(band));
        under.set_clip_rect(clip.with_min_x(clip.left() - PAGE_MARGIN));
        widgets::paint_cover_fill_soft(&under, band, header_art(c), 0.0, Color32::from_gray(if theme::light() { 255 } else { 120 }));
        let page_colour = look.solid();
        under.painter().rect_filled(band, 0.0, theme::with_alpha(page_colour, if theme::light() { 0.75 } else { 0.4 }));
        super::shell::vgradient(under.painter(), band.with_min_y(band.top() + 120.0), Color32::TRANSPARENT, page_colour);
    } else if look.app.immersive_header.is_none() && super::shell::glass_on() {
        let top = header_top;
        let reach = ui.ctx().data(|d| d.get_temp::<f32>(reach_id)).unwrap_or(250.0);
        let card = Rect::from_min_max(pos2(ui.max_rect().left() - 14.0, top + 2.0), pos2(ui.max_rect().right() + 6.0, top + (reach + 14.0).max(272.0)));
        let clip = ui.clip_rect().with_min_x(ui.clip_rect().left() - PAGE_MARGIN);
        let mut under = ui.new_child(egui::UiBuilder::new().max_rect(card));
        under.set_clip_rect(clip);
        widgets::paint_cover_fill_soft(&under, card, &c.thumbs, 24.0, Color32::from_gray(190));
        under.painter().rect_filled(card, 24.0, crate::shader::tint(Color32::from_black_alpha(160)));
        under.painter().rect_stroke(card, 24.0, egui::Stroke::new(1.0, Color32::from_white_alpha(22)), egui::StrokeKind::Inside);
    }
    ui.add_space(18.0);
    let side = if mac { 250.0 } else { 232.0 };
    let art = if mac { header_art(c) } else { &c.thumbs };
    // Where the name ends, to know when it has scrolled away.
    let mut title_foot = f32::INFINITY;
    // The Mac layout stacks them down the middle: cover, words, buttons.
    let across = if mac { egui::Layout::top_down(egui::Align::Center) } else { egui::Layout::left_to_right(egui::Align::Min) };
    let down = egui::Layout::top_down(if mac { egui::Align::Center } else { egui::Align::Min });
    let header = ui.allocate_ui_with_layout(vec2(ui.available_width(), 0.0), across, |ui| {
        let (img, img_resp) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
        let img = if look.app.header_art_hover != 1.0 { Rect::from_center_size(img.center(), img.size() * (1.0 + (look.app.header_art_hover - 1.0) * theme::anim_bool(ui.ctx(), "header-art-h", img_resp.hovered(), 0.2))) } else { img };
        let [sy, sb, sa] = look.app.header_art_shadow.unwrap_or([0.0, 40.0, 0.5]);
        widgets::soft_shadow(ui, img.translate(vec2(0.0, sy)), 10.0, sb, sa);
        paint_cover(ui, img, art, theme::card_radius() + 2.0, 1.0);
        widgets::download_veil(ui, img, theme::card_radius() + 2.0, id);
        ui.add_space(if mac { 18.0 } else { 26.0 });
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 0.0), down, |ui| {
            let full = ui.available_width();
            if !mac {
                ui.add_space(24.0);
            }
            ui.allocate_ui_with_layout(vec2(full.min(760.0), 0.0), down, |ui| {
                ui.set_max_width(full.min(760.0));
                let kind = if is_album { tr!("ui-album") } else if c.is_show() { tr!("ui-podcast") } else { tr!("transfer-playlist") };
                if !mac {
                    ui.label(RichText::new(kind.to_uppercase()).font(theme::semibold(12.0)).color(theme::text_dim()));
                }
                let title = if mac {
                    ui.add(egui::Label::new(RichText::new(&c.title).font(theme::bold(40.0)).color(theme::text())).truncate())
                } else {
                    ui.label(RichText::new(&c.title).font(theme::weighted(look.app.header_title_weight, look.app.header_title_px)).color(theme::text()))
                };
                title_foot = title.rect.bottom();
                ui.add_space(2.0);
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
                let total: u32 = tracks.iter().filter_map(|t| t.duration).sum();
                let mut line = c.byline();
                if mac {
                    // One quiet line: who, how many, how long.
                    if c.count.is_none() && !tracks.is_empty() {
                        let count = c.item_count(tracks.len() as u64);
                        line = if line.is_empty() { count } else { format!("{line} • {count}") };
                    }
                    if total > 0 {
                        line = format!("{line} • {}", tr!("transfer-minutes", count = total / 60));
                    }
                }
                let from = if mac {
                    let w = ui.painter().layout_no_wrap(line.clone(), theme::regular(15.0), theme::text_dim()).size().x.min(r.width());
                    pos2(r.center().x - w / 2.0, r.top())
                } else {
                    r.min
                };
                widgets::linked_text(ui, from, &line, &c.artists, theme::regular(15.0), theme::text_dim(), r.right() - from.x, acts);
                if total > 0 && !mac {
                    ui.label(
                        RichText::new(format!("{} • {}", c.item_count(tracks.len() as u64), tr!("transfer-minutes", count = total / 60))).font(theme::regular(13.5)).color(theme::text_faint()),
                    );
                }
                if let Some(d) = c.description.as_deref().filter(|d| !d.trim().is_empty()) {
                    ui.add_space(6.0);
                    let trimmed = d.trim();
                    let g = widgets::galley_wrapped(ui, trimmed, theme::regular(13.5), theme::text_dim(), ui.available_width(), 2);
                    let resp = ui.label(g.clone());
                    if widgets::is_elided(&g, trimmed) {
                        resp.on_hover_text(trimmed);
                    }
                }
            });
            ui.add_space(16.0);
            // The most these buttons take (Save to library's the widest); below that, the
            // find box takes a line of its own.
            const BUTTONS_W: f32 = 820.0;
            let tools_w = super::find::BOX_W + if is_album { 0.0 } else { SORT_W };
            let beside = !mac && full >= BUTTONS_W + tools_w;
            let page = &app.page;
            let (selection, find) = (&mut app.selection, &mut app.find);
            ui.horizontal(|ui| {
                // Centred by what the buttons took last frame.
                let row_w = egui::Id::unique(("header-buttons", id));
                let was = ui.ctx().data(|d| d.get_temp::<f32>(row_w));
                let lead = if mac { ((full - was.unwrap_or(260.0)) / 2.0).max(0.0) } else { 0.0 };
                ui.add_space(lead);
                let width = if beside { full - tools_w - 16.0 } else { full - lead };
                let buttons = ui.allocate_ui_with_layout(vec2(width, 38.0), egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true), |ui| {
                    ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                    let target = if is_album { Target::Album(id.to_owned()) } else { Target::Playlist(id.to_owned()) };
                    play_pill(ui, acts, &target, tracks, find, page);
                    if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() && !tracks.is_empty() {
                        acts.push(Action::Shuffle(tracks.clone()));
                    }
                    // In the Mac layout these live in the ⋮ menu; Done stays out while picking.
                    if !mac
                        && let Some(first) = tracks.first()
                        && pill(ui, crate::tr!("ui-radio"), Some(icon::RADIO), false).clicked() {
                            acts.push(Action::Radio(first.clone()));
                        }
                    if !tracks.is_empty() && (!mac || selection.on(page)) {
                        select_pill(ui, selection, page);
                    }
                    // Liked Music and Episodes for later are the account's own lists: they can't be
                    // saved, removed, edited or deleted.
                    let auto = matches!(id, "LM" | "SE");
                    // Saving only applies to someone else's playlist or an album.
                    let save = (app.logged_in && !auto)
                        .then(|| if is_album { c.save_id.clone() } else { (!c.owned).then(|| id.to_owned()) })
                        .flatten()
                        .map(|save_id| {
                            let saved = app.library.as_ref().is_some_and(|l| {
                                let cards = if is_album { &l.albums } else { &l.playlists };
                                cards.iter().any(|card| card.target == target)
                            });
                            (save_id, saved)
                        });
                    if !mac
                        && let Some((save_id, saved)) = &save
                        && pill(ui, if *saved { crate::tr!("ui-remove-library") } else { crate::tr!("ui-save-library") }, None, false).clicked() {
                            acts.push(Action::SaveCollection(save_id.clone(), !saved));
                        }
                    if let Some((.., true)) = run {
                        // Cancelled: the songs on their way finish first.
                        pill(ui, crate::tr!("ui-stopping"), None, false);
                    } else if let Some((done, total, _)) = run {
                        if pill(ui, &tr!("ui-download-progress", done = done, total = total), Some(icon::X), false).on_hover_text(crate::tr!("ui-cancel-download")).clicked() {
                            acts.push(Action::CancelDownload(id.to_owned()));
                        }
                    } else if downloaded {
                        let tip = if c.is_show() { tr!("ui-all-episodes-downloaded") } else { tr!("ui-all-downloaded") };
                        if mac {
                            widgets::round_pill(ui, icon::CHECK, tip);
                        } else {
                            pill(ui, crate::tr!("ui-downloaded"), Some(icon::CHECK), false).on_hover_text(tip);
                        }
                    } else if !tracks.is_empty()
                        && if mac { widgets::round_pill(ui, icon::DOWNLOAD, crate::tr!("settings-download")) } else { pill(ui, crate::tr!("settings-download"), Some(icon::DOWNLOAD), false) }.clicked() {
                        // A whole list goes as it is; a partial one is fetched in full by the backend.
                        acts.push(Action::DownloadMany(Some(target.clone()), c.title.clone(), o.complete.then(|| tracks.clone())));
                    }
                    // Only your own playlists can be edited or deleted (mixes and others' playlists can't).
                    let own = app.logged_in && !auto && !is_album && c.owned;
                    let more = widgets::more_pill(ui, crate::tr!("ui-more-options"));
                    widgets::menu_popup(&more).show(|ui| {
                        widgets::menu_body(ui, 190.0);
                        if mac {
                            if let Some(first) = tracks.first()
                                && widgets::menu_action(ui, Some(icon::RADIO), crate::tr!("ui-radio")) {
                                    acts.push(Action::Radio(first.clone()));
                                }
                            if !tracks.is_empty() && !selection.on(page) && widgets::menu_action(ui, Some(icon::LIST_CHECKS), crate::tr!("ui-select")) {
                                selection.start(page);
                            }
                            if let Some((save_id, saved)) = &save
                                && widgets::menu_action(ui, Some(icon::LIBRARY), if *saved { crate::tr!("ui-remove-library") } else { crate::tr!("ui-save-library") }) {
                                    acts.push(Action::SaveCollection(save_id.clone(), !saved));
                                }
                        }
                        if super::actions::shareable(&target) && widgets::menu_action(ui, Some(icon::LINK), crate::tr!("ui-share")) {
                            acts.push(Action::Share(target.clone()));
                        }
                        if (crate::downloads::has_list_folder(id) || crate::downloads::any_listed(tracks))
                            && widgets::menu_action(ui, Some(icon::FOLDER_OPEN), tr!("widget-show-in-folder"))
                        {
                            crate::downloads::show_list(id, tracks);
                        }
                        if own {
                            if widgets::menu_action(ui, Some(icon::SETTINGS), crate::tr!("ui-edit")) { acts.push(Action::EditPlaylist); }
                            if widgets::menu_action(ui, Some(icon::USERS), crate::tr!("ui-collaborate")) { acts.push(Action::Collaborate); }
                            if widgets::menu_action(ui, Some(icon::TRASH_2), crate::tr!("ui-delete")) { acts.push(Action::DeletePlaylist); }
                        }
                    });
                });
                let took = buttons.response.rect.width();
                if mac && was != Some(took) {
                    ui.ctx().data_mut(|d| d.insert_temp(row_w, took));
                    ui.ctx().request_repaint();
                }
                if beside {
                    find_tools(ui, find, selection, page, tracks, &c.sorts, busy, sorting, acts, true);
                }
            });
            if !beside && !mac {
                ui.add_space(10.0);
                find_tools(ui, find, selection, page, tracks, &c.sorts, busy, sorting, acts, false);
            }
        });
    });
    let reach = header.response.rect.bottom() - header_top;
    if ui.ctx().data(|d| d.get_temp::<f32>(reach_id)) != Some(reach) {
        ui.ctx().data_mut(|d| d.insert_temp(reach_id, reach));
        ui.ctx().request_repaint();
    }
    ui.add_space(if mac { 18.0 } else { 26.0 });
    // Once the name has gone under the top of the page, the toolbar shows it.
    let top_edge = ui.ctx().content_rect().top() + 60.0;
    if mac && title_foot < top_edge {
        let pass = ui.ctx().cumulative_pass_nr();
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("page-title"), (c.title.clone(), pass)));
    }
    // The Mac layout's Sort and Find have a line over the songs, and stay on the page's
    // top edge once that line has scrolled past it.
    let tools_line = mac.then(|| ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover()).0);
    if mac && !tracks.is_empty() {
        column_names(ui, is_album, tracks.iter().any(|t| t.plays.is_some()));
    }
    let number = |i: usize, t: &Track| is_album.then(|| t.track_nr.map_or(i + 1, |n| n as usize));
    let own = app.logged_in && c.owned && !is_album;
    // Only with all of it here and no load that would bring the old order back.
    // And in the custom order, not one of YouTube Music's sorts.
    let movable = own && o.complete && !app.lists.loading(id) && !matches!(id, "LM" | "SE") && c.sorts.iter().all(|s| !s.on || s.manual);
    list(ui, &rows, &app.liked, tracks, !is_album, number, ListCtx { sel: &mut app.selection, find: &app.find, drag: &mut app.row_drag, movable, page: &app.page, own }, acts);
    if more {
        widgets::skeleton_rows(ui, now, 3);
    }
    // After the songs, so it lies over them.
    if let Some(line) = tools_line {
        let y = line.top().max(top_edge);
        let at = Rect::from_min_size(pos2(line.left(), y), line.size());
        if y > line.top() {
            let shade = Rect::from_min_max(pos2(line.left() - 28.0, top_edge - 60.0), pos2(line.right() + 28.0, at.bottom() + 12.0));
            super::shell::vgradient(ui.painter(), shade, theme::shade(0.85), Color32::TRANSPARENT);
            ui.interact(at, ui.scope_id().with("list-tools-back"), Sense::click());
        }
        let mut bar = ui.new_child(egui::UiBuilder::new().id_salt("list-tools").max_rect(at));
        find_tools(&mut bar, &mut app.find, &mut app.selection, &app.page, tracks, &c.sorts, busy, sorting, acts, true);
    }
}

/// The cover shown at the head of a list. A listener's own playlist has YouTube's collage
/// of four: its first song's cover stands for it instead. YouTube Music's own playlists,
/// albums, shows and the account's lists keep theirs.
fn header_art(c: &crate::backend::Collection) -> &[crate::model::Thumb] {
    let own_cover = c.is_album || c.is_show() || matches!(c.id.as_str(), "LM" | "SE") || c.subtitle.contains("YouTube Music");
    match c.tracks.first() {
        Some(first) if !own_cover && !first.thumbs.is_empty() => &first.thumbs,
        _ => &c.thumbs,
    }
}

/// The names over a song list's columns, placed as [`widgets::track_row`] places them.
fn column_names(ui: &mut Ui, is_album: bool, plays_col: bool) {
    let rl = &crate::preset::active().app.row_look;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    let (font, ink) = (theme::regular(12.0), theme::text_faint());
    let at = |x: f32, text: &str| {
        ui.painter().text(pos2(x, rect.center().y), Align2::LEFT_CENTER, text, font.clone(), ink);
    };
    let number = rect.left() + rl.pad + 12.0;
    ui.painter().text(pos2(number, rect.center().y), Align2::CENTER_CENTER, "#", font.clone(), ink);
    // Past the number, and the cover where there is one.
    let x = rect.left() + rl.pad + 36.0 + if is_album { 0.0 } else { rl.thumb_px + 14.0 };
    at(x, tr!("ui-title"));
    let right = rect.right() - 41.0 - rl.pad;
    let avail = right - 52.0 - 28.0 - x;
    if !is_album && avail > 520.0 {
        at(x + avail * if plays_col { 0.5 } else { 0.6 }, tr!("ui-album"));
    }
    ui.painter().text(pos2(right, rect.center().y), Align2::RIGHT_CENTER, tr!("ui-duration"), font.clone(), ink);
    ui.painter().hline(rect.x_range(), rect.bottom(), egui::Stroke::new(1.0, theme::glass(0.09)));
}

/// Whether every song of a fully loaded album or playlist is downloaded; worked out once
/// per list (its songs and the downloads folder) and kept until a download changes it.
fn all_downloaded(app: &mut App, id: &str) -> bool {
    use std::hash::{Hash, Hasher};
    let Some(o) = app.lists.get(id).filter(|o| o.complete) else { return false };
    // Not while it downloads: its files land one by one, and the run says how far it is.
    if app.download_runs.iter().any(|r| r.key == id) {
        return false;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    crate::downloads::folder().hash(&mut h);
    crate::downloads::looks().hash(&mut h);
    o.c.tracks.iter().for_each(|t| t.id.hash(&mut h));
    let seen = h.finish();
    if let Some(&(s, all)) = app.all_downloaded.get(id)
        && s == seen
    {
        return all;
    }
    let all = !o.c.tracks.is_empty() && crate::downloads::all_listed(&o.c.tracks);
    app.all_downloaded.insert(id.to_owned(), (seen, all));
    all
}

/// The cover of an album or playlist being downloaded, from its kept copy or its card.
fn run_thumbs<'a>(app: &'a App, key: &str) -> &'a [crate::model::Thumb] {
    if let Some(o) = app.opened(key) {
        return &o.c.thumbs;
    }
    let lib = app.library.iter().flat_map(|l| l.playlists.iter().chain(&l.albums));
    lib.chain(app.sidebar_cache.iter().flatten())
        .find(|c| matches!(&c.target, Target::Album(id) | Target::Playlist(id) if id == key))
        .map_or(&[], |c| &c.thumbs)
}

/// A download of many songs in Library › Downloads: its cover (veiled as it goes), its
/// name, how far it's got, and a button to cancel it. True when cancelled.
fn download_run(ui: &mut Ui, r: &crate::backend::DownloadRun, thumbs: &[crate::model::Thumb], width: f32) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 64.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 10.0, theme::glass(0.04));
    let img = Rect::from_min_size(rect.min + vec2(10.0, 10.0), Vec2::splat(44.0));
    if r.title.is_empty() {
        p.rect_filled(img, theme::thumb_radius(), theme::glass_panel(0.07));
        widgets::icon_at(ui, img.center(), icon::DOWNLOAD, 20.0, theme::text_dim());
    } else {
        paint_cover(ui, img, thumbs, theme::thumb_radius(), 1.0);
        widgets::download_veil(ui, img, theme::thumb_radius(), &r.key);
    }
    let close = Rect::from_center_size(pos2(rect.right() - 26.0, rect.center().y), Vec2::splat(32.0));
    let x = img.right() + 14.0;
    let w = close.left() - 14.0 - x;
    let title = if r.title.is_empty() { crate::tr!("ui-selected-songs") } else { &r.title };
    widgets::text_at(ui, pos2(x, rect.top() + 11.0), title, theme::semibold(14.0), theme::text(), w);
    widgets::text_at(ui, pos2(x, rect.top() + 30.0), &if r.cancelled { crate::tr!("ui-stopping").to_owned() } else { tr!("ui-download-count-progress", done = r.done, total = r.total) }, theme::regular(12.5), theme::text_dim(), w);
    let bar = Rect::from_min_size(pos2(x, rect.bottom() - 12.0), vec2(w, 3.0));
    let f = theme::anim(ui.ctx(), ("download-run-bar", &r.key), r.done as f32 / r.total.max(1) as f32, 0.4);
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    p.rect_filled(bar, 1.5, theme::glass(0.1));
    p.rect_filled(Rect::from_min_size(bar.min, vec2(w * f, bar.height())), 1.5, accent);
    if r.cancelled {
        return false;
    }
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(close));
    widgets::icon_button(&mut child, icon::X, 16.0, crate::tr!("ui-cancel-download"), false).clicked()
}

// ------------------------------------------------------------------ artist

fn artist(app: &mut App, ui: &mut Ui, id: &str, now: f64) {
    if app.artist.as_ref().is_none_or(|a| a.id != id) {
        placeholder(app, ui, now, 2, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    let accent = app.accent_color();
    let Some(a) = &app.artist else { return };
    let subscribing = app.subscriptions.busy();
    let acts = &mut app.actions;
    let drag = &mut app.row_drag;
    let top: Vec<Track> = a.top.iter().filter(|t| rows.shows(t)).cloned().collect();
    let top = &top;
    // An artist of your uploads: all your songs by them, as on the website.
    let uploaded = crate::ytm::uploaded(id);
    // Hero banner fading into the page.
    let w = ui.available_width();
    let hero_h = (w * 0.34).clamp(240.0, 380.0);
    let (hero, _) = ui.allocate_exact_size(vec2(w, hero_h), Sense::hover());
    if let Some(t) = a.banner.iter().max_by_key(|t| t.width) {
        let img_ratio = if t.height > 0 { t.width as f32 / t.height as f32 } else { 16.0 / 9.0 };
        // Cover-fit: crop the image's top band to the hero's aspect.
        let vis_h = (img_ratio / (w / hero_h)).min(1.0);
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, vis_h));
        ui.painter().rect_filled(hero, 14.0, theme::glass_panel(0.07));
        widgets::paint_remote(ui, &t.url, hero, 14.0, uv, Color32::WHITE);
    } else {
        ui.painter().rect_filled(hero, 14.0, theme::with_alpha(accent, 0.25));
    }
    let [from, to] = crate::preset::active().app.header_gradient.unwrap_or([0.0, 0.85]);
    super::shell::vgradient(ui.painter(), Rect::from_min_max(pos2(hero.left(), hero.center().y - 40.0), hero.max), theme::shade(from), theme::shade(to));
    let base = hero.left_bottom() + vec2(28.0, -30.0);
    ui.painter().text(base - vec2(0.0, 44.0), Align2::LEFT_BOTTOM, &a.name, theme::bold(58.0), Color32::WHITE);
    if let Some(s) = a.subscribers {
        ui.painter().text(base - vec2(0.0, 18.0), Align2::LEFT_BOTTOM, format!("{} subscribers", compact(s)), theme::regular(14.0), theme::text_dim());
    }
    ui.add_space(18.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        play_pill(ui, acts, &Target::Artist(id.to_owned()), top, &app.find, &app.page);
        if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() && !top.is_empty() {
            acts.push(Action::Shuffle(top.clone()));
        }
        if let Some(first) = top.first()
            && pill(ui, crate::tr!("ui-radio"), Some(icon::RADIO), false).clicked() {
                acts.push(Action::Radio(first.clone()));
            }
        // Greyed out while a subscribe or unsubscribe runs: a click then wouldn't count.
        if a.channel_id.is_some()
            && ui.add_enabled_ui(!subscribing, |ui| pill(ui, if a.subscribed { crate::tr!("ui-subscribed") } else { crate::tr!("ui-subscribe") }, None, false)).inner.clicked()
        {
            acts.push(Action::Subscribe(!a.subscribed));
        }
    });
    if !top.is_empty() {
        ui.add_space(26.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(if uploaded { crate::tr!("nav-songs") } else { crate::tr!("nav-top-songs") }).font(theme::bold(24.0)).color(theme::text()));
            if let Some(pl) = &a.top_playlist {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill(ui, crate::tr!("nav-show-all"), None, false).clicked() {
                        acts.push(Action::Open(Target::Playlist(pl.clone())));
                    }
                });
            }
        });
        ui.add_space(12.0);
        let plays_col = top.iter().take(5).any(|t| t.plays.is_some());
        // They can be dragged onto a playlist in the sidebar.
        let list = egui::Id::unique(("artist-top", id));
        // Two columns on a wide page, in the themes that have them.
        let cols = crate::preset::active().app.top_songs_cols.clamp(1, 2) as usize;
        if cols == 2 && !uploaded && ui.available_width() >= 900.0 {
            let shown = top.len().min(8);
            ui.columns(2, |c| {
                for (i, t) in top.iter().enumerate().take(shown) {
                    c[i % 2].push_id(i, |ui| {
                        row_drag::grip(ui, drag, list, i, t);
                        let o = RowOpts { plays_col: false, ..rows.opts(&app.liked, t, None, true) };
                        if track_row(ui, t, &o, acts).clicked() {
                            acts.push(Action::Play(top.clone(), i));
                        }
                    });
                }
            });
        } else {
        for (i, t) in top.iter().enumerate().take(if uploaded { top.len() } else { 5 }) {
            // Its own scope, so a picked-up row dims alone.
            ui.push_id(i, |ui| {
                row_drag::grip(ui, drag, list, i, t);
                let o = RowOpts { plays_col, ..rows.opts(&app.liked, t, None, true) };
                if track_row(ui, t, &o, acts).clicked() {
                    acts.push(Action::Play(top.clone(), i));
                }
            });
        }
        }
        row_drag::carry(ui, drag, list);
    }
    card_row(ui, "a-albums", crate::tr!("nav-albums-singles"), &a.albums, acts);
    // Their songs you've saved, less those hidden as explicit.
    let library: Vec<&Card> = a.library.iter().filter(|c| !matches!(&c.target, Target::Song(t) if !rows.shows(t))).collect();
    if !library.is_empty() {
        cards_shelf(ui, &app.liked, acts, "a-lib", crate::tr!("nav-from-library"), None, None, &library);
    }
    card_row(ui, "a-pl", crate::tr!("nav-featured-on"), &a.playlists, acts);
    card_row(ui, "a-sim", crate::tr!("nav-similar-artists"), &a.similar, acts);
    if let Some(d) = a.description.as_deref().filter(|d| !d.trim().is_empty()) {
        shelf_header(ui, crate::tr!("settings-about"), None, None, false);
        let trimmed = d.trim();
        let g = widgets::galley_wrapped(ui, trimmed, theme::regular(14.5), theme::text_dim(), ui.available_width().min(820.0), 8);
        let resp = ui.label(g.clone());
        if widgets::is_elided(&g, trimmed) {
            resp.on_hover_text(trimmed);
        }
    }
}

// ------------------------------------------------------------------ library

fn library(app: &mut App, ui: &mut Ui, tab: LibTab, now: f64) {
    page_title(ui, if crate::preset::active().app.nav_item.sections { tab.label() } else { tr!("nav-library") });
    ui.add_space(12.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let podcasts = app.show_podcasts;
        for t in LibTab::ALL.into_iter().filter(|t| podcasts || *t != LibTab::Podcasts) {
            if chip(ui, t.label(), tab == t).clicked() {
                // Tabs swap in place (no history entry); the current one refreshes.
                if tab == t {
                    app.refresh();
                } else {
                    app.page = Page::Library(t);
                    app.page_loaded();
                }
            }
        }
    });
    ui.add_space(12.0);
    // Downloads are on this computer; the rest is the account's.
    if !app.logged_in && tab != LibTab::Downloads {
        ui.add_space(10.0);
        widgets::note(ui, crate::tr!("nav-library-sign-in"), egui::TextStyle::Body.resolve(ui.style()), theme::text_dim());
        ui.add_space(12.0);
        if pill(ui, crate::tr!("settings-sign-in-with-google"), Some(icon::CIRCLE_USER), true).clicked() {
            app.start_sign_in(ui.ctx());
        }
        return;
    }
    // `pinned`: on Library › Playlists, where playlists are pinned.
    let grid = |ui: &mut Ui, cards: &[Card], order: &[usize], pinned: Option<&[String]>, acts: &mut Vec<Action>| {
        let g = arrive::group(ui, "library-grid");
        let mac = crate::preset::active().app.nav_item.sections;
        let (gap, full) = (if mac { 18.0 } else { 20.0 }, ui.available_width());
        // As many tiles as fit at the narrowest, stretched to fill the line.
        let width = if mac {
            let cols = ((full + gap) / (200.0 + gap)).floor().max(1.0);
            ((full - gap * (cols - 1.0)) / cols - 0.5).floor().clamp(120.0, 256.0)
        } else {
            CARD
        };
        let none = HashSet::new();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(gap, if mac { 14.0 } else { 22.0 });
            for (k, &i) in order.iter().enumerate() {
                let pin = pinned.map(|p| matches!(&cards[i].target, Target::Playlist(id) if p.contains(id)));
                arrive::item(ui, g, k, 16.0, |ui| {
                    if mac {
                        let size = vec2(width, (width * 1.34).round());
                        tall_card(ui, TallCard { c: &cards[i], from: None, lead: false, size, badge: None, pin }, &none, acts);
                    } else {
                        card(ui, &cards[i], width, false, pin, acts);
                    }
                });
            }
        });
    };
    let rows = Rows::new(app, now);
    let plain = |_: usize, _: &Track| None;
    match tab {
        LibTab::History => {
            if app.history.is_none() {
                placeholder(app, ui, now, 1, 48.0);
                return;
            }
            let Some(h) = &app.history else { return };
            ui.horizontal(|ui| find_box_right(ui, &mut app.find, &mut app.selection, &app.page, h));
            ui.add_space(8.0);
            list(ui, &rows, &app.liked, h, true, plain, ListCtx { sel: &mut app.selection, find: &app.find, drag: &mut app.row_drag, movable: false, page: &app.page, own: false }, &mut app.actions);
        }
        LibTab::Uploads => {
            ui.horizontal(|ui| {
                if pill(ui, crate::tr!("nav-upload-music"), Some(icon::UPLOAD), true).clicked() {
                    app.pick_uploads(ui.ctx());
                }
                if app.uploads.as_ref().is_some_and(|u| !u.is_empty()) && pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() {
                    app.actions.push(Action::Shuffle(app.uploads.clone().unwrap_or_default()));
                }
                if let Some(up) = &app.uploads {
                    find_box_right(ui, &mut app.find, &mut app.selection, &app.page, up);
                }
            });
            ui.add_space(6.0);
            ui.label(RichText::new(crate::tr!("nav-upload-drop")).font(theme::regular(13.0)).color(theme::text_dim()));
            ui.add_space(12.0);
            if app.uploads.is_none() {
                placeholder(app, ui, now, 1, 48.0);
                return;
            }
            let Some(up) = &app.uploads else { return };
            if up.is_empty() {
                ui.add_space(20.0);
                ui.label(RichText::new(crate::tr!("nav-no-uploads")).color(theme::text_dim()));
            }
            list(ui, &rows, &app.liked, up, true, plain, ListCtx { sel: &mut app.selection, find: &app.find, drag: &mut app.row_drag, movable: false, page: &app.page, own: false }, &mut app.actions);
        }
        LibTab::Downloads => {
            let Some(songs) = &app.downloads else { return };
            ui.horizontal(|ui| {
                if !songs.is_empty() {
                    if pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
                        app.actions.push(play_all(&app.find, &app.page, songs));
                    }
                    if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() {
                        app.actions.push(Action::Shuffle(songs.clone()));
                    }
                }
                if pill(ui, crate::tr!("nav-open-folder"), Some(icon::FOLDER_OPEN), false).clicked() {
                    crate::downloads::open_folder();
                }
                if !songs.is_empty() {
                    select_pill(ui, &mut app.selection, &app.page);
                    find_box_right(ui, &mut app.find, &mut app.selection, &app.page, songs);
                }
            });
            // Side by side, as many to a line as fit at 280 wide or more.
            let mut cancel = None;
            let (gap, full) = (8.0, ui.available_width());
            let cols = (((full + gap) / (280.0 + gap)).floor() as usize).max(1);
            let w = (full - gap * (cols - 1) as f32) / cols as f32;
            for line in app.download_runs.chunks(cols) {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for r in line {
                        if download_run(ui, r, run_thumbs(app, &r.key), w) {
                            cancel = Some(r.key.clone());
                        }
                    }
                });
            }
            if let Some(key) = cancel {
                app.actions.push(Action::CancelDownload(key));
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(crate::tr!("nav-offline-downloads"))
                    .font(theme::regular(13.0))
                    .color(theme::text_dim()),
            );
            ui.add_space(12.0);
            if songs.is_empty() {
                ui.add_space(20.0);
                ui.label(RichText::new(crate::tr!("nav-no-downloads")).color(theme::text_dim()));
                return;
            }
            list(ui, &rows, &app.liked, songs, true, plain, ListCtx { sel: &mut app.selection, find: &app.find, drag: &mut app.row_drag, movable: false, page: &app.page, own: false }, &mut app.actions);
        }
        // Liked Music, and the songs saved to the library: kept like any playlist.
        LibTab::Songs | LibTab::Saved => {
            let id = if tab == LibTab::Songs { super::LIKED_MUSIC } else { super::LIBRARY_SONGS };
            if app.opened(id).is_none() {
                placeholder(app, ui, now, 1, 48.0);
                return;
            }
            let more = app.receiving(id);
            let Some(o) = app.lists.get(id) else { return };
            app.find.hold(&app.page, !o.complete);
            let liked = &o.c.tracks;
            if liked.is_empty() && o.complete {
                ui.add_space(20.0);
                ui.label(RichText::new(crate::tr!("nav-empty")).color(theme::text_dim()));
            }
            if !liked.is_empty() {
                ui.horizontal(|ui| {
                    if pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
                        app.actions.push(play_all(&app.find, &app.page, liked));
                    }
                    if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() {
                        app.actions.push(Action::Shuffle(liked.clone()));
                    }
                    select_pill(ui, &mut app.selection, &app.page);
                    find_box_right(ui, &mut app.find, &mut app.selection, &app.page, liked);
                });
                ui.add_space(10.0);
            }
            list(ui, &rows, &app.liked, liked, true, plain, ListCtx { sel: &mut app.selection, find: &app.find, drag: &mut app.row_drag, movable: false, page: &app.page, own: false }, &mut app.actions);
            if more {
                widgets::skeleton_rows(ui, now, 3);
            }
        }
        _ => {
            if app.library.is_none() {
                placeholder(app, ui, now, 2, CARD);
                return;
            }
            let Some(lib) = &app.library else { return };
            let cards = match tab {
                LibTab::Playlists => &lib.playlists,
                LibTab::Albums => &lib.albums,
                LibTab::Artists => &lib.artists,
                LibTab::Podcasts => &lib.podcasts,
                LibTab::Songs | LibTab::Saved | LibTab::History | LibTab::Uploads | LibTab::Downloads => unreachable!(),
            };
            let page = &app.page;
            ui.horizontal(|ui| {
                if tab == LibTab::Playlists && pill(ui, crate::tr!("ui-new-playlist"), None, false).clicked() {
                    app.actions.push(Action::NewPlaylist(Vec::new()));
                }
                if !cards.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| sort_pill(ui, &mut app.find, page));
                }
            });
            ui.add_space(14.0);
            let pinned = (tab == LibTab::Playlists).then_some(app.pinned.as_slice());
            let order = super::collections::pinned_first(pinned.unwrap_or_default(), cards, app.find.cards(page, cards));
            grid(ui, cards, &order, pinned, &mut app.actions);
        }
    }
}

// ------------------------------------------------------------------ settings

/// Settings' categories, listed beside the one on show.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SettingsTab {
    #[default]
    General,
    Account,
    Playback,
    Audio,
    Content,
    Lyrics,
    Appearance,
    Effects,
    Window,
    Downloads,
    Connections,
    Shortcuts,
    About,
}

impl SettingsTab {
    /// In the order they're listed.
    pub(super) const ALL: [Self; 13] = [
        Self::General, Self::Account,
        Self::Playback, Self::Audio, Self::Content, Self::Lyrics,
        Self::Appearance, Self::Effects, Self::Window,
        Self::Downloads, Self::Connections,
        Self::Shortcuts, Self::About,
    ];

    /// Whether a gap follows it in the list, as between the groups of a Mac's settings.
    fn ends_group(self) -> bool {
        matches!(self, Self::Account | Self::Lyrics | Self::Window | Self::Connections)
    }

    /// Its name in the sheet's toolbar, where there's little room.
    fn short(self) -> &'static str {
        match self {
            Self::Shortcuts => tr!("settings-shortcuts-short"),
            _ => self.label(),
        }
    }

    /// The glyph over its name in the sheet's toolbar.
    fn icon(self) -> char {
        match self {
            Self::General => icon::SETTINGS,
            Self::Account => icon::CIRCLE_USER,
            Self::Playback => icon::PLAY,
            Self::Audio => icon::HEADPHONES,
            Self::Content => icon::LIST_MUSIC,
            Self::Effects => icon::DISC_3,
            Self::Window => icon::PICTURE_IN_PICTURE,
            Self::Downloads => icon::DOWNLOAD,
            Self::Lyrics => icon::QUOTE_BUBBLE,
            Self::Appearance => icon::SPARKLES,
            Self::Connections => icon::LINK,
            Self::Shortcuts => icon::LIST_CHECKS,
            Self::About => icon::MUSIC,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Playback => tr!("settings-playback"),
            Self::Audio => tr!("settings-sound"),
            Self::Content => tr!("settings-content"),
            Self::Effects => tr!("settings-effects"),
            Self::Window => tr!("settings-window"),
            Self::Downloads => tr!("settings-downloads"),
            Self::Lyrics => tr!("settings-lyrics"),
            Self::Appearance => tr!("settings-appearance"),
            Self::Connections => tr!("settings-connections"),
            Self::Account => tr!("settings-account"),
            Self::General => tr!("settings-general"),
            Self::Shortcuts => tr!("settings-keyboard-shortcuts"),
            Self::About => tr!("settings-about"),
        }
    }
}

/// What Settings' search box is looking for, for the frame being drawn. Only Settings
/// sets it, so the rows and cards other pages borrow stay as they are.
#[derive(Default)]
struct SettingsFilter {
    words: Vec<String>,
    /// The section and category being drawn, which count as part of each row's text.
    section: String,
    tab: &'static str,
    /// What's shown so far, in this section and on the whole page.
    in_section: usize,
    total: usize,
}

thread_local! {
    static FILTER: RefCell<SettingsFilter> = RefCell::default();
}

/// Every word is in `text` or the name of its section. `words` are lowercase.
fn words_match(words: &[String], section: &str, text: &str) -> bool {
    let (section, text) = (section.to_lowercase(), text.to_lowercase());
    words.iter().all(|w| section.contains(w.as_str()) || text.contains(w.as_str()))
}

pub(super) fn filtering() -> bool {
    FILTER.with_borrow(|f| !f.words.is_empty())
}

/// Whether what's looked for is in `text`, and it isn't counted as shown.
fn filter_hit(text: &str) -> bool {
    FILTER.with_borrow(|f| f.words.is_empty() || words_match(&f.words, &f.section, text))
}

/// Whether something described by `text` is shown. In a search it's counted, and set off
/// from what's above it, as the rows that would have gone between aren't there.
pub(super) fn filter_show(ui: &mut Ui, text: &str) -> bool {
    if !filtering() {
        return true;
    }
    if !filter_hit(text) {
        return false;
    }
    let first = FILTER.with_borrow_mut(|f| {
        f.in_section += 1;
        f.total += 1;
        f.in_section == 1
    });
    if !first {
        divider_line(ui);
    }
    true
}

/// A wide window has room for the categories beside what's in them; this is the page's
/// width below which they go above it.
const SETTINGS_SIDE_BY_SIDE: f32 = 680.0;
const SETTINGS_RAIL: f32 = 200.0;
const SETTINGS_GAP: f32 = 32.0;
const SETTINGS_COLUMN: f32 = 800.0;
const SETTINGS_SEARCH_H: f32 = 38.0;

fn settings(app: &mut App, ui: &mut Ui) {
    let words: Vec<String> = app.settings_query.to_lowercase().split_whitespace().map(str::to_owned).collect();
    FILTER.set(SettingsFilter { words, ..Default::default() });
    if app.look().app.nav_item.sections {
        settings_sheet(app, ui);
        return;
    }
    let full = ui.available_rect_before_wrap();
    // Its rail and heading don't scroll: clear of a frosted top bar and floating player
    // bar, which pages otherwise run under.
    let full = full.with_min_y(full.top() + app.page_insets[0]).with_max_y(full.bottom() - app.page_insets[1]);
    let side_by_side = full.width() >= SETTINGS_SIDE_BY_SIDE;
    let used = SETTINGS_RAIL + SETTINGS_GAP + SETTINGS_COLUMN;
    let left = full.left() + ((full.width() - used) / 2.0).max(0.0);
    let top_down = egui::Layout::top_down(egui::Align::Min);
    let body = if side_by_side {
        let rail = Rect::from_min_max(pos2(left, full.top()), pos2(left + SETTINGS_RAIL, full.bottom()));
        settings_rail(app, &mut ui.new_child(egui::UiBuilder::new().max_rect(rail).layout(top_down)));
        Rect::from_min_max(pos2(rail.right() + SETTINGS_GAP, full.top()), full.max)
    } else {
        let mut head = ui.new_child(egui::UiBuilder::new().max_rect(full.shrink2(vec2(16.0, 0.0))).layout(top_down));
        settings_head(app, &mut head);
        head.horizontal_wrapped(|ui| {
            let mut pick = None;
            for t in SettingsTab::ALL {
                if chip(ui, t.label(), !filtering() && t == app.settings_tab).clicked() {
                    pick = Some(t);
                }
            }
            if let Some(t) = pick {
                settings_open(app, t);
            }
        });
        Rect::from_min_max(pos2(full.left() + 16.0, head.min_rect().bottom()), full.max)
    };
    let mut area = egui::ScrollArea::vertical().id_salt(("settings", if filtering() { None } else { Some(app.settings_tab.label()) })).auto_shrink(false);
    // Dev hook: YTM_SCROLL=<px> pins the page scroll, for screenshots of lower sections.
    if let Some(y) = super::dev_var("YTM_SCROLL").and_then(|v| v.parse::<f32>().ok()) {
        area = area.vertical_scroll_offset(y);
    }
    let mut column = ui.new_child(egui::UiBuilder::new().max_rect(body).layout(top_down));
    area.show_viewport(&mut column, |ui, viewport| {
        ui.set_max_width((ui.available_width() - 20.0).clamp(0.0, SETTINGS_COLUMN));
        if filtering() {
            for tab in SettingsTab::ALL {
                FILTER.with_borrow_mut(|f| f.tab = tab.label());
                settings_tab(app, ui, tab);
            }
            if FILTER.with_borrow(|f| f.total == 0) {
                ui.add_space(40.0);
                ui.label(RichText::new(tr!("settings-no-match", query = app.settings_query.trim())).font(theme::regular(14.0)).color(theme::text_dim()));
            }
        } else {
            settings_tab(app, ui, app.settings_tab);
        }
        ui.add_space(40.0);
        // A search's results follow what's typed.
        if !filtering() {
            let h = ui.min_rect().height();
            let room = settle_room(ui.ctx(), viewport.bottom() - h, (viewport.height() - h).max(0.0), h);
            if room > 0.0 {
                ui.add_space(room);
            }
        }
    });
    ui.advance_cursor_after_rect(full);
    FILTER.take();
}

/// The tablet style Settings: one sheet in the middle with every category in turn, its
/// large title giving way to a small one with Done as it scrolls.
fn settings_sheet(app: &mut App, ui: &mut Ui) {
    const TITLE: f32 = 64.0;
    let full = ui.available_rect_before_wrap();
    let full = full.with_min_y(full.top() + app.page_insets[0]).with_max_y(full.bottom() - app.page_insets[1]);
    // Wide windows get Settings as a page of its own, as the web players have it: the
    // categories down the left, the settings beside them, filling the window.
    let wide = full.width() >= 1000.0;
    let width = if wide { full.width() } else { (full.width() - 24.0).min(760.0) };
    // It rises into place each time it's opened.
    let seen_id = egui::Id::unique("settings-seen");
    let now = ui.input(|i| i.time);
    // By passes, not time: an idle window goes long between frames.
    let pass = ui.ctx().cumulative_pass_nr();
    let (mut since, last) = ui.ctx().data(|d| d.get_temp::<(f64, u64)>(seen_id)).unwrap_or((now, 0));
    let opening = last == 0 || pass > last + 2;
    if opening {
        since = now;
    }
    ui.ctx().data_mut(|d| d.insert_temp(seen_id, (since, pass.max(1))));
    let secs = f64::from(0.45 * theme::speed());
    let t = if secs > 0.0 { theme::ease_out(((now - since) / secs) as f32) } else { 1.0 };
    if t < 1.0 {
        ui.ctx().request_repaint();
    }
    let sheet = Rect::from_center_size(full.center(), vec2(width, full.height() - 8.0)).translate(vec2(0.0, 60.0 * (1.0 - t)));
    let fill = if theme::light() { Color32::from_rgb(0xf2, 0xf2, 0xf7) } else { Color32::from_rgb(0x0b, 0x0b, 0x0d) };
    if !wide {
        widgets::soft_shadow(ui, sheet, 26.0, 40.0, 0.45 * t);
        ui.painter().rect_filled(sheet, 26.0, fill.gamma_multiply(t));
        ui.painter().rect_stroke(sheet, 26.0, egui::Stroke::new(1.0, theme::glass(0.1 * t)), egui::StrokeKind::Inside);
    }

    // Narrow: as the Mac's Settings window, its title the category on show and a toolbar of
    // categories under it (the glyph over the name). Both: the search box, then only that
    // category's settings; a search looks through all of them.
    let body = sheet.shrink2(vec2(24.0, 1.0));
    let head = Rect::from_min_size(sheet.min, vec2(sheet.width(), TITLE));
    let mut pick = None;
    let (left, right, top) = if wide {
        ui.painter().text(pos2(body.left() + 8.0, head.center().y), Align2::LEFT_CENTER, tr!("settings-title"), theme::bold(26.0), theme::with_alpha(theme::text(), t));
        let list_w = 230.0;
        let rail = Rect::from_min_max(pos2(body.left(), head.bottom() + 6.0), pos2(body.left() + list_w, sheet.bottom() - 1.0));
        let mut list = ui.new_child(egui::UiBuilder::new().max_rect(rail).layout(egui::Layout::top_down(egui::Align::Min)));
        list.set_clip_rect(rail.intersect(ui.clip_rect()));
        egui::ScrollArea::vertical().id_salt("settings-categories").auto_shrink(false).show(&mut list, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (i, tab) in SettingsTab::ALL.into_iter().enumerate() {
            let (cell, _) = ui.allocate_exact_size(vec2(list_w, if tab.ends_group() { 46.0 } else { 34.0 }), Sense::hover());
            let r = Rect::from_min_size(cell.min, vec2(list_w, 32.0));
            let resp = named(ui.interact(r, ui.scope_id().with(("settings-tab", i)), Sense::click()), tab.label()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15).clamp(0.0, 1.0);
            let on = theme::anim_bool(ui.ctx(), resp.id.with("on"), !filtering() && tab == app.settings_tab, 0.18).clamp(0.0, 1.0);
            let pill = r.height() / 2.0;
            ui.painter().rect_filled(r, pill, theme::glass((0.06 * h + 0.11 * on) * t));
            if on > 0.0 {
                ui.painter().rect_stroke(r, pill, egui::Stroke::new(1.0, theme::glass(0.12 * on * t)), egui::StrokeKind::Inside);
            }
            let ink = theme::lerp_color(theme::lerp_color(theme::text_dim(), theme::text(), h), theme::text(), on);
            widgets::icon_at(ui, pos2(r.left() + 22.0, r.center().y), tab.icon(), 18.0, theme::with_alpha(theme::lerp_color(theme::text_dim(), app.accent_color(), on), t));
            widgets::text_at(ui, pos2(r.left() + 46.0, r.center().y - 9.0), tab.label(), if on > 0.5 { theme::semibold(14.5) } else { theme::regular(14.5) }, theme::with_alpha(ink, t), r.width() - 54.0);
            widgets::focus_ring(ui, &resp, r, pill);
            if resp.clicked() {
                pick = Some(tab);
            }
        }
        });
        let left = body.left() + list_w + 28.0;
        (left, body.right().min(left + 1100.0), head.bottom() + 6.0)
    } else {
        let title = if filtering() { tr!("settings-title") } else { app.settings_tab.label() };
        ui.painter().text(head.center(), Align2::CENTER_CENTER, title, theme::semibold(17.0), theme::with_alpha(theme::text(), t));
        // Two rows where one would be too tight for the names.
        let count = SettingsTab::ALL.len();
        let per_row = if body.width() / (count as f32) < 76.0 { count.div_ceil(2) } else { count };
        let bar = Rect::from_min_size(pos2(body.left(), head.bottom() - 4.0), vec2(body.width(), 58.0 * count.div_ceil(per_row) as f32));
        let cell = bar.width() / per_row as f32;
        for (i, tab) in SettingsTab::ALL.into_iter().enumerate() {
            let at = pos2(bar.left() + cell * (i % per_row) as f32, bar.top() + 58.0 * (i / per_row) as f32);
            let r = Rect::from_min_size(at, vec2(cell, 58.0)).shrink2(vec2(2.0, 0.0));
            let resp = named(ui.interact(r, ui.scope_id().with(("settings-tab", i)), Sense::click()), tab.label()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15).clamp(0.0, 1.0);
            let on = theme::anim_bool(ui.ctx(), resp.id.with("on"), !filtering() && tab == app.settings_tab, 0.18).clamp(0.0, 1.0);
            ui.painter().rect_filled(r, 10.0, theme::glass((0.05 * h + 0.10 * on) * t));
            let ink = theme::lerp_color(theme::lerp_color(theme::text_dim(), theme::text(), h), app.accent_color(), on);
            widgets::icon_at(ui, pos2(r.center().x, r.top() + 19.0), tab.icon(), 21.0, theme::with_alpha(ink, t));
            let shown = r.width() - 6.0;
            let g = ui.painter().layout_no_wrap(tab.short().to_owned(), theme::regular(11.5), ink);
            widgets::text_at(ui, pos2(r.center().x - g.size().x.min(shown) / 2.0, r.top() + 34.0), tab.short(), theme::regular(11.5), theme::with_alpha(ink, t), shown);
            widgets::focus_ring(ui, &resp, r, 10.0);
            if resp.clicked() {
                pick = Some(tab);
            }
        }
        (body.left(), body.right(), bar.bottom() + 6.0)
    };
    if let Some(tab) = pick {
        settings_open(app, tab);
    }
    let search = Rect::from_min_size(pos2(left, top), vec2(right - left, SETTINGS_SEARCH_H));
    let mut find = ui.new_child(egui::UiBuilder::new().max_rect(search).layout(egui::Layout::top_down(egui::Align::Min)));
    find.multiply_opacity(t);
    settings_search(app, &mut find);
    let content = Rect::from_min_max(pos2(left, search.bottom() + 6.0), pos2(right, sheet.bottom() - 1.0));    let mut column = ui.new_child(egui::UiBuilder::new().max_rect(content).layout(egui::Layout::top_down(egui::Align::Min)));
    column.set_clip_rect(content.intersect(ui.clip_rect()));
    column.multiply_opacity(t);
    let shown_tab = if filtering() { 99 } else { SettingsTab::ALL.iter().position(|x| *x == app.settings_tab).unwrap_or(0) };
    let mut area = egui::ScrollArea::vertical().id_salt(("settings-sheet", shown_tab)).auto_shrink(false);
    if let Some(y) = super::dev_var("YTM_SCROLL").and_then(|v| v.parse::<f32>().ok()) {
        area = area.vertical_scroll_offset(y);
    } else if opening {
        area = area.vertical_scroll_offset(0.0);
    }
    area.show(&mut column, |ui| {
        ui.set_width(ui.available_width() - 8.0);
        ui.add_space(6.0);
        let tabs: &[SettingsTab] = if filtering() { &SettingsTab::ALL } else { std::slice::from_ref(&app.settings_tab) };
        for tab in tabs.to_vec() {
            if filtering() {
                FILTER.with_borrow_mut(|f| f.tab = tab.label());
            }
            settings_tab(app, ui, tab);
        }
        if filtering() && FILTER.with_borrow(|f| f.total == 0) {
            ui.add_space(40.0);
            ui.label(RichText::new(tr!("settings-no-match", query = app.settings_query.trim())).font(theme::regular(14.0)).color(theme::text_dim()));
        }
        ui.add_space(32.0);
    });
    ui.painter().hline(egui::Rangef::new(left, right), content.top() - 3.0, egui::Stroke::new(1.0, theme::glass(0.08 * t)));
    let done = Rect::from_min_size(pos2(head.right() - 100.0, head.top() + 14.0), vec2(80.0, 38.0));
    let name = tr!("nav-done");
    let resp = widgets::named(ui.interact(done, ui.scope_id().with("sheet-done"), Sense::click()), name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15).clamp(0.0, 1.0);
    let down = theme::anim_bool(ui.ctx(), resp.id.with("down"), resp.is_pointer_button_down_on(), 0.12);
    let r = Rect::from_center_size(done.center(), done.size() * (1.0 - 0.05 * down));
    if !widgets::liquid(ui, r, r.height() / 2.0, 2, None, h) {
        ui.painter().rect_filled(r, r.height() / 2.0, theme::glass((0.09 + 0.06 * h) * t));
    }
    ui.painter().text(r.center(), Align2::CENTER_CENTER, name, theme::semibold(15.0), theme::with_alpha(theme::ink(app.accent_color()), t));
    widgets::focus_ring(ui, &resp, r, r.height() / 2.0);
    let escape = !ui.ctx().egui_wants_keyboard_input() && !egui::Popup::is_any_open(ui.ctx()) && ui.input(|i| i.key_pressed(egui::Key::Escape));
    if resp.clicked() || escape {
        app.settings_query.clear();
        app.settings_tab = SettingsTab::default();
        let before = app.page.clone();
        app.nav_back(ui.ctx());
        if app.page == before {
            app.actions.push(Action::Go(Page::Home));
        }
    }
    ui.advance_cursor_after_rect(full);
    FILTER.take();
}

/// Empty room under the settings, `h` tall now, when a section folds away (Discord's,
/// switched off) while scrolled down: while the page shrinks, all the room it takes to
/// stay where it's scrolled to (`needed`), so the section folds up under the pointer
/// rather than pull the page down; then less and less, so the page glides to its end.
/// `fill`: what only fills out a page shorter than the window, which moves nothing, so
/// it isn't part of the glide.
fn settle_room(ctx: &egui::Context, needed: f32, fill: f32, h: f32) -> f32 {
    #[derive(Clone, Copy, Default)]
    struct Settle {
        h: f32,
        /// The room that keeps the page where it was, past `fill`.
        scroll: f32,
        since: f64,
    }
    const SECS: f64 = 0.45;
    let id = egui::Id::unique("settings-settle");
    let now = ctx.input(|i| i.time);
    let mut s = ctx.data(|d| d.get_temp::<Settle>(id)).unwrap_or_default();
    let needed = needed.max(0.0);
    if h < s.h - 0.5 {
        s.scroll = (needed - fill).max(0.0);
        s.since = now;
    }
    s.h = h;
    ctx.data_mut(|d| d.insert_temp(id, s));
    let t = ((now - s.since) / SECS) as f32;
    // Scrolling back up meanwhile gives it back sooner.
    let room = (fill + s.scroll * (1.0 - theme::ease_in_out(t.clamp(0.0, 1.0)))).min(needed);
    if t < 1.0 && s.scroll > 0.0 {
        ctx.request_repaint();
    }
    room
}

/// Picking a category ends a search: it's where you were looking to go.
fn settings_open(app: &mut App, tab: SettingsTab) {
    app.settings_tab = tab;
    app.settings_query.clear();
}

fn settings_tab(app: &mut App, ui: &mut Ui, tab: SettingsTab) {
    match tab {
        SettingsTab::General => {
            settings_language(app, ui);
            settings_song_info(app, ui);
        }
        SettingsTab::Account => settings_account(app, ui),
        SettingsTab::Playback => {
            settings_playback(app, ui);
            settings_tempo(app, ui);
        }
        SettingsTab::Audio => settings_sound(app, ui),
        SettingsTab::Content => {
            settings_content(app, ui);
            settings_videos(app, ui);
        }
        SettingsTab::Lyrics => settings_lyrics(app, ui),
        SettingsTab::Appearance => {
            settings_appearance(app, ui);
            settings_app_icon(app, ui);
        }
        SettingsTab::Effects => settings_effects(app, ui),
        SettingsTab::Window => {
            settings_window(app, ui);
            settings_mini(app, ui);
        }
        SettingsTab::Downloads => {
            settings_downloads(app, ui);
            super::transfer::settings_section(app, ui);
            settings_storage(app, ui);
            // Last, as most apps keep it.
            settings_backup(app, ui);
        }
        SettingsTab::Connections => {
            settings_addons(app, ui);
            settings_connections(app, ui);
            settings_section(ui, tr!("settings-network"), None, None, |ui| network(app, ui));
        }
        SettingsTab::Shortcuts => {
            super::hotkeys::settings_section(app, ui);
            settings_shortcuts(ui);
        }
        SettingsTab::About => {
            if super::updatable() {
                settings_updates(app, ui);
            }
            settings_about(ui);
            if !filtering() {
                settings_sign_off(app, ui);
            }
        }
    }
}

/// Settings > Connections > Add-ons.
fn settings_addons(app: &mut App, ui: &mut Ui) {
    use crate::addons::remote;

    settings_section(ui, tr!("settings-addons"), None, None, |ui| {
        setting_row(ui, tr!("settings-addon-url-title"), Some(tr!("settings-addon-url-row")), |ui| {
            if pill(ui, tr!("settings-addon-url-action"), None, true).clicked() {
                app.addon_editor = Some(Default::default());
            }
        });
        for addon in remote::list() {
            divider(ui);
            let detail = if addon.version.is_empty() { addon.host().to_owned() } else { format!("{} · v{}", addon.host(), addon.version) };
            ui.push_id(&addon.id, |ui| {
                setting_row(ui, &addon.name, Some(&detail), |ui| {
                    let mut enabled = addon.enabled;
                    let change = if pill(ui, tr!("settings-addon-remove"), None, false).clicked() {
                        Some(remote::remove(&addon.id))
                    } else if toggle(ui, &mut enabled, &addon.name).changed() {
                        Some(remote::set_enabled(&addon.id, enabled))
                    } else {
                        None
                    };
                    match change {
                        Some(Ok(())) => app.search = None,
                        Some(Err(error)) => app.toast(format!("{error:#}")),
                        None => {}
                    }
                });
            });
        }
        divider(ui);
        let cfg = crate::addons::config();
        setting_row(ui, tr!("settings-addon-local"), Some(tr!("settings-addon-local-desc")), |ui| {
            let mut on = cfg.enabled;
            if toggle(ui, &mut on, tr!("settings-addon-local")).changed() {
                crate::addons::set_enabled(on);
            }
        });
        if cfg.enabled {
            divider(ui);
            let status = if crate::addons::scanning() { tr!("settings-addon-scanning").to_owned() } else { tr!("settings-addon-found", count = crate::addons::found()) };
            setting_row(ui, tr!("settings-addon-folders"), Some(&status), |ui| {
                if pill(ui, tr!("settings-addon-add"), None, false).clicked() {
                    crate::addons::pick_folder(ui.ctx());
                }
            });
            for dir in &cfg.folders {
                divider(ui);
                setting_row(ui, &dir.to_string_lossy(), None, |ui| {
                    if pill(ui, tr!("settings-addon-remove"), None, false).clicked() {
                        crate::addons::remove_folder(dir);
                    }
                });
            }
        }
        for addon in crate::addons::list() {
            divider(ui);
            let desc = match &addon.error {
                Some(e) => tr!("settings-addon-bad", error = e.as_str()),
                None => addon.description.clone().into(),
            };
            setting_row(ui, &addon.name, Some(&desc), |ui| {
                if addon.error.is_none() {
                    let mut on = addon.enabled;
                    if toggle(ui, &mut on, &addon.name).changed() {
                        crate::addons::set_addon(&addon.id, on);
                    }
                }
            });
        }
        divider(ui);
        setting_row(ui, tr!("settings-addon-files"), Some(tr!("settings-addon-files-desc")), |ui| {
            if pill(ui, tr!("settings-addon-open"), None, false).clicked() {
                crate::addons::open_dir();
            }
            if pill(ui, tr!("settings-addon-reload"), None, false).clicked() {
                crate::addons::rescan();
            }
        });
        if !cfg.enabled {
            let n = crate::addons::found();
            if n > 0 {
                divider(ui);
                setting_row(ui, tr!("settings-addon-folders"), Some(&tr!("settings-addon-found", count = n)), |_| {});
            }
        }
    });
    if let Some(dir) = crate::addons::take_picked() {
        crate::addons::add_folder(dir);
    }
    if crate::addons::scanning() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
    }
}

/// The page's title and its search box.
fn settings_head(app: &mut App, ui: &mut Ui) {
    let title = tr!("settings-title");
    let mut font = theme::bold(34.0);
    let width = ui.painter().layout_no_wrap(title.to_owned(), font.clone(), theme::text()).size().x;
    let available = ui.available_width() - 2.0;
    if width > available {
        font.size = (font.size * available / width).max(20.0);
    }
    ui.add_space(14.0);
    ui.label(RichText::new(title).font(font).color(theme::text()));
    ui.add_space(12.0);
    settings_search(app, ui);
    ui.add_space(14.0);
}

/// The title, the search box and the categories, on a wide window.
fn settings_rail(app: &mut App, ui: &mut Ui) {
    settings_head(app, ui);
    let mut pick = None;
    egui::ScrollArea::vertical().id_salt("settings-rail").show(ui, |ui| {
        for t in SettingsTab::ALL {
            if settings_rail_row(ui, t.label(), !filtering() && t == app.settings_tab).clicked() {
                pick = Some(t);
            }
            if t.ends_group() {
                ui.add_space(8.0);
            }
        }
    });
    if let Some(t) = pick {
        settings_open(app, t);
    }
}

fn settings_rail_row(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    let resp = named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.15);
    if h + s > 0.0 {
        ui.painter().rect_filled(rect, 10.0, theme::glass(0.05 * h + 0.10 * s));
    }
    let color = theme::lerp_color(theme::text_dim(), theme::text(), h.max(s));
    ui.painter().text(pos2(rect.left() + 14.0, rect.center().y), Align2::LEFT_CENTER, label, theme::semibold(14.0), color);
    resp
}

fn settings_search(app: &mut App, ui: &mut Ui) {
    let (rect, field) = ui.allocate_exact_size(vec2(ui.available_width(), SETTINGS_SEARCH_H), Sense::click());
    let field = field.on_hover_cursor(egui::CursorIcon::Text);
    if !widgets::liquid(ui, rect, SETTINGS_SEARCH_H / 2.0, 2, None, 0.0) {
        ui.painter().rect_filled(rect, SETTINGS_SEARCH_H / 2.0, theme::glass(0.09));
    }
    widgets::icon_at(ui, pos2(rect.left() + 18.0, rect.center().y), icon::SEARCH, 15.0, theme::text_dim());
    let clearable = !app.settings_query.is_empty();
    let end = rect.right() - if clearable { 34.0 } else { 12.0 };
    let inner = Rect::from_min_max(pos2(rect.left() + 34.0, rect.top() + 3.0), pos2(end, rect.bottom() - 3.0));
    let edit = ui.put(
        inner,
        egui::TextEdit::singleline(&mut app.settings_query)
            .hint_text(widgets::ui_text(tr!("settings-search-box"), egui::TextStyle::Body.resolve(ui.style()), theme::text_faint()))
            .font(theme::regular(14.0))
            .frame(egui::Frame::NONE)
            .align(Align2::LEFT_CENTER)
            .desired_width(inner.width()),
    );
    if clearable {
        let x = Rect::from_center_size(pos2(rect.right() - 19.0, rect.center().y), Vec2::splat(26.0));
        let resp = named(ui.interact(x, ui.scope_id().with("settings-clear"), Sense::click()), tr!("settings-clear")).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
        if h > 0.0 {
            ui.painter().circle_filled(x.center(), 13.0, theme::glass(0.10 * h));
        }
        widgets::icon_at(ui, x.center(), icon::X, 14.0, theme::lerp_color(theme::text_dim(), theme::text(), h));
        if resp.clicked() {
            app.settings_query.clear();
            edit.request_focus();
        }
    }
    if field.clicked() {
        edit.request_focus();
    }
    // Esc takes the focus from a text box: it clears this one too.
    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.settings_query.clear();
    }
}


/// Settings › Account: signing in and out, and which channel to use.
fn settings_account(app: &mut App, ui: &mut Ui) {
    let busy = app.signing_in.load(Ordering::Relaxed);
    let (mut sign_in, mut sign_out) = (false, false);
    // Asked again now and then while Settings shows: a failed ask, or a channel made since.
    let now = ui.input(|i| i.time);
    if app.logged_in && app.channels_asked.is_none_or(|at| now - at > 60.0) {
        app.channels_asked = Some(now);
        app.backend.request(crate::backend::Req::Channels);
    }
    settings_section(ui, tr!("settings-account"), None, None, |ui| {
        if app.logged_in {
            let name = app.account_name.clone().unwrap_or_else(|| "YouTube Music".to_owned());
            let desc = if cfg!(windows) { tr!("settings-signed-in-desc") } else { tr!("settings-signed-in-desc-system") };
            setting_row(ui, &name, Some(desc), |ui| {
                sign_out = pill(ui, tr!("settings-sign-out"), Some(icon::LOG_OUT), false).clicked();
            });
            // Also with one, when the one in use isn't it (a brand channel since deleted).
            if app.channels.as_ref().is_some_and(|c| c.list.len() > 1 || !c.list.iter().any(|l| l.page_id == c.current)) {
                divider(ui);
                setting_row(ui, tr!("settings-channel"), Some(tr!("settings-channel-desc")), |ui| {
                    channel_picker(app, ui);
                });
            }
        } else {
            setting_row(ui, tr!("settings-not-signed-in"), Some(tr!("settings-not-signed-in-desc")), |ui| {
                if busy {
                    widgets::loader(ui);
                } else {
                    sign_in = pill(ui, tr!("settings-sign-in-with-google"), Some(icon::CIRCLE_USER), true).clicked();
                }
            });
        }
    });
    // The other way in, for whoever would rather not use the window.
    if !app.logged_in && !busy && !filtering() {
        ui.add_space(8.0);
        let link = RichText::new(tr!("login-paste-instead")).font(theme::regular(12.5)).color(theme::text_dim());
        if ui.add(egui::Button::new(link).frame(false)).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            app.paste_sign_in(crate::login::Site::Google);
        }
    }
    if busy && !filtering() {
        ui.add_space(6.0);
        widgets::note(ui, tr!("settings-sign-in-finish"), theme::regular(12.5), theme::text_dim());
    }
    if sign_in {
        app.start_sign_in(ui.ctx());
    }
    if sign_out {
        app.settle_now();
        app.backend.request(crate::backend::Req::Logout);
    }
}

fn channel_picker(app: &mut App, ui: &mut Ui) {
    let Some(crate::backend::Channels { list, current, epoch }) = &app.channels else { return };
    // A brand channel often has the account's name: the handle, or "No channel" (as
    // YouTube's switcher says), tells them apart.
    let label = |c: &crate::ytm::Channel| match (&c.handle, c.has_channel) {
        (Some(h), _) => format!("{} ({h})", c.name),
        (None, false) => tr!("settings-no-channel", name = c.name.as_str()),
        (None, true) => c.name.clone(),
    };
    // The button is narrower: a handle alone is enough there.
    let shown = match list.iter().find(|c| c.page_id == *current) {
        Some(c) => c.handle.clone().unwrap_or_else(|| label(c)),
        None => tr!("settings-another-channel").to_owned(),
    };
    // A transfer would go on as the new channel.
    if app.transfer.running() {
        widgets::note(ui, tr!("settings-channel-not-during-transfer"), theme::regular(13.0), theme::text_dim());
        return;
    }
    let switching = app.switching_to.is_some();
    let btn = dropdown_button(ui, if switching { tr!("settings-switching") } else { &shown }, 220.0, tr!("settings-channel"));
    let mut pick = None;
    widgets::menu_popup(&btn).show(|ui| {
        widgets::menu_body(ui, 300.0);
        dropdown_list(ui, 320.0, |ui| {
            for c in list {
                if option_row(ui, &label(c), c.page_id == *current).clicked() {
                    pick = Some(c.clone());
                    ui.close();
                }
            }
        });
    });
    if let Some(c) = pick.filter(|c| c.page_id != *current && !switching) {
        app.switching_to = Some(label(&c));
        let epoch = *epoch;
        app.settle_now();
        app.backend.request(crate::backend::Req::SwitchChannel { page_id: c.page_id, epoch });
    }
}

/// Settings › Playback.
fn settings_playback(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-playback"), None, None, |ui| {
        setting_row(ui, tr!("settings-autoplay"), Some(tr!("settings-autoplay-desc")), |ui| {
            toggle(ui, &mut app.autoplay, tr!("settings-autoplay"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-smart-shuffle"), Some(tr!("settings-smart-shuffle-desc")), |ui| {
            if toggle(ui, &mut app.smart_shuffle, tr!("settings-smart-shuffle")).changed() {
                if app.smart_shuffle {
                    app.smart_mix();
                } else {
                    app.queue.drop_mixed();
                }
            }
        });
        divider(ui);
        // Off (and shown off) while crossfade is on: songs overlap rather than chaining end to end.
        ui.add_enabled_ui(!app.crossfade, |ui| {
            setting_row(ui, tr!("settings-gapless-playback"), Some(tr!("settings-gapless-playback-desc")), |ui| {
                let mut on = !app.crossfade && app.gapless;
                if toggle(ui, &mut on, tr!("settings-gapless-playback")).changed() {
                    app.gapless = on;
                    app.set_gapless();
                }
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-crossfade-songs"), Some(tr!("settings-crossfade-songs-desc")), |ui| {
            if toggle(ui, &mut app.crossfade, tr!("settings-crossfade-songs")).changed() {
                app.set_crossfade();
            }
        });
        if app.crossfade {
            divider(ui);
            setting_row_wide(ui, tr!("settings-crossfade-length"), None, SLIDER_W, |ui| {
                if seconds_slider(ui, &mut app.crossfade_secs, 1..=super::CROSSFADE_MAX, tr!("settings-crossfade-length")).changed() {
                    app.set_crossfade();
                }
            });
            divider(ui);
            setting_row(ui, tr!("settings-automix"), Some(tr!("settings-automix-desc")), |ui| {
                if toggle(ui, &mut app.automix, tr!("settings-automix")).changed() {
                    app.audio.set_automix(app.automix);
                }
            });
            divider(ui);
            setting_row(ui, tr!("settings-crossfade-when-skipping"), Some(tr!("settings-crossfade-when-skipping-desc")), |ui| {
                toggle(ui, &mut app.crossfade_skips, tr!("settings-crossfade-when-skipping"));
            });
        }
        divider(ui);
        setting_row(ui, tr!("settings-skip-silence"), Some(tr!("settings-skip-silence-desc")), |ui| {
            if toggle(ui, &mut app.skip_silence, tr!("settings-skip-silence")).changed() {
                app.audio.set_skip_silence(app.skip_silence);
            }
        });
    });
}

/// Settings › Content: what's shown, and ratings.
fn settings_content(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-content-filters"), None, None, |ui| {
        setting_row(ui, tr!("settings-hide-explicit-songs"), Some(tr!("settings-hide-explicit-songs-desc")), |ui| {
            if toggle(ui, &mut app.hide_explicit, tr!("settings-hide-explicit-songs")).changed() {
                app.set_hide_explicit();
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-show-podcasts"), Some(tr!("settings-show-podcasts-desc")), |ui| {
            if toggle(ui, &mut app.show_podcasts, tr!("settings-show-podcasts")).changed() {
                app.set_show_podcasts();
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-show-comments"), Some(tr!("settings-show-comments-desc")), |ui| {
            if toggle(ui, &mut app.show_comments, tr!("settings-show-comments")).changed() && !app.show_comments && app.np_tab == super::NpTab::Comments {
                app.np_tab = super::NpTab::Art;
            }
        });
        divider(ui);
        // Only with hiding on: it's off (and shown off) until then.
        ui.add_enabled_ui(app.hide_explicit, |ui| {
            setting_row(ui, tr!("settings-use-youtubes-restricted-mode"), Some(tr!("settings-use-youtubes-restricted-mode-desc")), |ui| {
                let mut on = app.hide_explicit && app.restricted_mode;
                if toggle(ui, &mut on, tr!("settings-use-youtubes-restricted-mode")).changed() {
                    app.restricted_mode = on;
                    app.set_hide_explicit();
                }
            });
        });
    });
    settings_section(ui, tr!("settings-song-ratings"), None, None, |ui| {
        let ratings = &mut app.rating_settings;
        for (i, (title, description, value)) in [
            (tr!("settings-ratings-player-button"), tr!("settings-ratings-player-button-desc"), &mut ratings.player_button),
            (tr!("settings-ratings-list-icons"), tr!("settings-ratings-list-icons-desc"), &mut ratings.list_icons),
            (tr!("settings-ratings-dim-disliked"), tr!("settings-ratings-dim-disliked-desc"), &mut ratings.dim_disliked),
            (tr!("settings-ratings-skip-disliked"), tr!("settings-ratings-skip-disliked-desc"), &mut ratings.skip_disliked),
            (tr!("settings-ratings-dislike-notices"), tr!("settings-ratings-dislike-notices-desc"), &mut ratings.dislike_notices),
            (tr!("settings-ratings-unlike-notices"), tr!("settings-ratings-unlike-notices-desc"), &mut ratings.unlike_notices),
            (tr!("settings-ratings-safe-likes"), tr!("settings-ratings-safe-likes-desc"), &mut ratings.confirm_unlike),
        ].into_iter().enumerate() {
            if i != 0 {
                divider(ui);
            }
            setting_row(ui, title, Some(description), |ui| {
                toggle(ui, value, title);
            });
        }
        divider(ui);
        setting_row(ui, tr!("settings-ratings-hold-to-remove"), None, |ui| {
            ui.add_enabled_ui(ratings.confirm_unlike, |ui| {
                use super::ratings::{DEFAULT_UNLIKE_MS, MAX_UNLIKE_MS, MIN_UNLIKE_MS};
                let font = egui::TextStyle::Body.resolve(ui.style());
                let width = ui.painter().layout_no_wrap("8888 ms".to_owned(), font, theme::text()).size().x;
                ui.add_sized(vec2(width, 26.0), egui::Label::new(format!("{:.0} ms", ratings.unlike_hold_ms)).halign(egui::Align::RIGHT));
                settings_slider_track(ui, &mut ratings.unlike_hold_ms, (MIN_UNLIKE_MS, MAX_UNLIKE_MS, 50.0), Some(DEFAULT_UNLIKE_MS), 112.0, tr!("settings-ratings-hold-to-remove"));
            });
        });
    });
}

/// Settings › Sound.
fn settings_sound(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-sound"), None, None, |ui| {
        let desc = normalization_desc(app);
        setting_row(ui, tr!("settings-volume-normalization"), Some(&desc), |ui| {
            use crate::audio::Normalize;
            let btn = dropdown_button(ui, app.normalize.label(), 120.0, tr!("settings-volume-normalization"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 120.0);
                for level in Normalize::ALL {
                    if option_row(ui, level.label(), level == app.normalize).clicked() {
                        app.normalize = level;
                        app.audio.set_normalize(level);
                        ui.close();
                    }
                }
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-logarithmic-volume"), Some(tr!("settings-logarithmic-volume-desc")), |ui| {
            if toggle(ui, &mut app.log_volume, tr!("settings-logarithmic-volume")).changed() {
                app.audio.set_log_volume(app.log_volume);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-fade-when-pausing"), Some(tr!("settings-fade-when-pausing-desc")), |ui| {
            if toggle(ui, &mut app.pause_fade, tr!("settings-fade-when-pausing")).changed() {
                app.audio.set_pause_fade(app.pause_fade);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-high-quality-audio"), Some(tr!("settings-high-quality-audio-desc")), |ui| {
            toggle(ui, &mut app.high_quality, tr!("settings-high-quality-audio"));
        });
        divider(ui);
        let metered_desc = if cfg!(target_os = "macos") { tr!("settings-lower-on-metered-desc-macos") } else { tr!("settings-lower-on-metered-desc") };
        setting_row(ui, tr!("settings-lower-on-metered"), Some(metered_desc), |ui| {
            toggle(ui, &mut app.lower_on_metered, tr!("settings-lower-on-metered"));
        });
        divider(ui);
        stereo_settings(app, ui);
        divider(ui);
        let desc = if cfg!(windows) { tr!("settings-output-device-desc") } else { tr!("settings-output-device-desc-system") };
        setting_row(ui, tr!("settings-output-device"), Some(desc), |ui| {
            output_device_picker(app, ui);
        });
    });
    settings_equalizer(app, ui);
}

/// Settings › Content › Music videos.
fn settings_videos(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-music-videos"), None, None, |ui| {
        setting_row(ui, tr!("settings-songs-not-videos"), Some(tr!("settings-songs-not-videos-desc")), |ui| {
            toggle(ui, &mut app.play_songs, tr!("settings-songs-not-videos"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-show-music-videos"), Some(tr!("settings-show-music-videos-desc")), |ui| {
            let mut on = app.show_video;
            if toggle(ui, &mut on, tr!("settings-show-music-videos")).changed() {
                app.actions.push(Action::ToggleVideo);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-video-quality"), Some(tr!("settings-video-quality-desc")), |ui| {
            let label = |h: u32| format!("{h}p");
            let btn = dropdown_button(ui, &label(app.video_quality), 120.0, tr!("settings-video-quality"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 120.0);
                for h in super::VIDEO_QUALITIES {
                    if option_row(ui, &label(h), h == app.video_quality).clicked() {
                        super::nowplaying::set_video_quality(app, h);
                        ui.close();
                    }
                }
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-ambient-light"), Some(tr!("settings-ambient-light-desc")), |ui| {
            toggle(ui, &mut app.ambient_light, tr!("settings-ambient-light"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-animated-covers"), Some(tr!("settings-animated-covers-desc")), |ui| {
            toggle(ui, &mut app.animated_covers, tr!("settings-animated-covers"));
        });
        if app.animated_covers {
            divider(ui);
            canvas_token_rows(app, ui);
        }
        divider(ui);
        setting_row(ui, tr!("settings-hide-videos-in-search"), Some(tr!("settings-hide-videos-in-search-desc")), |ui| {
            toggle(ui, &mut app.hide_search_videos, tr!("settings-hide-videos-in-search"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-skip-non-music-parts"), Some(tr!("settings-skip-non-music-parts-desc")), |ui| {
            if toggle(ui, &mut app.sponsorblock, tr!("settings-skip-non-music-parts")).changed() {
                app.request_segments();
            }
        });
    });
}

/// Settings › Downloads.
fn settings_downloads(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-downloads"), None, Some(tr!("settings-downloads-note")), |ui| {
        let folder = crate::downloads::folder().display().to_string();
        setting_row(ui, tr!("settings-download-folder"), Some(&folder), |ui| {
            if pill(ui, tr!("settings-change"), None, false).clicked() {
                crate::downloads::pick_folder(ui.ctx());
            }
            ui.add_space(6.0);
            if pill(ui, tr!("settings-open"), Some(icon::FOLDER_OPEN), false).clicked() {
                crate::downloads::open_folder();
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-download-liked"), Some(tr!("settings-download-liked-desc")), |ui| {
            if toggle(ui, &mut app.download_liked, tr!("settings-download-liked")).changed() && app.download_liked {
                app.download_all_liked();
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-folder-per-list"), Some(tr!("settings-folder-per-list-desc")), |ui| {
            let mut on = crate::downloads::per_list();
            if toggle(ui, &mut on, tr!("settings-folder-per-list")).changed() {
                crate::downloads::set_per_list(on);
            }
        });
        divider(ui);
        use crate::downloads::FileLyrics;
        let label = |m: FileLyrics| match m {
            FileLyrics::Synced => tr!("settings-file-lyrics-synced"),
            FileLyrics::Plain => tr!("settings-file-lyrics-plain"),
            FileLyrics::Off => tr!("settings-file-lyrics-off"),
        };
        let mut pick = None;
        setting_row(ui, tr!("settings-file-lyrics"), Some(tr!("settings-file-lyrics-desc")), |ui| {
            let now = crate::downloads::file_lyrics();
            let btn = dropdown_button(ui, label(now), 160.0, tr!("settings-file-lyrics"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 160.0);
                for m in FileLyrics::ALL {
                    if option_row(ui, label(m), m == now).clicked() {
                        pick = Some(m);
                        ui.close();
                    }
                }
            });
        });
        if let Some(m) = pick {
            crate::downloads::set_file_lyrics(m);
        }
    });
}

/// Settings › Storage: how much room the cache takes, and clearing it.
/// A file the backup dialogs returned: where to save, or what to restore.
static BACKUP_PICK: std::sync::Mutex<Option<(bool, std::path::PathBuf)>> = std::sync::Mutex::new(None);

fn pick_backup(ctx: &egui::Context, saving: bool) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let dialog = rfd::FileDialog::new().add_filter("Rustle settings", &["json"]);
        let path = if saving { dialog.set_file_name("rustle-settings.json").save_file() } else { dialog.pick_file() };
        if let Some(path) = path {
            *BACKUP_PICK.lock().unwrap_or_else(|e| e.into_inner()) = Some((saving, path));
            ctx.request_repaint();
        }
    });
}

/// Settings > General > Settings backup.
fn settings_backup(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-backup-title"), None, None, |ui| {
        setting_row(ui, tr!("settings-backup-title"), Some(tr!("settings-backup-desc")), |ui| {
            if pill(ui, tr!("settings-backup-restore"), None, false).clicked() {
                pick_backup(ui.ctx(), false);
            }
            if pill(ui, tr!("settings-backup-save"), None, false).clicked() {
                pick_backup(ui.ctx(), true);
            }
        });
    });
    let picked = BACKUP_PICK.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some((saving, path)) = picked {
        let dir = app.backend.data_dir().to_owned();
        let result = if saving { crate::backup::save(&dir, &path) } else { crate::backup::stage(&path, &dir) };
        match result {
            Ok(()) if saving => app.toast(tr!("settings-backup-saved")),
            Ok(()) => app.restart(ui.ctx()),
            Err(e) => app.toast(tr!("settings-backup-failed", error = e.to_string())),
        }
    }
}

fn settings_storage(app: &mut App, ui: &mut Ui) {
    if let Some(freed) = app.storage.take_freed() {
        app.toast(tr!("settings-cache-cleared", size = crate::cache::size_text(freed)));
    }
    let now = ui.input(|i| i.time);
    let size = app.storage.size(ui.ctx(), app.backend.data_dir(), now);
    let clearing = app.storage.clearing();
    settings_section(ui, tr!("settings-storage"), None, None, |ui| {
        let desc = match size {
            _ if clearing => tr!("settings-clearing").to_owned(),
            Some(n) => crate::cache::size_text(n),
            None => tr!("settings-measuring").to_owned(),
        };
        setting_row(ui, tr!("settings-cache"), Some(&desc), |ui| {
            if pill(ui, tr!("settings-clear-cache"), None, false).clicked() && !clearing {
                app.dialog = Some(super::Dialog::ConfirmClearCache);
            }
        });
    });
}

/// Settings › Lyrics: the better-lyrics extension's options.
fn settings_lyrics(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-lyrics"), None, None, |ui| {
        setting_row(ui, tr!("settings-romanization"), Some(tr!("settings-romanization-desc")), |ui| {
            toggle(ui, &mut app.show_roman, tr!("settings-romanization"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-translation"), Some(tr!("settings-translation-desc")), |ui| {
            toggle(ui, &mut app.show_trans, tr!("settings-translation"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-translate-into"), None, |ui| {
            let current = crate::i18n::lyrics_name(&app.lyric_prefs.target);
            if let Some(Some(code)) = language_picker(ui, &current, tr!("settings-translate-into"), Some(&app.lyric_prefs.target), None, |lang| lang.lyrics) {
                app.lyric_prefs.target = code.to_owned();
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-text-size"), Some(tr!("settings-text-size-desc")), |ui| {
            percent_stepper(ui, &mut app.lyric_prefs.text_scale, super::lyric_prefs::TEXT_SCALE, tr!("settings-larger"), tr!("settings-smaller"));
        });
        divider(ui);
        use crate::preset::Weight;
        let weight_name = |w: Option<Weight>| match w {
            None => tr!("settings-theme-default"),
            Some(Weight::Light) => tr!("settings-weight-light"),
            Some(Weight::Regular) => tr!("settings-weight-regular"),
            Some(Weight::Medium) => tr!("settings-weight-medium"),
            Some(Weight::Semibold) => tr!("settings-weight-semibold"),
            Some(Weight::Bold) => tr!("settings-weight-bold"),
            Some(Weight::ExtraBold) => tr!("settings-weight-extra-bold"),
        };
        setting_row(ui, tr!("settings-line-weight"), Some(tr!("settings-line-weight-desc")), |ui| {
            let now = app.lyric_prefs.weight;
            let btn = dropdown_button(ui, weight_name(now), 160.0, tr!("settings-line-weight"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 160.0);
                for w in std::iter::once(None).chain(Weight::ALL.map(Some)) {
                    if option_row(ui, weight_name(w), w == now).clicked() {
                        app.lyric_prefs.weight = w;
                        ui.close();
                    }
                }
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-translation-size"), Some(tr!("settings-translation-size-desc")), |ui| {
            percent_stepper(ui, &mut app.lyric_prefs.deco_scale, super::lyric_prefs::DECO_SCALE, tr!("settings-larger"), tr!("settings-smaller"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-quick-line-changes"), Some(tr!("settings-quick-line-changes-desc")), |ui| {
            toggle(ui, &mut app.quick_lyric_scroll, tr!("settings-quick-line-changes"));
        });
    });
    settings_section(ui, tr!("settings-lyrics-timing"), None, None, |ui| {
        // Offsets: seconds taken off the lyrics clock, as the extension's dock sets them.
        for (i, (title, desc, which)) in [
            (tr!("settings-timing-offset"), tr!("settings-timing-offset-desc"), 0),
            (tr!("settings-word-synced-trim"), tr!("settings-word-synced-trim-desc"), 1),
            (tr!("settings-line-synced-trim"), tr!("settings-line-synced-trim-desc"), 2),
        ]
        .into_iter()
        .enumerate()
        {
            if i > 0 {
                divider(ui);
            }
            setting_row(ui, title, Some(desc), |ui| {
                let v = match which {
                    0 => &mut app.lyric_prefs.global_offset,
                    1 => &mut app.lyric_prefs.word_trim,
                    _ => &mut app.lyric_prefs.line_trim,
                };
                if ui.add(egui::Button::new("+").min_size(vec2(28.0, 26.0))).on_hover_text(tr!("settings-later")).clicked() {
                    *v = ((*v + 0.1) * 10.0).round() / 10.0;
                }
                ui.label(egui::RichText::new(format!("{:+.1} s", *v).replace("+0.0", "0.0")).font(theme::semibold(13.0)));
                if ui.add(egui::Button::new("−").min_size(vec2(28.0, 26.0))).on_hover_text(tr!("settings-earlier")).clicked() {
                    *v = ((*v - 0.1) * 10.0).round() / 10.0;
                }
            });
        }
    });
    settings_section(ui, tr!("settings-lyrics-sources"), None, None, |ui| {
        // Source order: the first enabled source with lyrics for a song is shown; the
        // lyrics toolbar can pick another for that song.
        let names = app.lyric_prefs.order.iter().filter(|(p, _)| p.reachable()).map(|(p, _)| p.name()).collect::<Vec<_>>().join(" ");
        if !filter_show(ui, &format!("{} {names}", tr!("settings-lyrics-sources-note"))) {
            return;
        }
        ui.add_space(12.0);
        widgets::note(ui, tr!("settings-lyrics-sources-note"), theme::regular(12.5), theme::text_dim());
        ui.add_space(8.0);
        // Where the sources that can be asked sit in the saved order.
        let listed: Vec<usize> = app.lyric_prefs.order.iter().enumerate().filter(|(_, (p, _))| p.reachable()).map(|(i, _)| i).collect();
        let n = listed.len();
        let mut swap: Option<(usize, usize)> = None;
        let mut changed = false;
        for (i, &at) in listed.iter().enumerate() {
            let entry = &mut app.lyric_prefs.order[at];
            let (p, on) = *entry;
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
            let mut enabled = on;
            if toggle(&mut row, &mut enabled, p.name()).changed() {
                entry.1 = enabled;
                changed = true;
            }
            row.add_space(10.0);
            let kind = match p.sync() {
                crate::lyrics::SyncKind::Syllable => "syllable",
                crate::lyrics::SyncKind::Word => "word",
                crate::lyrics::SyncKind::Line => "line",
                crate::lyrics::SyncKind::Unsynced => "plain",
            };
            row.label(egui::RichText::new(p.name()).font(theme::semibold(13.5)).color(if on { theme::text() } else { theme::text_dim() }));
            row.label(egui::RichText::new(kind).font(theme::regular(12.0)).color(theme::text_dim()));
            row.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(i + 1 < n, egui::Button::new("↓").min_size(vec2(28.0, 24.0))).on_hover_text(tr!("settings-lower")).clicked() {
                    swap = Some((at, listed[i + 1]));
                }
                if ui.add_enabled(i > 0, egui::Button::new("↑").min_size(vec2(28.0, 24.0))).on_hover_text(tr!("settings-higher")).clicked() {
                    swap = Some((at, listed[i - 1]));
                }
            });
        }
        if let Some((a, b)) = swap {
            app.lyric_prefs.order.swap(a, b);
            changed = true;
        }
        // Downloaded files' lyrics follow the new order the next time each song plays.
        if changed {
            app.lyric_prefs.share();
        }
        ui.add_space(6.0);
    });
}

/// A setting that's a multiple of the theme's own value: + and − by `step` within
/// `min..=max`, shown as a percentage (100%: the theme's).
fn percent_stepper(ui: &mut Ui, v: &mut f32, (min, max, step): (f32, f32, f32), more: &str, less: &str) {
    // In hundredths, so steps land on exact values and 100% is exactly the theme's.
    let snap = |x: f32| (x * 100.0).round() / 100.0;
    if ui.add_enabled(*v < max - 0.001, egui::Button::new("+").min_size(vec2(28.0, 26.0))).on_hover_text(more).clicked() {
        *v = snap(*v + step).min(max);
    }
    ui.label(egui::RichText::new(format!("{:.0}%", *v * 100.0)).font(theme::semibold(13.0)));
    if ui.add_enabled(*v > min + 0.001, egui::Button::new("−").min_size(vec2(28.0, 26.0))).on_hover_text(less).clicked() {
        *v = snap(*v - step).max(min);
    }
}

/// A slider as System Settings draws them: a thin track filled up to a round knob, with
/// what each end means under it.
fn glass_slider(ui: &mut Ui, v: &mut f32, low: &str, high: &str, name: &str) {
    let (rect, resp) = ui.allocate_exact_size(vec2(220.0, 38.0), egui::Sense::click_and_drag());
    let resp = widgets::named(resp, name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let track = egui::Rect::from_min_size(pos2(rect.left() + 10.0, rect.top() + 8.0), vec2(rect.width() - 20.0, 6.0));
    if (resp.dragged() || resp.clicked())
        && let Some(p) = resp.interact_pointer_pos()
    {
        *v = (((p.x - track.left()) / track.width()).clamp(0.0, 1.0) * 100.0).round() / 100.0;
    }
    if resp.has_focus() {
        let step = ui.input(|i| f32::from(i8::from(i.key_pressed(egui::Key::ArrowRight)) - i8::from(i.key_pressed(egui::Key::ArrowLeft))));
        *v = (*v + 0.05 * step).clamp(0.0, 1.0);
    }
    resp.widget_info(|| egui::WidgetInfo::slider(true, f64::from(*v * 100.0), name));
    let x = track.left() + track.width() * v.clamp(0.0, 1.0);
    let p = ui.painter();
    p.rect_filled(track, 2.0, theme::glass(0.16));
    p.rect_filled(egui::Rect::from_min_max(track.min, pos2(x, track.bottom())), 2.0, egui::Color32::from_rgb(0x2f, 0x7c, 0xf6));
    let knob = pos2(x, track.center().y);
    let held = theme::anim_bool(ui.ctx(), resp.id.with("held"), resp.dragged(), 0.15);
    widgets::glass_knob(ui, track.expand2(vec2(0.0, 0.0)), v.clamp(0.0, 1.0), held, egui::Color32::from_rgb(0x2f, 0x7c, 0xf6), theme::glass(0.16));
    let _ = knob;
    widgets::focus_ring(ui, &resp, rect, 8.0);
    let faint = theme::text_faint();
    ui.painter().text(pos2(rect.left() + 4.0, rect.bottom() - 2.0), egui::Align2::LEFT_BOTTOM, low, theme::regular(11.5), faint);
    ui.painter().text(pos2(rect.right() - 4.0, rect.bottom() - 2.0), egui::Align2::RIGHT_BOTTOM, high, theme::regular(11.5), faint);
}

/// The accent colours to pick from at a click; the colour picker above has any other.
const ACCENT_SWATCHES: [(u32, &str); 10] = [
    (0xFA2D48, "Red"),
    (0xFF9500, "Orange"),
    (0xFFCC00, "Yellow"),
    (0x30D158, "Green"),
    (0x40C8E0, "Teal"),
    (0x0A84FF, "Blue"),
    (0x5E5CE6, "Indigo"),
    (0xBF5AF2, "Purple"),
    (0xFF375F, "Pink"),
    (0x8E8E93, "Graphite"),
];

/// A row of round colour swatches: one click sets the accent.
fn accent_swatches(app: &mut App, ui: &mut Ui) {
    use super::AccentSource;
    let current = match app.accent_source {
        AccentSource::Custom(c) => Some(c),
        _ => None,
    };
    ui.spacing_mut().item_spacing.x = 8.0;
    // Right to left, so the row ends where the other controls do.
    for (rgb, name) in ACCENT_SWATCHES.into_iter().rev() {
        let color = Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
        let resp = widgets::named(resp, name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
        let on = current == Some(color);
        let r = rect.shrink(2.0 - 1.5 * h);
        ui.painter().circle_filled(r.center(), r.width() / 2.0, color);
        ui.painter().circle_stroke(r.center(), r.width() / 2.0, egui::Stroke::new(1.0, theme::glass(0.18)));
        if on {
            ui.painter().circle_stroke(rect.center(), 12.0, egui::Stroke::new(2.0, theme::text()));
        }
        if resp.clicked() {
            app.accent_source = AccentSource::Custom(color);
        }
    }
}

/// Settings › Appearance and Theme.
fn settings_appearance(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-appearance"), None, None, |ui| {
        let desc = if cfg!(windows) {
            tr!("settings-mode-desc-windows")
        } else {
            tr!("settings-mode-desc")
        };
        let mut pick = None;
        setting_row(ui, tr!("settings-mode"), Some(desc), |ui| {
            let btn = dropdown_button(ui, app.appearance.label(), 160.0, tr!("settings-mode"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 160.0);
                for a in theme::Appearance::ALL {
                    if option_row(ui, a.label(), a == app.appearance).clicked() {
                        pick = Some(a);
                        ui.close();
                    }
                }
            });
        });
        if let Some(a) = pick {
            app.appearance = a;
        }
        divider(ui);
        setting_row(ui, tr!("settings-layout"), Some(tr!("settings-layout-desc")), |ui| {
            let names = [("apple", tr!("settings-layout-floating")), ("docked", tr!("settings-layout-docked"))];
            let now = names.iter().find(|(id, _)| *id == app.theme_id).map_or(names[0].1, |(_, n)| *n);
            let btn = dropdown_button(ui, now, 230.0, tr!("settings-layout"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 240.0);
                for (id, name) in names {
                    if option_row(ui, name, app.theme_id == id).clicked() && app.theme_id != id {
                        app.theme_id = id.to_owned();
                        // The docked layout starts as the icon rail; the floating one has its sidebar.
                        app.sidebar_collapsed = false;
                        app.art_key = None;
                        app.request_art();
                        ui.close();
                    }
                }
            });
        });
        divider(ui);
        {
            use super::AccentSource;
            // System is offered where there's a system accent to follow (Windows).
            let has_system = theme::system_accent().is_some();
            let desc = if app.accent_source == AccentSource::File {
                tr!("settings-accent-desc-file").to_owned()
            } else if has_system {
                if cfg!(target_os = "macos") { tr!("settings-accent-desc-macos") } else { tr!("settings-accent-desc-windows") }.to_owned()
            } else {
                tr!("settings-accent-desc").to_owned()
            };
            setting_row(ui, tr!("settings-accent-colour"), Some(&desc), |ui| {
                let btn = dropdown_button(ui, app.accent_source.label(), 120.0, tr!("settings-accent-colour"));
                let mut pick = None;
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 120.0);
                    let current = app.accent_source;
                    // Custom starts from the colour showing now (before light pages deepen
                    // it, or it would be deepened twice).
                    let options = [AccentSource::Theme, AccentSource::System, AccentSource::File, AccentSource::Custom(app.base_accent())];
                    for o in options.into_iter().filter(|o| has_system || *o != AccentSource::System) {
                        let selected = std::mem::discriminant(&o) == std::mem::discriminant(&current);
                        if option_row(ui, o.label(), selected).clicked() {
                            pick = (!selected).then_some(o);
                            ui.close();
                        }
                    }
                });
                // Picking the file opens it, with a starter one written if there's none yet.
                let mut edit = pick == Some(AccentSource::File);
                if let Some(p) = pick {
                    if p == AccentSource::File
                        && let Err(e) = theme::ensure_theme_file(&app.theme_file(), app.base_accent())
                    {
                        log::warn!("theme file: couldn't write {}: {e}", app.theme_file().display());
                    }
                    app.accent_source = p;
                }
                if app.accent_source == AccentSource::File {
                    ui.add_space(8.0);
                    edit |= pill(ui, tr!("settings-edit-file"), None, false).clicked();
                }
                if edit {
                    let file = app.theme_file();
                    if let Err(e) = theme::ensure_theme_file(&file, app.base_accent()) {
                        log::warn!("theme file: couldn't write {}: {e}", file.display());
                    }
                    theme::open_in_editor(&file);
                }
                if let AccentSource::Custom(c) = &mut app.accent_source {
                    ui.add_space(8.0);
                    super::colorpick::button(ui, c, tr!("settings-custom-accent-colour"));
                }
            });
        }
        divider(ui);
        setting_row_wide(ui, tr!("settings-accent-swatches"), Some(tr!("settings-accent-swatches-desc")), 330.0, |ui| accent_swatches(app, ui));
        divider(ui);
        setting_row(ui, tr!("settings-accent-coloured-controls"), Some(tr!("settings-accent-coloured-controls-desc")), |ui| {
            toggle(ui, &mut app.accent_controls, tr!("settings-accent-coloured-controls"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-always-show-seek-knob"), Some(tr!("settings-always-show-seek-knob-desc")), |ui| {
            toggle(ui, &mut app.seek_knob_always, tr!("settings-always-show-seek-knob"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-dim-bright-covers"), Some(tr!("settings-dim-bright-covers-desc")), |ui| {
            toggle(ui, &mut app.dim_bright, tr!("settings-dim-bright-covers"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-font"), Some(tr!("settings-font-desc")), |ui| {
            if let Some(name) = font_picker(ui) {
                theme::set_font_choice(&name);
                // Applied again next frame. Not None: that's the first frame, which adds a texture loader.
                app.chrome_applied = Some(String::new());
            }
        });
        divider(ui);
        settings_zoom(ui);
    });
}

/// Settings › Glass & motion: the glass, the background, and what moves.
fn settings_effects(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-glass"), None, None, |ui| {
        setting_row(ui, tr!("settings-frosted-glass"), Some(tr!("settings-frosted-glass-desc")), |ui| {
            toggle(ui, &mut app.glass_on, tr!("settings-frosted-glass"));
        });
        if app.glass_on {
            divider(ui);
            setting_row(ui, tr!("settings-glass-level"), Some(tr!("settings-glass-level-desc")), |ui| {
                glass_slider(ui, &mut app.glass_level, tr!("settings-glass-clear-end"), tr!("settings-glass-tinted-end"), tr!("settings-glass-level"));
            });
            divider(ui);
            setting_row(ui, tr!("settings-glass-bend"), Some(tr!("settings-glass-bend-desc")), |ui| {
                glass_slider(ui, &mut app.glass_bend, tr!("settings-glass-less"), tr!("settings-glass-more"), tr!("settings-glass-bend"));
            });
            divider(ui);
            setting_row(ui, tr!("settings-glass-rim"), Some(tr!("settings-glass-rim-desc")), |ui| {
                toggle(ui, &mut app.glass_rim, tr!("settings-glass-rim"));
            });
        }
    });
    settings_section(ui, tr!("settings-background"), None, None, |ui| {
        setting_row(ui, tr!("settings-animated-background"), Some(tr!("settings-animated-background-desc")), |ui| {
            toggle(ui, &mut app.anim_bg, tr!("settings-animated-background"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-background-speed"), Some(tr!("settings-background-speed-desc")), |ui| {
            percent_stepper(ui, &mut app.bg_speed, super::shell::BG_SPEED, tr!("settings-faster"), tr!("settings-slower"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-background-brightness"), Some(tr!("settings-background-brightness-desc")), |ui| {
            percent_stepper(ui, &mut app.bg_brightness, super::shell::BG_BRIGHTNESS, tr!("settings-brighter"), tr!("settings-darker"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-flat-background"), Some(tr!("settings-flat-background-desc")), |ui| {
            toggle(ui, &mut app.flat_bg, tr!("settings-flat-background"));
            // Next to the toggle. Only a pick is kept, so the theme's colour follows light and dark.
            if app.flat_bg {
                ui.add_space(8.0);
                let was = super::shell::base_color(app);
                let mut c = was;
                super::colorpick::button(ui, &mut c, tr!("settings-flat-background-colour"));
                if c != was {
                    app.flat_color = Some(c);
                }
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-pulse-with-the-music"), Some(tr!("settings-pulse-with-the-music-desc")), |ui| {
            toggle(ui, &mut app.reactive_bg, tr!("settings-pulse-with-the-music"));
        });
    });
    settings_section(ui, tr!("settings-motion"), None, None, |ui| {
        setting_row(ui, tr!("settings-reduce-motion"), Some(tr!("settings-reduce-motion-desc")), |ui| {
            if toggle(ui, &mut app.reduce_motion, tr!("settings-reduce-motion")).changed() {
                theme::set_reduce_motion(app.reduce_motion);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-visualizer"), Some(tr!("settings-visualizer-desc")), |ui| {
            if toggle(ui, &mut app.visualizer, tr!("settings-visualizer")).changed() {
                app.audio.set_spectrum(app.visualizer);
            }
        });
    });
}

/// Settings › Appearance › Zoom: the size of everything, as Ctrl + plus / minus sets it.
fn settings_zoom(ui: &mut Ui) {
    const STEPS: [f32; 9] = [0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
    let pct = |z: f32| format!("{}%", (z * 100.0).round() as i32);
    let zoom = ui.ctx().zoom_factor();
    let mut pick = None;
    let zoom_desc = if cfg!(target_os = "macos") { tr!("settings-zoom-desc-macos") } else { tr!("settings-zoom-desc") };
    setting_row(ui, tr!("settings-zoom"), Some(zoom_desc), |ui| {
        let btn = dropdown_button(ui, &pct(zoom), 120.0, tr!("settings-zoom"));
        widgets::menu_popup(&btn).show(|ui| {
            widgets::menu_body(ui, 120.0);
            for z in STEPS {
                if option_row(ui, &pct(z), (z - zoom).abs() < 0.005).clicked() {
                    pick = Some(z);
                    ui.close();
                }
            }
        });
    });
    if let Some(z) = pick {
        ui.ctx().set_zoom_factor(z);
    }
}

/// Settings › General › Language: the app's own text. It changes from the next start.
fn settings_language(app: &mut App, ui: &mut Ui) {
    use crate::i18n;
    let system = tr!("settings-language-system", language = i18n::name(i18n::resolve(None)));
    settings_section(ui, tr!("settings-language"), None, None, |ui| {
        setting_row(ui, tr!("settings-language"), Some(tr!("settings-language-desc")), |ui| {
            let current = app.language.as_deref().map_or_else(|| system.clone(), i18n::name);
            if let Some(pick) = language_picker(ui, &current, tr!("settings-language"), app.language.as_deref(), Some(&system), |lang| lang.locale) {
                app.language = pick.map(str::to_owned);
            }
        });
        if i18n::resolve(app.language.as_deref()) != i18n::current() {
            divider(ui);
            let mut restart = false;
            setting_row(ui, tr!("settings-restart-to-apply"), Some(tr!("settings-language-restart-desc")), |ui| {
                restart = pill(ui, tr!("settings-restart-now"), None, true).clicked();
            });
            if restart {
                app.restart(ui.ctx());
            }
        }
    });
}

/// Both settings use identical language rows. Interface language also offers the system default.
fn language_picker(
    ui: &mut Ui,
    current: &str,
    label: &str,
    selected: Option<&str>,
    system: Option<&str>,
    code: impl Fn(&crate::i18n::Language) -> &'static str,
) -> Option<Option<&'static str>> {
    let button = dropdown_button(ui, current, 210.0, label);
    let mut pick = None;
    widgets::menu_popup(&button).show(|ui| {
        widgets::menu_body(ui, 260.0);
        dropdown_list(ui, 320.0, |ui| {
            if let Some(system) = system
                && option_row(ui, system, selected.is_none()).clicked()
            {
                pick = Some(None);
                ui.close();
            }
            for language in crate::i18n::LANGUAGES {
                let code = code(language);
                let checked = selected == Some(code);
                let row = option_row(ui, &crate::i18n::name(language.locale), checked);
                if checked && button.clicked() {
                    row.scroll_to_me(Some(egui::Align::Center));
                }
                if row.clicked() {
                    pick = Some(Some(code));
                    ui.close();
                }
            }
        });
    });
    pick
}

/// Settings › General › Song info: the language and country YouTube Music answers in,
/// for titles, names and shelves. Applies at once.
fn settings_song_info(app: &mut App, ui: &mut Ui) {
    use crate::locale::{self, COUNTRIES, LANGUAGES};
    let mut pick = app.locale;
    settings_section(ui, tr!("settings-song-info"), None, None, |ui| {
        setting_row(ui, tr!("settings-song-info-language"), Some(tr!("settings-song-info-language-desc")), |ui| {
            let current = locale::language(pick.hl).map_or_else(|| pick.hl.to_owned(), locale::language_label);
            let btn = dropdown_button(ui, &current, 210.0, tr!("settings-song-info-language"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 260.0);
                dropdown_list(ui, 320.0, |ui| {
                    for l in LANGUAGES {
                        if option_row(ui, &locale::language_label(l), l.0 == pick.hl).clicked() {
                            pick.hl = l.0;
                            ui.close();
                        }
                    }
                });
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-song-info-country"), Some(tr!("settings-song-info-country-desc")), |ui| {
            let current = crate::i18n::country_name(pick.gl);
            let btn = dropdown_button(ui, &current, 210.0, tr!("settings-song-info-country"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 260.0);
                dropdown_list(ui, 320.0, |ui| {
                    for c in COUNTRIES {
                        if option_row(ui, &crate::i18n::country_name(c.0), c.0 == pick.gl).clicked() {
                            pick.gl = c.0;
                            ui.close();
                        }
                    }
                });
            });
        });
    });
    if pick != app.locale {
        app.locale = pick;
        app.set_locale();
    }
}

/// Settings › Window.
fn settings_window(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-window"), None, None, |ui| {
        setting_row(ui, tr!("settings-open-on"), Some(tr!("settings-open-on-desc")), |ui| {
            let current = super::start_page_label(&app.start_page);
            let btn = dropdown_button(ui, &current, 200.0, tr!("settings-open-on"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 200.0);
                for (_, page) in super::START_PAGES {
                    // Podcasts is a Library tab only with Settings › Playback › Show podcasts on.
                    if page == Page::Library(LibTab::Podcasts) && !app.show_podcasts && app.start_page != page {
                        continue;
                    }
                    if option_row(ui, &super::start_page_label(&page), page == app.start_page).clicked() {
                        app.start_page = page;
                        ui.close();
                    }
                }
            });
        });
        divider(ui);
        // Linux tray icons only open their menu on click.
        let how = if cfg!(target_os = "linux") {
            tr!("settings-close-to-tray-desc-linux")
        } else {
            tr!("settings-close-to-tray-desc")
        };
        setting_row(ui, tr!("settings-close-to-tray"), Some(how), |ui| {
            toggle(ui, &mut app.close_to_tray, tr!("settings-close-to-tray"));
        });
        if let Some(e) = &app.tray_error {
            ui.label(RichText::new(e).font(theme::regular(12.5)).color(theme::RED));
            ui.add_space(8.0);
        }
        if crate::notify::SUPPORTED {
            divider(ui);
            let ok = crate::notify::available();
            let desc = if ok {
                tr!("settings-song-notifications-desc")
            } else if cfg!(target_os = "macos") {
                tr!("settings-song-notifications-unavailable-macos")
            } else {
                tr!("settings-song-notifications-unavailable")
            };
            ui.add_enabled_ui(ok, |ui| {
                setting_row(ui, tr!("settings-song-notifications"), Some(desc), |ui| {
                    toggle(ui, &mut app.song_notifications, tr!("settings-song-notifications"));
                });
            });
        }
        // A Wayland window can only be minimized, and can't bring itself back: from the
        // next start the app opens an X11 window instead while this is on.
        if app.close_to_tray && crate::wayland_window() {
            divider(ui);
            let mut restart = false;
            setting_row(ui, tr!("settings-restart-to-apply"), Some(tr!("settings-close-to-tray-restart-desc")), |ui| {
                restart = pill(ui, tr!("settings-restart-now"), None, true).clicked();
            });
            if restart {
                app.restart(ui.ctx());
            }
        }
        divider(ui);
        if cfg!(target_os = "linux") {
            use super::titlebar::Choice;
            let dir = app.backend.data_dir().to_owned();
            let saved = Choice::load(&dir);
            setting_row(ui, tr!("settings-title-bar"), Some(tr!("settings-title-bar-desc")), |ui| {
                let btn = dropdown_button(ui, saved.label(), 120.0, tr!("settings-title-bar"));
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 120.0);
                    for c in Choice::ALL {
                        if option_row(ui, c.label(), c == saved).clicked() {
                            if let Err(e) = c.save(&dir) {
                                log::warn!("title bar: couldn't save the setting: {e}");
                            }
                            ui.close();
                        }
                    }
                });
            });
            divider(ui);
            if saved.own_here() != super::titlebar::custom() && std::env::var_os("YTM_NATIVE_TITLEBAR").is_none() {
                let mut restart = false;
                setting_row(ui, tr!("settings-restart-to-apply"), Some(tr!("settings-title-bar-restart-desc")), |ui| {
                    restart = pill(ui, tr!("settings-restart-now"), None, true).clicked();
                });
                if restart {
                    app.restart(ui.ctx());
                }
                divider(ui);
            }
        }
        setting_row(ui, tr!("settings-collapse-sidebar"), Some(tr!("settings-collapse-sidebar-desc")), |ui| {
            // What shows: a theme that starts as a rail turns the setting around.
            let mut collapsed = super::shell::is_rail(app);
            if toggle(ui, &mut collapsed, tr!("settings-collapse-sidebar")).changed() {
                app.sidebar_collapsed = !app.sidebar_collapsed;
            }
        });
        divider(ui);
        // Which graphics processor draws the window; Windows' own per-app preference
        // carries it out, so it applies from the next start.
        use crate::renderer::Graphics;
        let graphics_name = |g: Graphics| match g {
            Graphics::Auto => tr!("settings-graphics-auto"),
            Graphics::Integrated => tr!("settings-graphics-integrated"),
            Graphics::Dedicated => tr!("settings-graphics-dedicated"),
            Graphics::Vulkan => if cfg!(target_os = "macos") { tr!("settings-graphics-metal") } else { tr!("settings-graphics-vulkan") },
        };
        let now = crate::renderer::adapter().unwrap_or("-");
        let desc = if cfg!(target_os = "macos") {
            tr!("settings-graphics-desc-macos", adapter = now)
        } else {
            tr!("settings-graphics-desc", adapter = now)
        };
        let options: &[Graphics] = if cfg!(target_os = "macos") {
            &[Graphics::Auto, Graphics::Vulkan]
        } else {
            &Graphics::ALL
        };
        setting_row(ui, tr!("settings-graphics"), Some(&desc), |ui| {
            let btn = dropdown_button(ui, graphics_name(app.graphics), 190.0, tr!("settings-graphics"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 220.0);
                for &g in options {
                    if option_row(ui, graphics_name(g), g == app.graphics).clicked() {
                        app.graphics = g;
                        if let Err(e) = crate::renderer::set_mode(app.backend.data_dir(), g) {
                            log::warn!("renderer: couldn't save the setting: {e}");
                        }
                        ui.close();
                    }
                }
            });
        });
        if app.graphics != crate::renderer::active_mode() {
        divider(ui);
            let mut restart = false;
            setting_row(ui, tr!("settings-restart-to-apply"), Some(tr!("settings-renderer-restart-desc")), |ui| {
                restart = pill(ui, tr!("settings-restart-now"), None, true).clicked();
            });
            if restart {
                app.restart(ui.ctx());
            }
        }
        // Where the app draws the title bar itself: Windows, and Linux where it's asked to.
        if super::titlebar::custom() {
            divider(ui);
            setting_row(ui, tr!("settings-classic-title-bar"), Some(tr!("settings-classic-title-bar-desc")), |ui| {
                toggle(ui, &mut app.classic_titlebar, tr!("settings-classic-title-bar"));
            });
        }
    });
}

/// Settings › Mini player.
fn settings_mini(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-mini-player"), None, None, |ui| {
        setting_row(ui, tr!("settings-keep-on-top"), Some(tr!("settings-keep-on-top-desc")), |ui| {
            let mut on = app.mini.pinned;
            if toggle(ui, &mut on, tr!("settings-keep-on-top")).changed() {
                app.mini.set_pinned(ui.ctx(), on);
            }
        });
        // winit can't keep a Wayland window above others; an X11 one (XWayland) can.
        if crate::wayland_session() {
            divider(ui);
            setting_row(ui, tr!("settings-keep-on-top-wayland"), Some(tr!("settings-keep-on-top-wayland-desc")), |ui| {
                toggle(ui, &mut app.mini_x11, tr!("settings-keep-on-top-wayland"));
            });
            // The window type follows from the next start (Close to tray's row covers it on).
            if app.mini_x11 == crate::wayland_window() && !app.close_to_tray {
                divider(ui);
                let mut restart = false;
                setting_row(ui, tr!("settings-restart-to-apply"), Some(tr!("settings-keep-on-top-wayland-restart-desc")), |ui| {
                    restart = pill(ui, tr!("settings-restart-now"), None, true).clicked();
                });
                if restart {
                    app.restart(ui.ctx());
                }
            }
        }
    });
}

/// Settings › App icon.
fn settings_app_icon(app: &mut App, ui: &mut Ui) {
    let (what, more) = if cfg!(target_os = "macos") {
        (tr!("settings-app-icon-note-macos"), "")
    } else if cfg!(target_os = "linux") {
        (tr!("settings-app-icon-note-linux"), "")
    } else {
        (tr!("settings-app-icon-note"), " A pinned taskbar icon can take a moment to catch up.")
    };
    settings_section(ui, tr!("settings-app-icon"), Some(crate::appicon::get(app.app_icon).name), Some(&format!("{what}.{more}")), |ui| {
        if filter_show(ui, what) {
            ui.add_space(14.0);
            app_icons(app, ui);
            ui.add_space(14.0);
        }
        divider(ui);
        let preview_desc = if cfg!(target_os = "macos") { tr!("settings-preview-desc-macos") } else { tr!("settings-preview-desc") };
        setting_row(ui, tr!("settings-preview"), Some(preview_desc), |ui| {
            icon_preview(ui, crate::appicon::get(app.app_icon));
        });
        divider(ui);
        app_name_rows(app, ui);
    });
}

fn app_name_rows(app: &mut App, ui: &mut Ui) {
    let active = crate::appname::current();
    let mode_id = egui::Id::unique("app-name-custom-mode");
    let draft_id = egui::Id::unique("app-name-draft");
    let is_preset = crate::appname::PRESETS.contains(&active.as_str());
    let custom_open = ui.ctx().data(|d| d.get_temp::<bool>(mode_id)).unwrap_or(!is_preset);
    let shown = if custom_open { tr!("settings-app-name-custom") } else { active.as_str() };
    setting_row(ui, tr!("settings-app-name"), Some(tr!("settings-app-name-desc")), |ui| {
        let btn = dropdown_button(ui, shown, 160.0, tr!("settings-app-name"));
        widgets::menu_popup(&btn).show(|ui| {
            widgets::menu_body(ui, 160.0);
            for &preset in crate::appname::PRESETS {
                if option_row(ui, preset, !custom_open && active == preset).clicked() {
                    ui.ctx().data_mut(|d| d.insert_temp(mode_id, false));
                    app.set_app_name(ui.ctx(), preset);
                    ui.close();
                }
            }
            if option_row(ui, tr!("settings-app-name-custom"), custom_open).clicked() {
                ui.ctx().data_mut(|d| {
                    d.insert_temp(mode_id, true);
                    if d.get_temp::<String>(draft_id).is_none_or(|s| s.is_empty()) {
                        d.insert_temp(draft_id, active.clone());
                    }
                });
                ui.close();
            }
        });
    });
    if custom_open {
        let mut draft: String = ui.ctx().data(|d| d.get_temp::<String>(draft_id)).unwrap_or_else(|| active.clone());
        let trimmed = draft.trim().to_owned();
        let ready = !trimmed.is_empty() && trimmed != active;
        let resp = super::text_field(ui, tr!("settings-app-name"), &mut draft, false, tr!("settings-app-name-hint"));
        let mut save = !trimmed.is_empty() && resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            save |= pill(ui, tr!("settings-save"), None, ready).clicked() && !trimmed.is_empty();
        });
        ui.add_space(4.0);
        if save {
            app.set_app_name(ui.ctx(), &trimmed);
            draft = trimmed.clone();
            if crate::appname::PRESETS.contains(&trimmed.as_str()) {
                ui.ctx().data_mut(|d| d.insert_temp(mode_id, false));
            }
        }
        ui.ctx().data_mut(|d| d.insert_temp(draft_id, draft));
    }
}

/// Settings › Connections, above Discord's sections (`presence::settings`).
fn settings_connections(app: &mut App, ui: &mut Ui) {
    let mut remote_enabled = app.remote_enabled;
    settings_section(ui, tr!("settings-connections"), None, None, |ui| {
        setting_row(ui, tr!("settings-stream-deck"), Some(tr!("settings-stream-deck-desc")), |ui| {
            toggle(ui, &mut remote_enabled, tr!("settings-stream-deck"));
        });
        divider(ui);
        let busy = app.lastfm_busy.load(Ordering::Relaxed);
        let desc = match &app.lastfm_user {
            Some(name) => tr!("settings-lastfm-connected", name = name.as_str()),
            None if busy => tr!("settings-lastfm-allow").to_owned(),
            None => tr!("settings-lastfm-desc").to_owned(),
        };
        let (mut connect, mut disconnect) = (false, false);
        setting_row(ui, "Last.fm", Some(&desc), |ui| {
            if app.lastfm_user.is_some() {
                disconnect = pill(ui, tr!("settings-disconnect"), None, false).clicked();
            } else if busy {
                widgets::loader(ui);
            } else {
                connect = pill(ui, tr!("settings-connect"), None, false).clicked();
            }
        });
        if connect {
            app.lastfm_sign_in();
        }
        if disconnect {
            app.lastfm_sign_out();
        }
        divider(ui);
        let busy = app.listenbrainz_busy.load(Ordering::Relaxed);
        let desc = match &app.listenbrainz_user {
            Some(name) => tr!("settings-listenbrainz-connected", name = name.as_str()),
            None => tr!("settings-listenbrainz-desc").to_owned(),
        };
        let (mut connect, mut disconnect) = (false, false);
        let typed = !app.listenbrainz_token.trim().is_empty();
        setting_row(ui, "ListenBrainz", Some(&desc), |ui| {
            if app.listenbrainz_user.is_some() {
                disconnect = pill(ui, tr!("settings-disconnect"), None, false).clicked();
            } else if busy {
                widgets::loader(ui);
            } else {
                connect = pill(ui, tr!("settings-connect"), None, typed).clicked() && typed;
            }
        });
        // Shown with its row in a search.
        if app.listenbrainz_user.is_none() && filter_hit(&format!("ListenBrainz {desc}")) {
            let resp = super::text_field(ui, tr!("settings-user-token"), &mut app.listenbrainz_token, false, tr!("settings-listenbrainz-token-hint"));
            connect |= typed && !busy && resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.horizontal(|ui| {
                ui.hyperlink_to(widgets::ui_text(tr!("settings-listenbrainz-token-link"), theme::regular(12.5), if theme::light() { Color32::from_rgb(0, 102, 204) } else { Color32::from_rgb(62, 166, 255) }), "https://listenbrainz.org/settings/");
            });
            ui.add_space(12.0);
        }
        if connect {
            app.listenbrainz_connect();
        }
        if disconnect {
            app.listenbrainz_sign_out();
        }
    });
    app.remote_enabled = remote_enabled;
}

/// Animated covers need the listener's own Apple Music developer token (a MusicKit JWT from
/// their Apple Developer account), kept in the credential store. Nothing is taken from Apple's
/// web player.
fn canvas_token_rows(app: &mut App, ui: &mut Ui) {
    let dir = app.backend.data_dir().to_owned();
    let (has_id, typed_id, error_id) = (egui::Id::NULL.with("canvas-has"), egui::Id::NULL.with("canvas-typed"), egui::Id::NULL.with("canvas-error"));
    // Read from the store once, not every frame.
    let has = match ui.ctx().data(|d| d.get_temp::<bool>(has_id)) {
        Some(h) => h,
        None => {
            let h = crate::canvas::has_token(&dir);
            ui.ctx().data_mut(|d| d.insert_temp(has_id, h));
            h
        }
    };
    let mut typed: String = ui.ctx().data(|d| d.get_temp::<String>(typed_id)).unwrap_or_default();
    let error: Option<String> = ui.ctx().data(|d| d.get_temp::<String>(error_id)).filter(|e| !e.is_empty());
    let desc = match (&error, has) {
        (Some(e), _) => e.clone(),
        (None, true) => tr!("settings-canvas-token-saved").to_owned(),
        (None, false) => if cfg!(target_os = "macos") { tr!("settings-canvas-token-desc-macos") } else { tr!("settings-canvas-token-desc") }.to_owned(),
    };
    let (mut save, mut clear) = (false, false);
    let ready = !typed.trim().is_empty();
    setting_row(ui, tr!("settings-canvas-token"), Some(&desc), |ui| {
        if has {
            clear = pill(ui, tr!("settings-canvas-token-remove"), None, false).clicked();
        } else {
            save = pill(ui, tr!("settings-canvas-token-save"), None, ready).clicked() && ready;
        }
    });
    if !has {
        let resp = super::text_field(ui, tr!("settings-canvas-token"), &mut typed, false, tr!("settings-canvas-token-hint"));
        save |= ready && resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(12.0);
    }
    if save {
        match crate::canvas::save_token(&dir, &typed) {
            Ok(()) => {
                typed.clear();
                ui.ctx().data_mut(|d| {
                    d.insert_temp(has_id, true);
                    d.insert_temp(error_id, String::new());
                });
            }
            Err(e) => {
                ui.ctx().data_mut(|d| d.insert_temp(error_id, e.to_owned()));
            }
        }
    }
    if clear {
        crate::canvas::clear_token(&dir);
        ui.ctx().data_mut(|d| d.insert_temp(has_id, false));
    }
    ui.ctx().data_mut(|d| d.insert_temp(typed_id, typed));
}

/// Settings › Updates.
fn settings_updates(app: &mut App, ui: &mut Ui) {
    let state = app.updater.as_ref().map(|u| u.state());
    let installed = super::updatable();
    let (mut check, mut restart, mut channel) = (false, false, None);
    settings_section(ui, tr!("settings-updates"), None, None, |ui| {
        use crate::update::State;
        let status = if !installed {
            tr!("settings-updates-dev-build").to_owned()
        } else {
            match &state {
                Some(State::Checking) => tr!("settings-checking-for-updates").to_owned(),
                Some(State::UpToDate) => tr!("settings-up-to-date", version = crate::update::current_version()),
                Some(State::Downloading { version, percent }) => tr!("settings-update-downloading", version = version.as_str(), percent = *percent),
                Some(State::Ready { version, .. }) => tr!("settings-update-ready", version = version.as_str()),
                Some(State::Available { version, .. }) => tr!("settings-update-available", version = version.as_str(), step = crate::update::package_step()),
                Some(State::RateLimited { until }) => {
                    let secs = until.saturating_duration_since(std::time::Instant::now()).as_secs();
                    tr!("settings-update-rate-limited", minutes = secs.div_ceil(60).max(1))
                }
                Some(State::Failed(e)) => tr!("settings-update-failed", error = e.to_string()),
                _ => tr!("settings-version", version = crate::update::current_version()),
            }
        };
        let auto_desc = if crate::update::packaged() {
            tr!("settings-automatic-updates-desc-packaged")
        } else {
            tr!("settings-automatic-updates-desc")
        };
        setting_row(ui, tr!("settings-automatic-updates"), Some(auto_desc), |ui| {
            ui.add_enabled_ui(installed, |ui| toggle(ui, &mut app.auto_update, tr!("settings-automatic-updates")));
        });
        divider(ui);
        // A Flatpak gets whichever version Flatpak gives it: there's no channel to pick.
        if !crate::update::flatpak() {
            let desc = tr!("extra-channel-release-desc");
            setting_row(ui, tr!("settings-update-channel"), Some(desc), |ui| {
                ui.add_enabled_ui(installed, |ui| {
                    let btn = dropdown_button(ui, if app.update_nightly { tr!("settings-nightly") } else { tr!("settings-stable") }, 140.0, tr!("settings-update-channel"));
                    widgets::menu_popup(&btn).show(|ui| {
                        widgets::menu_body(ui, 140.0);
                        for (label, nightly) in [(tr!("settings-stable"), false), (tr!("settings-nightly"), true)] {
                            if option_row(ui, label, nightly == app.update_nightly).clicked() {
                                channel = Some(nightly);
                                ui.close();
                            }
                        }
                    });
                });
            });
            divider(ui);
        }
        setting_row(ui, tr!("settings-status"), Some(&status), |ui| {
            if !installed {
                return;
            }
            match &state {
                Some(State::Ready { .. }) => restart = pill(ui, tr!("settings-restart-to-update"), Some(icon::SPARKLES), true).clicked(),
                // A Flatpak has nothing to download: Flatpak updates it.
                Some(State::Available { url, .. }) if !crate::update::flatpak() => {
                    if pill(ui, tr!("settings-download"), Some(icon::SPARKLES), true).clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                    }
                }
                Some(State::Checking | State::Downloading { .. }) => {
                    widgets::loader(ui);
                }
                _ => check = pill(ui, tr!("settings-check-now"), None, false).clicked(),
            }
        });
        // The other kind of Linux install, still there beside this one.
        if let Some((kind, cmd)) = crate::update::other_copy() {
            divider(ui);
            setting_row(ui, tr!("settings-another-copy"), Some(&tr!("settings-another-copy-desc", kind = kind.to_string(), cmd = cmd.to_string())), |_| {});
        }
        // Release notes for the version that's ready, else the one running.
        let (notes_v, ready) = match &state {
            Some(State::Ready { version, .. } | State::Available { version, .. }) => (version.clone(), true),
            _ => (crate::update::current_version(), false),
        };
        if let Some(md) = app.updater.as_ref().and_then(|u| u.notes(&notes_v)).filter(|_| !filtering()) {
            divider(ui);
            let id = egui::Id::unique(("whats-new-open", &notes_v));
            let mut open = ui.data(|d| d.get_temp(id)).unwrap_or(ready);
            ui.add_space(12.0);
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
            let resp = widgets::named(resp, tr!("settings-whats-new")).on_hover_cursor(egui::CursorIcon::PointingHand);
            widgets::icon_at(ui, pos2(rect.left() + 8.0, rect.center().y), if open { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT }, 16.0, theme::text());
            ui.painter().text(pos2(rect.left() + 24.0, rect.center().y), Align2::LEFT_CENTER, tr!("settings-whats-new-in", version = notes_v.to_string()), theme::semibold(14.0), theme::text());
            if resp.clicked() {
                open = !open;
                ui.data_mut(|d| d.insert_temp(id, open));
            }
            if open {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.vertical(|ui| {
                        crate::ui::notes::show(ui, &crate::ui::notes::parse(&md), 13.5);
                        ui.add_space(6.0);
                        crate::ui::notes::github_link(ui);
                    });
                });
            }
            ui.add_space(12.0);
        }
    });
    if let Some(nightly) = channel {
        app.set_update_nightly(nightly);
    }
    if check && let Some(u) = &app.updater {
        u.check();
    }
    if restart {
        app.restart_to_update(ui.ctx());
    }
}

/// Settings › Keyboard shortcuts.
fn settings_shortcuts(ui: &mut Ui) {
    settings_section(ui, tr!("settings-keyboard-shortcuts"), None, None, |ui| {
        let mod_key = if cfg!(target_os = "macos") { tr!("settings-cmd") } else { tr!("settings-ctrl") };
        let alt_key = if cfg!(target_os = "macos") { tr!("settings-option") } else { tr!("settings-alt") };
        let refresh_key = if cfg!(target_os = "macos") { tr!("settings-cmd-r") } else { tr!("settings-f5-ctrl-r") };
        let keys: &[(&str, &[&str])] = &[
            (tr!("settings-play-pause"), &[tr!("settings-space")]),
            (tr!("settings-next-previous-song"), &[mod_key, "→ / ←"]),
            (tr!("settings-volume-up-down"), &[mod_key, "↑ / ↓"]),
            (tr!("settings-shortcut-seek"), &["← / →"]),
            (tr!("settings-shortcut-command-palette"), &[mod_key, "K"]),
            (tr!("settings-search"), &[mod_key, "F"]),
            (tr!("settings-shortcut-find-in-list"), &[mod_key, tr!("settings-shift"), "F"]),
            (tr!("settings-lyrics-and-now-playing"), &["L"]),
            (tr!("settings-shortcut-full-screen"), &["F / F11"]),
            (tr!("settings-shortcut-video-fill"), &["Z"]),
            (tr!("settings-mini-player-on-off"), &[mod_key, "M"]),
            (tr!("settings-back-forward"), &[alt_key, "← / →"]),
            (tr!("settings-shortcut-back-forward-mouse"), &[tr!("settings-side-buttons")]),
            (tr!("settings-refresh-the-page"), &[refresh_key]),
            (tr!("settings-zoom-in-out"), &[mod_key, "+ / −"]),
            (tr!("settings-shortcut-zoom-reset"), &[mod_key, "0"]),
            (tr!("settings-shortcut-leave"), &[tr!("settings-esc")]),
        ];
        for (i, (what, combo)) in keys.iter().enumerate() {
            if !filter_show(ui, &format!("{what} {}", combo.join(" "))) {
                continue;
            }
            if i > 0 {
                divider(ui);
            }
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
            ui.painter().text(pos2(rect.left(), rect.center().y), Align2::LEFT_CENTER, *what, theme::regular(14.0), theme::text());
            let mut x = rect.right();
            for (j, k) in combo.iter().enumerate().rev() {
                x = keycap(ui, pos2(x, rect.center().y), k) - 6.0;
                if j > 0 {
                    let plus = ui.painter().text(pos2(x, rect.center().y), Align2::RIGHT_CENTER, "+", theme::regular(13.0), theme::text_dim());
                    x = plus.left() - 6.0;
                }
            }
        }
    });
}

/// Settings › About.
fn settings_about(ui: &mut Ui) {
    settings_section(ui, tr!("settings-about"), None, None, |ui| {
        setting_row(ui, &format!("Rustle {}", crate::update::build_version()), Some(tr!("settings-about-tagline")), |_| {});
        for (title, desc) in [
            (tr!("settings-credits"), tr!("settings-about-credits")),
            (tr!("settings-lyrics"), tr!("settings-about-lyrics-sources")),
            (tr!("settings-background"), tr!("settings-about-background-credit")),
            (tr!("settings-fonts-and-icons"), tr!("settings-about-fonts-credit")),
        ] {
            divider(ui);
            setting_row(ui, title, Some(desc), |_| {});
        }
    });
}

/// The last thing on the page: the app icon and its name.
fn settings_sign_off(app: &mut App, ui: &mut Ui) {
    ui.add_space(40.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), Sense::hover());
    icon_at(ui, crate::appicon::get(app.app_icon), Rect::from_center_size(pos2(rect.center().x, rect.top() + 22.0), vec2(44.0, 44.0)));
    ui.painter().text(pos2(rect.center().x, rect.top() + 58.0), Align2::CENTER_CENTER, crate::appname::current(), theme::bold(17.0), theme::text());
}

/// Settings › Network: the stream fallback, proxy, and connection test.
fn network(app: &mut App, ui: &mut Ui) {
    use crate::proxy::{self, Setting};
    const HIGHLIGHT_SECS: f64 = 3.0;
    let label = tr!("settings-backup-stream");
    setting_row(ui, label, Some(tr!("settings-backup-stream-desc")), |ui| {
        let response = toggle(ui, &mut app.backup_stream, label);
        let now = ui.input(|input| input.time);
        if std::mem::take(&mut app.reveal_backup_setting) {
            response.scroll_to_me(Some(egui::Align::Center));
            response.request_focus();
            app.backup_setting_highlight_until = now + HIGHLIGHT_SECS;
        }
        let remaining = app.backup_setting_highlight_until - now;
        if remaining > 0.0 {
            let elapsed = (HIGHLIGHT_SECS - remaining) as f32;
            let pulse = 0.5 + 0.5 * (elapsed * std::f32::consts::TAU).cos();
            let fade = (remaining / 0.25).min(1.0) as f32;
            let color = theme::with_alpha(app.accent_color(), (0.2 + 0.8 * pulse) * fade);
            let stroke = egui::Stroke::new(2.0, color);
            ui.painter().rect_stroke(response.rect.expand(4.0), response.rect.height() / 2.0 + 4.0, stroke, egui::StrokeKind::Outside);
            ui.ctx().request_repaint();
        }
        if response.changed() {
            app.backend.set_backup_stream(app.backup_stream);
        }
    });
    divider(ui);
    let label = tr!("settings-local-network");
    setting_row(ui, label, Some(tr!("settings-local-network-desc")), |ui| {
        if toggle(ui, &mut app.local_network, label).changed() {
            app.set_local_network();
        }
    });
    divider(ui);
    let same = |a: &Setting, b: &Setting| std::mem::discriminant(a) == std::mem::discriminant(b);
    let mut pick = None;
    setting_row(ui, tr!("settings-proxy"), Some(tr!("settings-proxy-desc")), |ui| {
        let btn = dropdown_button(ui, app.proxy_mode.label(), 220.0, tr!("settings-proxy"));
        widgets::menu_popup(&btn).show(|ui| {
            widgets::menu_body(ui, 220.0);
            for s in [Setting::System, Setting::Off, Setting::Custom(String::new())] {
                if option_row(ui, s.label(), same(&s, &app.proxy_mode)).clicked() {
                    pick = Some(s);
                    ui.close();
                }
            }
        });
    });
    if let Some(s) = pick {
        app.proxy_error = None;
        *app.proxy_test.lock().unwrap() = None;
        app.proxy_mode = s.clone();
        // System and Off take effect as picked; a custom address once it's saved.
        if !matches!(s, Setting::Custom(_)) {
            match proxy::save(app.backend.data_dir(), &s) {
                Ok(()) => app.proxy_saved = s,
                Err(e) => app.proxy_error = Some(format!("{e:#}")),
            }
        }
    }
    match &app.proxy_mode {
        Setting::System => {
            divider(ui);
            // Read from the registry: every couple of seconds, not every frame.
            let now = ui.input(|i| i.time);
            let id = egui::Id::unique("windows-proxy-desc");
            let cached = ui.data(|d| d.get_temp::<(f64, String)>(id)).filter(|(at, _)| now - at < 2.0);
            let desc = match cached {
                Some((_, desc)) => desc,
                None => {
                    let desc = match (proxy::system(), cfg!(windows), cfg!(target_os = "macos")) {
                        (Some(p), true, _) => tr!("settings-proxy-windows-uses", proxy = proxy::redact(&p)),
                        (None, true, _) => tr!("settings-proxy-windows-none").to_owned(),
                        (Some(p), false, true) => tr!("settings-proxy-macos-uses", proxy = proxy::redact(&p)),
                        (None, false, true) => tr!("settings-proxy-macos-none").to_owned(),
                        (Some(p), false, false) => tr!("settings-proxy-environment-sets", proxy = proxy::redact(&p)),
                        (None, false, false) => tr!("settings-proxy-environment-none").to_owned(),
                    };
                    ui.data_mut(|d| d.insert_temp(id, (now, desc.clone())));
                    desc
                }
            };
            setting_row(ui, if cfg!(windows) { tr!("settings-windows-proxy") } else { tr!("settings-system-proxy") }, Some(&desc), |_| {});
        }
        Setting::Custom(_) if !filter_hit(tr!("settings-proxy-address")) => {}
        Setting::Custom(_) => {
            divider(ui);
            ui.add_space(12.0);
            super::text_field(ui, tr!("settings-address"), &mut app.proxy_url, false, "http://127.0.0.1:8080 or socks5://user:pass@host:1080");
            ui.add_space(10.0);
            let custom = Setting::Custom(app.proxy_url.trim().to_owned());
            let saved = app.proxy_saved == custom;
            let mut save = false;
            ui.horizontal(|ui| {
                save = pill(ui, if saved { tr!("settings-saved") } else { tr!("settings-save") }, None, !saved).clicked() && !saved;
                ui.add_space(8.0);
                let note = if cfg!(windows) { tr!("settings-proxy-password-note") } else { tr!("settings-proxy-password-note-system") };
                widgets::note(ui, note, theme::regular(12.5), theme::text_dim());
            });
            if save {
                match proxy::save(app.backend.data_dir(), &custom) {
                    Ok(()) => {
                        app.proxy_saved = custom;
                        app.proxy_error = None;
                    }
                    Err(e) => app.proxy_error = Some(format!("{e:#}")),
                }
            }
            ui.add_space(12.0);
        }
        Setting::Off => {}
    }
    if let Some(e) = &app.proxy_error {
        ui.label(RichText::new(e).font(theme::regular(12.5)).color(theme::RED));
        ui.add_space(8.0);
    }
    divider(ui);
    let result = app.proxy_test.lock().unwrap().clone();
    let desc = match &result {
        Some(Some((_, msg))) => msg.clone(),
        Some(None) => tr!("settings-checking").to_owned(),
        None => tr!("settings-proxy-test-desc").to_owned(),
    };
    setting_row(ui, tr!("settings-test-connection"), Some(&desc), |ui| {
        if matches!(result, Some(None)) {
            widgets::loader(ui);
        } else if pill(ui, tr!("settings-test"), None, false).clicked() {
            let s = match &app.proxy_mode {
                Setting::Custom(_) => Setting::Custom(app.proxy_url.trim().to_owned()),
                other => other.clone(),
            };
            let (slot, b) = (app.proxy_test.clone(), app.backend.clone());
            *slot.lock().unwrap() = Some(None);
            app.backend.spawn(async move {
                let out = match proxy::test(&s).await {
                    Ok(t) => (true, tr!("settings-test-working", ms = t.as_millis() as u64)),
                    Err(e) => (false, tr!("settings-test-failed", error = format!("{e:#}"))),
                };
                *slot.lock().unwrap() = Some(Some(out));
                b.wake();
            });
        }
    });
    if app.proxy_saved != *proxy::active() {
        divider(ui);
        let mut restart = false;
        setting_row(ui, tr!("settings-restart-to-apply"), Some(tr!("settings-proxy-restart-desc")), |ui| {
            restart = pill(ui, tr!("settings-restart-now"), None, true).clicked();
        });
        if restart {
            app.restart(ui.ctx());
        }
    }
}

/// The icon picker: a tile per icon in even rows, five across (two when that's too tight).
fn app_icons(app: &mut App, ui: &mut Ui) {
    let gap = 12.0;
    let avail = ui.available_width();
    let cols = if avail + gap >= 8.0 * (92.0 + gap) { 8.0 } else if avail + gap >= 5.0 * (92.0 + gap) { 5.0 } else { 2.0 };
    let w = ((avail + gap) / cols - gap).floor();
    let mut picked = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        ui.horizontal_wrapped(|ui| {
            for v in crate::appicon::ALL {
                if app_icon_tile(ui, v, w, app.app_icon == v.id, app.accent_color()).clicked() {
                    picked = Some(v.id);
                }
            }
        });
    });
    if let Some(id) = picked {
        app.set_app_icon(ui.ctx(), id);
    }
}

fn app_icon_tile(ui: &mut Ui, v: &crate::appicon::Variant, w: f32, selected: bool, accent: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 112.0), Sense::click());
    let resp = named(resp, &tr!("settings-app-icon-named", name = v.name)).on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.2);
    let painter = ui.painter();
    painter.rect_filled(rect, 12.0, theme::glass(0.03 + 0.04 * h).lerp_to_gamma(theme::with_alpha(accent, 0.14), s));
    let ring = theme::glass(0.06).lerp_to_gamma(accent, s);
    painter.rect_stroke(rect, 12.0, egui::Stroke::new(2.0, ring), egui::StrokeKind::Inside);
    icon_at(ui, v, Rect::from_center_size(pos2(rect.center().x, rect.top() + 46.0), Vec2::splat(56.0)));
    // Narrow tiles get a smaller label so "YouTube Music" still fits.
    let font = theme::semibold(if w >= 108.0 { 13.0 } else { 12.0 });
    let label = widgets::galley(ui, v.name, font.clone(), theme::text(), w - 8.0);
    widgets::text_at(ui, pos2(rect.center().x - label.size().x / 2.0, rect.top() + 84.0), v.name, font, theme::text(), w - 8.0);
    resp
}

/// The chosen icon on a dark taskbar, as a running app (24 px) and in the tray (16 px).
fn icon_preview(ui: &mut Ui, v: &crate::appicon::Variant) {
    let (rect, _) = ui.allocate_exact_size(vec2(236.0, 48.0), Sense::hover());
    let rect = Rect::from_min_size(pos2(ui.max_rect().right() - 236.0, rect.top()), rect.size());
    let painter = ui.painter();
    painter.rect(rect, 10.0, Color32::from_rgb(28, 28, 28), egui::Stroke::new(1.0, Color32::from_white_alpha(18)), egui::StrokeKind::Inside);
    let mut x = rect.left() + 12.0;
    for c in [Color32::from_rgb(58, 123, 213), Color32::from_rgb(242, 179, 61)] {
        painter.rect_filled(Rect::from_center_size(pos2(x + 18.0, rect.center().y), Vec2::splat(20.0)), 4.0, c);
        x += 42.0;
    }
    let app = Rect::from_center_size(pos2(x + 20.0, rect.center().y), Vec2::splat(40.0));
    painter.rect_filled(app, 6.0, Color32::from_white_alpha(18));
    icon_at(ui, v, Rect::from_center_size(app.center() - vec2(0.0, 3.0), Vec2::splat(24.0)));
    painter.rect_filled(Rect::from_center_size(pos2(app.center().x, app.bottom() - 5.0), vec2(14.0, 3.0)), 2.0, Color32::from_rgb(108, 180, 255));
    x = app.right() + 10.0;
    painter.vline(x, Rect::from_center_size(rect.center(), vec2(1.0, 24.0)).y_range(), egui::Stroke::new(1.0, Color32::from_white_alpha(30)));
    icon_at(ui, v, Rect::from_center_size(pos2(x + 20.0, rect.center().y), Vec2::splat(16.0)));
    painter.text(pos2(x + 38.0, rect.center().y), Align2::LEFT_CENTER, "9:41 PM", theme::regular(12.0), Color32::from_gray(230));
}

/// Paint `v` into `rect`, from the ICO entry that fits its size in physical pixels.
fn icon_at(ui: &Ui, v: &crate::appicon::Variant, rect: Rect) {
    let px = (rect.width() * ui.ctx().pixels_per_point()).ceil() as u32;
    let png = v.png(px);
    egui::Image::from_bytes(format!("bytes://app-icon/{}-{}.png", v.id, png.len()), png).paint_at(ui, rect);
}

/// The font setting: the theme's own, a bundled face, or one installed on this PC.
/// Returns the new choice ("" for the theme's).
fn font_picker(ui: &mut Ui) -> Option<String> {
    let current = theme::font_choice();
    let btn = dropdown_button(ui, if current.is_empty() { tr!("settings-themes-font") } else { &current }, 220.0, tr!("settings-font"));
    let just_opened = btn.clicked();
    let mut picked = None;
    widgets::menu_popup(&btn).show(|ui| {
        widgets::menu_body(ui, 220.0);
        dropdown_list(ui, 360.0, |ui| {
            let mut row = |ui: &mut Ui, label: &str, value: &str| {
                let on = current.eq_ignore_ascii_case(value);
                let r = option_row(ui, label, on);
                if on && just_opened {
                    r.scroll_to_me(Some(egui::Align::Center));
                }
                if r.clicked() {
                    picked = Some(value.to_owned());
                    ui.close();
                }
            };
            row(ui, tr!("settings-themes-font"), "");
            for name in theme::BUNDLED_FONTS {
                row(ui, name, name);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                widgets::note(ui, tr!("settings-installed-on-this-pc"), theme::semibold(12.0), theme::text_faint());
            });
            ui.add_space(4.0);
            let ctx = ui.ctx().clone();
            match theme::installed_fonts(move || ctx.request_repaint()) {
                Some(fonts) => {
                    for f in fonts {
                        row(ui, &f.name, &f.name);
                    }
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        widgets::note(ui, tr!("settings-looking-for-fonts"), theme::regular(13.0), theme::text_dim());
                    });
                }
            }
        });
    });
    picked.filter(|p| *p != current)
}

/// The output device that follows the system's choice. On Linux that's ALSA's default,
/// which plays through PipeWire or PulseAudio where they run.
fn system_default() -> &'static str {
    if cfg!(windows) { tr!("settings-windows-default") } else { tr!("settings-system-default") }
}

/// A device's name in the list, AirPlay speakers marked as such.
fn device_label(id: &str, name: &str) -> String {
    if id.starts_with(crate::airplay::PREFIX) { tr!("settings-airplay-device", name = name) } else { name.to_owned() }
}

fn output_device_picker(app: &mut App, ui: &mut Ui) {
    // Found on the network in the background, so read afresh each frame.
    let speakers = crate::airplay::speakers();
    let current = match &app.output_device {
        None => system_default().to_owned(),
        Some((id, name)) => match app.output_devices.iter().map(|d| (&d.id, &d.name)).chain(speakers.iter().map(|s| (&s.id, &s.name))).find(|(d, _)| *d == id) {
            Some((_, n)) => device_label(id, n),
            None if app.output_devices.is_empty() => device_label(id, name),
            None => tr!("settings-not-connected", name = device_label(id, name)),
        },
    };
    let btn = dropdown_button(ui, &current, 210.0, tr!("settings-output-device"));
    output_device_menu(app, &btn, widgets::menu_popup(&btn), 340.0, &speakers);
}

/// The output devices to pick from, in `popup` (opened by `btn`): sound cards, then AirPlay
/// speakers with its mark. For Settings › Output device and the player bar's button.
pub(super) fn output_device_menu(app: &mut App, btn: &egui::Response, popup: egui::Popup, width: f32, speakers: &[crate::airplay::Speaker]) {
    // Listed when opened, so a device that just connected shows up. Only then: the player
    // bar draws this every frame, and listing asks the system each time.
    if btn.clicked() {
        app.output_devices = crate::audio::output_devices(app.output_device.as_ref().map(|(id, _)| id.as_str()));
        crate::airplay::discover();
    }
    let mut pick: Option<Option<(String, String)>> = None;
    popup.show(|ui| {
        // Speakers turn up as they answer.
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
        widgets::menu_body(ui, width);
        let mac = app.look().app.nav_item.sections;
        dropdown_list(ui, 320.0, |ui| {
            if mac {
                widgets::menu_heading(ui, tr!("settings-output-device"));
            }
            if option_row(ui, system_default(), app.output_device.is_none()).clicked() {
                pick = Some(None);
                ui.close();
            }
            let cards = app.output_devices.iter().map(|d| (&d.id, &d.name, None));
            let devices = cards.chain(speakers.iter().map(|s| (&s.id, &s.name, Some(theme::icon::AIRPLAY))));
            for (id, name, mark) in devices {
                if option_row_marked(ui, name, mark, app.output_device.as_ref().is_some_and(|(cur, _)| cur == id)).clicked() {
                    pick = Some(Some((id.clone(), name.clone())));
                    ui.close();
                }
            }
            // AirPlay speakers need the network looked over, which Windows' firewall asks
            // about: only once it's asked for. The menu stays open for them to turn up.
            if mac {
            } else if !app.local_network {
                widgets::menu_divider(ui);
                if option_row_marked(ui, tr!("settings-local-network"), Some(theme::icon::AIRPLAY), false).clicked() {
                    app.local_network = true;
                    app.set_local_network();
                }
            } else if speakers.is_empty() {
                widgets::menu_divider(ui);
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
                widgets::icon_at(ui, pos2(r.left() + 20.0, r.center().y), theme::icon::AIRPLAY, 15.0, theme::text_faint());
                widgets::text_at(ui, pos2(r.left() + 38.0, r.center().y - 8.0), tr!("settings-airplay-searching"), theme::regular(13.0), theme::text_faint(), r.width() - 50.0);
            }
        });
    });
    if let Some(pick) = pick {
        app.audio.send(crate::audio::AudioCmd::SetDevice(pick.as_ref().map(|(id, _)| id.clone())));
        app.output_device = pick;
    }
}

/// Settings › Playback › Equalizer.
fn settings_equalizer(app: &mut App, ui: &mut Ui) {
    use crate::audio::eq;
    settings_section(ui, tr!("settings-equalizer"), None, None, |ui| {
        setting_row(ui, tr!("settings-equalizer"), Some(tr!("settings-equalizer-desc")), |ui| {
            if toggle(ui, &mut app.eq_on, tr!("settings-equalizer")).changed() {
                app.set_eq();
            }
        });
        ui.add_enabled_ui(app.eq_on, |ui| {
            divider(ui);
            setting_row(ui, tr!("settings-preset"), None, |ui| {
                let btn = dropdown_button(ui, eq::preset_name(&app.eq_gains).unwrap_or(tr!("settings-custom")), 180.0, tr!("settings-equalizer-preset"));
                let mut pick = None;
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 200.0);
                    dropdown_list(ui, 380.0, |ui| {
                        for (name, gains) in &eq::PRESETS {
                            if option_row(ui, name, app.eq_gains == *gains).clicked() {
                                pick = Some(*gains);
                                ui.close();
                            }
                        }
                    });
                });
                if let Some(g) = pick {
                    app.eq_gains = g;
                    app.set_eq();
                }
            });
            if filter_show(ui, tr!("settings-equalizer-search-words")) {
                divider(ui);
                if eq_bands(ui, &mut app.eq_gains) {
                    app.set_eq();
                }
            }
            divider(ui);
            setting_row(ui, tr!("settings-prevent-clipping"), Some(tr!("settings-prevent-clipping-desc")), |ui| {
                if toggle(ui, &mut app.eq_no_clip, tr!("settings-prevent-clipping")).changed() {
                    app.set_eq();
                }
            });
        });
    });
}

fn settings_tempo(app: &mut App, ui: &mut Ui) {
    let jam = app.jam.active();
    settings_section(ui, tr!("settings-playback-speed"), None, jam.then(tempo_in_jam), |ui| {
        setting_row(ui, tr!("settings-playback-speed"), Some(tr!("settings-playback-speed-desc")), |ui| {
            toggle(ui, &mut app.tempo_on, tr!("settings-playback-speed"));
        });
        ui.add_enabled_ui(app.tempo_on && !jam, |ui| {
            use crate::audio::tempo::{MAX_SPEED, MIN_SPEED};
            divider(ui);
            setting_row_wide(ui, tr!("settings-speed"), None, SLIDER_W, |ui| {
                step_slider(ui, &mut app.speed, (MIN_SPEED, MAX_SPEED, 0.05), Some(1.0), times, tr!("settings-speed"));
            });
            divider(ui);
            setting_row(ui, tr!("settings-keep-pitch"), Some(tr!("settings-keep-pitch-desc")), |ui| {
                toggle(ui, &mut app.keep_pitch, tr!("settings-keep-pitch"));
            });
        });
    });
}

pub(super) fn tempo_in_jam() -> &'static str {
    tr!("settings-playback-speed-jam-note")
}

/// A speed as it's shown: 1×, 1.5×, 1.25×.
pub(super) fn times(v: f32) -> String {
    format!("{}×", (v * 100.0).round() / 100.0)
}

/// The equalizer's bands as vertical sliders, over the curve they make together.
/// Drag or click to set one, or double-click for 0 dB.
/// True if one changed.
pub(super) fn eq_bands(ui: &mut Ui, gains: &mut crate::audio::eq::Gains) -> bool {
    use crate::audio::eq::{BANDS, MAX_DB, response};
    const LABELS: [&str; 10] = ["31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];
    const NAMES: [&str; 10] = ["31 Hz", "62 Hz", "125 Hz", "250 Hz", "500 Hz", "1 kHz", "2 kHz", "4 kHz", "8 kHz", "16 kHz"];
    const GUTTER: f32 = 34.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 210.0), Sense::hover());
    let fade = if ui.is_enabled() { 1.0 } else { 0.45 };
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let p = ui.painter();
    let top = rect.top() + 26.0;
    let bottom = rect.bottom() - 30.0;
    let mid = (top + bottom) / 2.0;
    let y_of = |db: f32| mid - db / MAX_DB * (bottom - top) / 2.0;
    let col_w = (rect.width() - GUTTER) / BANDS.len() as f32;
    let x_of = |i: f32| rect.left() + GUTTER + col_w * (i + 0.5);
    for (db, text) in [(MAX_DB, "+12"), (0.0, "0"), (-MAX_DB, "−12")] {
        p.text(pos2(rect.left(), y_of(db)), Align2::LEFT_CENTER, text, theme::regular(11.5), theme::with_alpha(theme::text_dim(), fade));
    }
    p.line_segment([pos2(x_of(-0.5), mid), pos2(x_of(9.5), mid)], egui::Stroke::new(1.0, theme::glass(0.10 * fade)));
    // Bands are an octave apart, so evenly spaced columns sit on a log frequency axis.
    // The curve can go a little past ±12 between bands; it runs off the top rather than
    // flattening there and hiding it. It's drawn from the first band to the last: past
    // them it only shows the filters' tails, which the sliders don't set.
    let db_at = response(gains);
    let curve: Vec<egui::Pos2> = (0..=180)
        .map(|k| {
            let i = 9.0 * k as f32 / 180.0;
            pos2(x_of(i), y_of(db_at(BANDS[0] * 2f32.powf(i))))
        })
        .collect();
    ui.painter_at(rect).add(egui::Shape::line(curve, egui::Stroke::new(2.0, theme::with_alpha(accent, 0.55 * fade))));
    let mut changed = false;
    for (i, g) in gains.iter_mut().enumerate() {
        let x = x_of(i as f32);
        // Just the track and a knob's reach past its ends, so clicking a label doesn't
        // send the band to the bottom.
        let col = Rect::from_min_max(pos2(x - col_w / 2.0, top - 8.0), pos2(x + col_w / 2.0, bottom + 8.0));
        let mut resp = ui.interact(col, ui.scope_id().with(("eq-band", i)), Sense::click_and_drag());
        let name = NAMES[i];
        let old = *g;
        if resp.double_clicked() {
            *g = 0.0;
        } else if let Some(pos) = resp.interact_pointer_pos()
            && (resp.dragged() || resp.clicked())
        {
            *g = (((mid - pos.y) / ((bottom - top) / 2.0) * MAX_DB * 2.0).round() / 2.0).clamp(-MAX_DB, MAX_DB);
        }
        if *g != old {
            changed = true;
            resp.mark_changed();
        }
        let value = *g;
        resp.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), value as f64, name));
        let resp = resp.on_hover_cursor(egui::CursorIcon::ResizeVertical);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || resp.dragged() || resp.has_focus(), 0.12);
        let track = Rect::from_center_size(pos2(x, mid), vec2(4.0, bottom - top));
        p.rect_filled(track, 2.0, theme::glass(0.15 * fade));
        let knob = pos2(x, y_of(value));
        p.rect_filled(Rect::from_two_pos(pos2(x - 2.0, mid), pos2(x + 2.0, knob.y)), 2.0, theme::with_alpha(accent, fade));
        p.circle_filled(knob + vec2(0.0, 1.0), 7.0 + h, theme::shade(0.25 * fade));
        p.circle_filled(knob, 7.0 + h, theme::with_alpha(Color32::WHITE, fade));
        if h > 0.0 {
            let text = match value {
                0.0 => tr!("settings-0-db").to_owned(),
                v if v > 0.0 => format!("+{v} dB"),
                v => format!("−{} dB", -v),
            };
            p.text(pos2(x, rect.top() + 9.0), Align2::CENTER_CENTER, text, theme::semibold(12.0), theme::with_alpha(theme::text(), h * fade));
        }
        p.text(pos2(x, rect.bottom() - 12.0), Align2::CENTER_CENTER, LABELS[i], theme::regular(12.0), theme::with_alpha(theme::text_dim(), fade));
    }
    changed
}

/// Volume normalization's description: what the levels do, and what it does to the song playing.
fn normalization_desc(app: &App) -> String {
    use crate::audio::Normalize;
    let what = match app.normalize {
        Normalize::Off => return tr!("settings-normalization-off-desc").to_owned(),
        Normalize::Normal => tr!("settings-normalization-normal-desc"),
        Normalize::Quiet => tr!("settings-normalization-quiet-desc"),
    };
    match (app.current().is_some(), super::shell::normalization_note(app)) {
        (true, Some(note)) => format!("{what} This song: {note}."),
        _ => what.to_owned(),
    }
}

/// Settings › Sound: crossfeed, mono and balance.
fn stereo_settings(app: &mut App, ui: &mut Ui) {
    use crate::audio::stereo::Crossfeed;
    let before = app.stereo;
    // Nothing for it to do on mono: it's off (and shown off) until then.
    ui.add_enabled_ui(!app.stereo.mono, |ui| {
        setting_row(ui, tr!("settings-headphone-crossfeed"), Some(tr!("settings-headphone-crossfeed-desc")), |ui| {
            let shown = if app.stereo.mono { Crossfeed::Off } else { app.stereo.crossfeed };
            let btn = dropdown_button(ui, shown.label(), 120.0, tr!("settings-headphone-crossfeed"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 120.0);
                for c in Crossfeed::ALL {
                    if option_row(ui, c.label(), c == app.stereo.crossfeed).clicked() {
                        app.stereo.crossfeed = c;
                        ui.close();
                    }
                }
            });
        });
    });
    divider(ui);
    ui.add_enabled_ui(!app.stereo.mono, |ui| {
        setting_row(ui, tr!("settings-spatial"), Some(tr!("settings-spatial-desc")), |ui| {
            toggle(ui, &mut app.stereo.wide, tr!("settings-spatial"));
        });
    });
    divider(ui);
    setting_row(ui, tr!("settings-mono-audio"), Some(tr!("settings-mono-audio-desc")), |ui| {
        toggle(ui, &mut app.stereo.mono, tr!("settings-mono-audio"));
    });
    divider(ui);
    setting_row_wide(ui, tr!("settings-balance"), Some(tr!("settings-balance-desc")), SLIDER_W, |ui| {
        let mut b = app.stereo.balance as f32;
        let side = |v: f32| match v {
            0.0 => tr!("settings-centre").to_owned(),
            v if v < 0.0 => format!("L {}", -v),
            v => format!("R {v}"),
        };
        if step_slider(ui, &mut b, (-100.0, 100.0, 5.0), Some(0.0), side, tr!("settings-balance")).changed() {
            app.stereo.balance = b as i8;
        }
    });
    if app.stereo != before {
        app.audio.set_stereo(app.stereo);
    }
}

/// A dropdown's closed state: the chosen value and a chevron on a glass pill.
pub(super) fn dropdown_button(ui: &mut Ui, value: &str, width: f32, name: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 36.0), Sense::click());
    let resp = widgets::named(resp, name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || open, 0.12);
    if !widgets::liquid(ui, rect, rect.height() / 2.0, 2, None, h) {
        ui.painter().rect_filled(rect, 10.0, theme::glass(0.08 + 0.05 * h));
    }
    widgets::text_at(ui, pos2(rect.left() + 14.0, rect.center().y - 9.0), value, theme::regular(14.0), theme::text(), rect.width() - 44.0);
    let glyph = if open { theme::icon::CHEVRON_UP } else { theme::icon::CHEVRON_DOWN };
    widgets::icon_at(ui, pos2(rect.right() - 18.0, rect.center().y), glyph, 15.0, theme::lerp_color(theme::text_dim(), theme::text(), h));
    resp
}

/// A dropdown list that scrolls past `max_height`. While it does, rows stop short of a
/// thin scrollbar instead of running under it.
fn dropdown_list(ui: &mut Ui, max_height: f32, add: impl FnOnce(&mut Ui)) {
    let key = ui.scope_id().with("overflows");
    let overflows = ui.data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
    let scroll = &mut ui.spacing_mut().scroll;
    scroll.bar_width = 6.0;
    let gutter = scroll.bar_width + scroll.bar_outer_margin + 2.0;
    let out = egui::ScrollArea::vertical().max_height(max_height).auto_shrink([false, true]).show(ui, |ui| {
        if overflows {
            ui.set_max_width(ui.available_width() - gutter);
        }
        add(ui);
    });
    ui.data_mut(|d| d.insert_temp(key, out.content_size.y > out.inner_rect.height() + 0.5));
}

/// A dropdown option: hover glass, and a check on the chosen one.
pub(super) fn option_row(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    option_row_marked(ui, label, None, selected)
}

/// The compact, leading-check layout used by the player’s macOS-style menu.
pub(super) fn mac_option_row(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    option_row_layout(ui, label, None, selected, true, 25.0)
}

/// An option with an icon before it (an AirPlay speaker's).
fn option_row_marked(ui: &mut Ui, label: &str, mark: Option<char>, selected: bool) -> egui::Response {
    let mac = crate::preset::active().app.nav_item.sections;
    option_row_layout(ui, label, mark, selected, mac, if mac { 28.0 } else { 34.0 })
}

fn option_row_layout(ui: &mut Ui, label: &str, mark: Option<char>, selected: bool, mac: bool, height: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let resp = widgets::named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    let lit = mac && resp.hovered();
    if mac {
        if lit {
            let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
            ui.painter().rect_filled(rect, 6.0, accent);
        }
    } else if h > 0.0 || selected {
        ui.painter().rect_filled(rect, theme::menu_item_radius(), theme::glass(0.05 * selected as u8 as f32 + 0.08 * h));
    }
    let ink = if lit { theme::on_fill(ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED)) } else { theme::text() };
    let font = if mac { theme::regular(13.5) } else if selected { theme::semibold(14.0) } else { theme::regular(14.0) };
    let mut x = rect.left() + if mac { 28.0 } else { 12.0 };
    if let Some(m) = mark {
        widgets::icon_at(ui, pos2(x + 8.0, rect.center().y), m, 15.0, if lit { ink } else { theme::text_dim() });
        x += 26.0;
    }
    widgets::text_at(ui, pos2(x, rect.center().y - 9.0), label, font, ink, rect.right() - if mac { 10.0 } else { 32.0 } - x);
    if selected {
        let at = if mac { rect.left() + 14.0 } else { rect.right() - 16.0 };
        widgets::icon_at(ui, pos2(at, rect.center().y), theme::icon::CHECK, if mac { 12.0 } else { 15.0 }, ink);
    }
    resp
}

/// 12345 -> "12,345".
pub(super) fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Small heading above a settings card, with an optional value on the right.
pub(super) fn section_label(ui: &mut Ui, title: &str, value: Option<&str>) {
    ui.add_space(30.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    section_heading(ui, rect, title, value);
    ui.add_space(10.0);
}

fn section_heading(ui: &Ui, rect: Rect, title: &str, value: Option<&str>) {
    let tablet = crate::preset::active().app.nav_item.sections;
    let (x, color) = if tablet { (20.0, theme::text_dim()) } else { (2.0, theme::text()) };
    ui.painter().text(pos2(rect.left() + x, rect.center().y), Align2::LEFT_CENTER, title, theme::bold(if tablet { 15.5 } else { 17.0 }), color);
    if let Some(v) = value {
        ui.painter().text(pos2(rect.right() - 2.0, rect.center().y), Align2::RIGHT_CENTER, v, theme::semibold(13.0), theme::text_dim());
    }
}

/// The value beside a section's heading: in a search, the category it's in.
fn settings_value(value: Option<&str>) -> Option<String> {
    FILTER.with_borrow(|f| if f.words.is_empty() { value.map(str::to_owned) } else { Some(f.tab.to_owned()) })
}

fn settings_frame() -> egui::Frame {
    if crate::preset::active().app.nav_item.sections {
        let fill = if theme::light() { Color32::WHITE } else if super::shell::glass_on() { Color32::from_white_alpha(18) } else { Color32::from_rgb(0x1c, 0x1c, 0x1e) };
        return egui::Frame::new().fill(fill).corner_radius(18).inner_margin(egui::Margin::symmetric(20, 6));
    }
    egui::Frame::new()
        .fill(theme::glass_panel(0.06))
        .stroke(egui::Stroke::new(1.0, theme::glass_panel(0.05)))
        .corner_radius(theme::panel_radius())
        .inner_margin(egui::Margin::symmetric(20, 6))
}

pub(super) fn settings_card(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    settings_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        body(ui);
    });
}

/// A section of Settings: its heading, a line about it, and a card of rows. In a search
/// it shows only the rows that match, and nothing at all if none do.
pub(super) fn settings_section(ui: &mut Ui, title: &str, value: Option<&str>, note: Option<&str>, body: impl FnOnce(&mut Ui)) {
    if !filtering() {
        section_label(ui, title, value);
        if let Some(n) = note {
            widgets::note(ui, n, theme::regular(13.0), theme::text_dim());
            ui.add_space(12.0);
        }
        settings_card(ui, body);
        return;
    }
    FILTER.with_borrow_mut(|f| {
        f.section = title.to_owned();
        f.in_section = 0;
    });
    // In a child, for whether it had anything to show to decide if it takes up room.
    const HEADING: f32 = 60.0;
    let area = ui.available_rect_before_wrap();
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("settings-section", title)).max_rect(area).layout(egui::Layout::top_down(egui::Align::Min)));
    child.add_space(HEADING);
    let mut card = settings_frame().begin(&mut child);
    let w = card.content_ui.available_width();
    card.content_ui.set_width(w);
    body(&mut card.content_ui);
    if FILTER.with_borrow(|f| f.in_section > 0) {
        card.end(&mut child);
        let heading = Rect::from_min_size(pos2(area.left(), area.top() + 30.0), vec2(area.width(), 20.0));
        section_heading(ui, heading, title, settings_value(value).as_deref().filter(|v| *v != title));
        ui.advance_cursor_after_rect(child.min_rect());
    }
}

/// A settings row: title and description on the left, the control on the right. A search
/// that doesn't find it leaves it out.
pub(super) fn setting_row(ui: &mut Ui, title: &str, desc: Option<&str>, control: impl FnOnce(&mut Ui)) {
    setting_row_wide(ui, title, desc, 210.0, control);
}

/// A settings row whose controls take `control_w` rather than one control's 210.
pub(super) fn setting_row_wide(ui: &mut Ui, title: &str, desc: Option<&str>, control_w: f32, control: impl FnOnce(&mut Ui)) {
    if !filter_show(ui, &format!("{title} {}", desc.unwrap_or_default())) {
        return;
    }
    let w = ui.available_width();
    // A control wider than its room (a long button label, in some languages) takes
    // more, as wide as it was last frame, so the text never runs under it.
    let drawn = ui.scope_id().with(("setting-control", title));
    let control_w = control_w.max(ui.data(|d| d.get_temp::<f32>(drawn)).unwrap_or(0.0));
    let text_w = (w - control_w - 20.0).max(200.0);
    let base = widgets::ui_base();
    let title_g = widgets::galley_based(ui, title, theme::semibold(14.5), theme::text(), text_w, base);
    // Up to three lines, and as many again for each line the description starts itself.
    let desc_g = desc.map(|d| widgets::galley_wrapped_based(ui, d, theme::regular(12.5), theme::text_dim(), text_w, 3 * (1 + d.matches('\n').count()), base));
    let text_h = title_g.size().y + desc_g.as_ref().map_or(0.0, |g| g.size().y + 3.0);
    let h = (text_h + 26.0).max(58.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let fade = if ui.is_enabled() { 1.0 } else { 0.45 };
    let top = rect.center().y - text_h / 2.0;
    // In a right-to-left language, the text starts at the right of its column.
    let x = |g: &egui::Galley| if base.is_some() { rect.left() + text_w - g.size().x } else { rect.left() };
    let title_pos = pos2(x(&title_g), top);
    widgets::galley_tipped(ui, title_pos, title_g.clone(), theme::with_alpha(theme::text(), fade), title);
    if let (Some(d), Some(g)) = (desc, desc_g) {
        let desc_pos = pos2(x(&g), top + title_g.size().y + 3.0);
        widgets::galley_tipped(ui, desc_pos, g, theme::with_alpha(theme::text_dim(), fade), d);
    }
    let ctl = Rect::from_min_max(pos2(rect.left() + text_w + 20.0, rect.top()), rect.max);
    let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(ctl).layout(egui::Layout::right_to_left(egui::Align::Center)));
    control(&mut cui);
    let used = cui.min_rect().width();
    if used > control_w + 0.5 {
        ui.data_mut(|d| d.insert_temp(drawn, used));
        ui.ctx().request_repaint();
    }
}

pub(super) fn divider(ui: &mut Ui) {
    // A search has rows left out: each one it shows draws its own.
    if !filtering() {
        divider_line(ui);
    }
}

fn divider_line(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::glass_panel(0.07));
}

/// On/off switch tinted with the accent.
pub(super) fn toggle(ui: &mut Ui, on: &mut bool, name: &str) -> egui::Response {
    let tablet = crate::preset::active().app.nav_item.sections;
    let tl = crate::preset::active().app.toggle_look;
    let [tw, th] = tl.size.unwrap_or(if tablet { [50.0, 29.0] } else { [44.0, 26.0] });
    let (rect, mut resp) = ui.allocate_exact_size(vec2(tw, th), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let value = *on;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), value, name));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let t = theme::anim_bool(ui.ctx(), resp.id.with("t"), value, 0.16);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    // Switches are green in the tablet style.
    let accent = if tablet { Color32::from_rgb(0x30, 0xd1, 0x58) } else { ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED) };
    let fade = if ui.is_enabled() { 1.0 } else { 0.4 };
    let off = theme::glass(0.16 + 0.06 * h);
    let off = if tl.outline { Color32::TRANSPARENT } else { off };
    ui.painter().rect_filled(rect, th / 2.0, theme::with_alpha(theme::lerp_color(off, accent, t), fade));
    if tl.outline && t < 1.0 {
        let line = match tl.off_outline {
            Some([px, a]) => egui::Stroke::new(px, theme::with_alpha(if theme::light() { Color32::BLACK } else { Color32::WHITE }, a * (1.0 - t) * fade)),
            None => egui::Stroke::new(1.5, theme::with_alpha(theme::text_dim(), (1.0 - t) * fade)),
        };
        ui.painter().rect_stroke(rect, th / 2.0, line, egui::StrokeKind::Inside);
    }
    if tl.on_outline && t > 0.0 {
        ui.painter().rect_filled(rect, th / 2.0, theme::with_alpha(theme::shade(1.0), t * fade));
        ui.painter().rect_stroke(rect, th / 2.0, egui::Stroke::new(2.0, theme::with_alpha(Color32::WHITE, t * fade)), egui::StrokeKind::Inside);
    }
    let knob_r = tl.knob.unwrap_or(if tablet { 25.0 } else { 20.0 }) / 2.0;
    let knob = pos2(egui::lerp(rect.left() + th / 2.0..=rect.right() - th / 2.0, t), rect.center().y);
    ui.painter().circle_filled(knob + vec2(0.0, 1.0), knob_r, theme::shade(0.25 * fade));
    // On a pale accent a white knob would vanish into its track.
    let pale = accent.r() as u32 + accent.g() as u32 + accent.b() as u32 > 620 && !tl.on_outline;
    let on_knob = if pale { Color32::from_gray(24) } else { Color32::WHITE };
    ui.painter().circle_filled(knob, knob_r, theme::with_alpha(if tl.outline && t < 0.5 { theme::text_dim() } else if t < 0.5 { Color32::WHITE } else { on_knob }, fade));
    resp
}

/// Whole seconds on a track like the volume slider's, with the ends labelled and the
/// value beside it: click or drag to set (scrolling over it scrolls the page).
fn seconds_slider(ui: &mut Ui, v: &mut u32, range: std::ops::RangeInclusive<u32>, name: &str) -> egui::Response {
    let mut f = *v as f32;
    let resp = step_slider(ui, &mut f, (*range.start() as f32, *range.end() as f32, 1.0), None, |v| format!("{v} s"), name);
    *v = f as u32;
    resp
}

/// A slider over `lo..=hi` in steps of `step`, for a settings row: the value, then the
/// track between its ends. It fills from `from` (`lo` when none) to the knob.
fn step_slider(ui: &mut Ui, v: &mut f32, (lo, hi, step): (f32, f32, f32), from: Option<f32>, text: impl Fn(f32) -> String, name: &str) -> egui::Response {
    let label = |ui: &mut Ui, g: std::sync::Arc<egui::Galley>, w: Option<f32>, color: Color32| {
        let (rect, _) = ui.allocate_exact_size(vec2(w.unwrap_or(g.size().x), 26.0), Sense::hover());
        ui.painter().galley(pos2(rect.right() - g.size().x, rect.center().y - g.size().y / 2.0), g, color);
    };
    let end = |ui: &Ui, v: f32| widgets::galley(ui, &text(v), theme::regular(12.0), theme::text_dim(), 60.0);
    let (hi_g, lo_g) = (end(ui, hi), end(ui, lo));
    label(ui, widgets::galley(ui, &text(*v), theme::semibold(13.0), theme::text(), 60.0), Some(40.0), theme::text());
    ui.add_space(6.0);
    label(ui, hi_g, None, theme::text_dim());
    // Shorter where the row hasn't the room (a narrow window), not over its description.
    let width = (ui.available_width() - lo_g.size().x - 2.0 * ui.spacing().item_spacing.x).clamp(60.0, 170.0);
    let resp = settings_slider_track(ui, v, (lo, hi, step), from, width, name);
    label(ui, lo_g, None, theme::text_dim());
    resp
}

/// Room for a step slider in a settings row: its value, its ends and the track.
const SLIDER_W: f32 = 310.0;

/// Just the track and knob of a step slider, `width` wide.
pub(super) fn slider_track(ui: &mut Ui, v: &mut f32, range: (f32, f32, f32), from: Option<f32>, width: f32, name: &str) -> egui::Response {
    slider_track_in(ui, v, range, from, width, name, false)
}

/// The same for Settings, with the glass knob that grows while held.
fn settings_slider_track(ui: &mut Ui, v: &mut f32, range: (f32, f32, f32), from: Option<f32>, width: f32, name: &str) -> egui::Response {
    slider_track_in(ui, v, range, from, width, name, true)
}

fn slider_track_in(ui: &mut Ui, v: &mut f32, (lo, hi, step): (f32, f32, f32), from: Option<f32>, width: f32, name: &str, glass: bool) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click_and_drag());
    let track = Rect::from_center_size(rect.center(), vec2(rect.width() - 16.0, if glass { 6.0 } else { 4.0 }));
    let old = *v;
    // Back home on a double-click, as the equalizer's bands go back to 0.
    if let Some(home) = from.filter(|_| resp.double_clicked()) {
        *v = home;
    } else if let Some(p) = resp.interact_pointer_pos()
        && (resp.dragged() || resp.clicked())
    {
        let t = ((p.x - track.left()) / track.width()).clamp(0.0, 1.0);
        *v = (((lo + t * (hi - lo)) / step).round() * step).clamp(lo, hi);
    }
    if *v != old {
        resp.mark_changed();
    }
    let value = *v;
    resp.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), value as f64, name));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || resp.dragged(), 0.12);
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let x = |v: f32| egui::lerp(track.left()..=track.right(), (v - lo) / (hi - lo));
    let knob = pos2(x(value), track.center().y);
    let from = x(from.unwrap_or(lo));
    ui.painter().rect_filled(track, 2.0, theme::glass(0.15));
    ui.painter().rect_filled(Rect::from_min_max(pos2(from.min(knob.x), track.min.y), pos2(from.max(knob.x), track.max.y)), 2.0, accent);
    if glass {
        let held = theme::anim_bool(ui.ctx(), resp.id.with("held"), resp.dragged(), 0.15);
        widgets::glass_knob(ui, track, (value - lo) / (hi - lo), held, accent, theme::glass(0.15));
    } else if crate::preset::active().app.nav_item.sections {
        // A wide white thumb, stretching a little while held.
        let thumb = Rect::from_center_size(knob, vec2(26.0 + 5.0 * h, 17.0 + h));
        ui.painter().rect_filled(thumb.translate(vec2(0.0, 1.5)), thumb.height() / 2.0, theme::shade(0.25));
        ui.painter().rect_filled(thumb, thumb.height() / 2.0, Color32::WHITE);
    } else {
        ui.painter().circle_filled(knob + vec2(0.0, 1.0), 7.0 + h, theme::shade(0.25));
        ui.painter().circle_filled(knob, 7.0 + h, Color32::WHITE);
    }
    resp
}

/// Draw a key cap whose right edge is at `right`; returns its left edge.
pub(super) fn keycap(ui: &Ui, right: egui::Pos2, key: &str) -> f32 {
    let g = widgets::galley(ui, key, theme::semibold(12.5), theme::text(), 200.0);
    let size = vec2((g.size().x + 18.0).max(30.0), 26.0);
    let rect = Rect::from_min_size(pos2(right.x - size.x, right.y - size.y / 2.0), size);
    ui.painter().rect_filled(rect, 7.0, theme::glass(0.08));
    ui.painter().rect_stroke(rect, 7.0, egui::Stroke::new(1.0, theme::glass(0.12)), egui::StrokeKind::Inside);
    ui.painter().rect_filled(Rect::from_min_max(pos2(rect.left() + 2.0, rect.bottom() - 2.0), pos2(rect.right() - 2.0, rect.bottom())), 2.0, theme::shade(0.25));
    ui.painter().galley(rect.center() - g.size() / 2.0, g, theme::text());
    rect.left()
}

#[cfg(test)]
mod settings_search_tests {
    use super::*;

    fn words(q: &str) -> Vec<String> {
        q.to_lowercase().split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn every_word_has_to_be_there_in_any_case() {
        assert!(words_match(&words("Close TRAY"), "Window", "Close to tray"));
        assert!(!words_match(&words("close discord"), "Window", "Close to tray"));
    }

    #[test]
    fn a_section_s_name_counts_for_its_rows() {
        assert!(words_match(&words("network"), "Network", "Test connection"));
        assert!(words_match(&words("network test"), "Network", "Test connection"));
    }

    /// Whether `control` ran for a row, and how much room the section took, while
    /// searching for `q`.
    fn section_with_a_row(q: &str) -> (bool, f32) {
        let ctx = egui::Context::default();
        let (mut ran, mut height) = (false, 0.0);
        let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))), ..Default::default() };
        let mut output = ctx.run_ui(raw, |ui| {
            FILTER.set(SettingsFilter { words: words(q), ..Default::default() });
            let top = ui.cursor().top();
            settings_section(ui, "Window", None, None, |ui| {
                setting_row(ui, "Close to tray", Some("Keeps the music playing."), |_| ran = true);
            });
            height = ui.cursor().top() - top;
            FILTER.take();
        });
        output.textures_delta.clear();
        (ran, height)
    }

    #[test]
    fn a_section_with_nothing_found_takes_no_room() {
        let (ran, height) = section_with_a_row("discord");
        assert!(!ran);
        assert_eq!(height, 0.0);
    }

    #[test]
    fn a_section_with_a_match_shows_it() {
        let (ran, height) = section_with_a_row("music");
        assert!(ran);
        assert!(height > 60.0, "the heading and the row need room, got {height}");
    }

    #[test]
    fn rows_elsewhere_are_never_filtered() {
        // Jam and transfer use the same rows, with no search on their pages.
        assert!(!filtering());
        assert!(filter_hit("anything at all"));
    }
}

#[cfg(test)]
mod top_picks_tests {
    use super::{PICKS, top_picks};
    use crate::model::{Card, Shelf, ShelfKind, Target};

    fn shelf(title: &str, ids: &[String]) -> Shelf {
        let cards = ids.iter().map(|id| Card { title: id.clone(), subtitle: String::new(), thumbs: Vec::new(), target: Target::Playlist(id.clone()), round: false, links: Vec::new() }).collect();
        Shelf { title: title.to_owned(), strapline: None, strap_thumb: None, own: false, kind: ShelfKind::Cards(cards) }
    }

    fn ids(prefix: &str, n: usize) -> Vec<String> {
        (0..n).map(|i| format!("{prefix}{i}")).collect()
    }

    #[test]
    fn a_short_lead_is_filled_from_the_far_ends_of_the_shelves_after_it() {
        let shelves = [shelf("Mixed", &ids("m", 2)), shelf("A", &ids("a", 3)), shelf("B", &["m0".to_owned(), "b1".to_owned()])];
        let picks: Vec<(&str, Option<&str>)> = top_picks(&shelves, 0, |_| true).iter().map(|(c, from)| (c.title.as_str(), *from)).collect();
        assert_eq!(picks, [("m0", None), ("m1", None), ("a2", Some("A")), ("b1", Some("B")), ("a1", Some("A")), ("a0", Some("A"))]);
    }

    #[test]
    fn it_stops_at_the_limit_and_keeps_all_of_a_long_lead() {
        let shelves = [shelf("Mixed", &ids("m", 4)), shelf("A", &ids("a", 40))];
        assert_eq!(top_picks(&shelves, 0, |_| true).len(), PICKS);
        let long = [shelf("Mixed", &ids("m", PICKS + 5)), shelf("A", &ids("a", 3))];
        assert_eq!(top_picks(&long, 0, |_| true).len(), PICKS + 5);
    }
}
