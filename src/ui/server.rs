//! "Sources": the listener's own servers and folders, in the order they're listed, and
//! the songs they hold.

use egui::{TextEdit, Ui};

use super::App;
use super::pages::{divider, page_title, section_label, setting_row, settings_card, toggle};
use super::widgets::pill;
use crate::server::{Kind, Source};

#[derive(Clone, Default)]
struct Form {
    source: Source,
    password: String,
}

/// Rows drawn at a time; a search narrows a longer list.
const SHOWN: usize = 200;

pub fn page(app: &mut App, ui: &mut Ui) {
    let avail = ui.available_width();
    let w = avail.min(760.0);
    ui.horizontal(|ui| {
        ui.add_space(((avail - w) / 2.0).max(0.0));
        ui.vertical(|ui| {
            ui.set_width(w);
            page_title(ui, crate::tr!("nav-server"));
            let id = ui.scope_id().with("source-form");
            let mut form: Option<Form> = ui.data(|d| d.get_temp(id)).unwrap_or_default();
            match &mut form {
                Some(f) => {
                    if !editor(app, ui, f) {
                        form = None;
                        crate::server::clear_test();
                    }
                }
                None => overview(app, ui, &mut form),
            }
            ui.data_mut(|d| d.insert_temp(id, form));
        });
    });
}

fn note(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(egui::RichText::new(text).font(crate::theme::regular(13.5)).color(crate::theme::text_dim()));
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Subsonic => crate::tr!("server-kind-subsonic"),
        Kind::WebDav => crate::tr!("server-kind-webdav"),
        Kind::Folder => crate::tr!("server-kind-folder"),
    }
}

fn field(ui: &mut Ui, label: &str, value: &mut String, secret: bool) {
    setting_row(ui, label, None, |ui| {
        ui.add(TextEdit::singleline(value).password(secret).desired_width(300.0));
    });
}

/// The add or edit form. `false` once it's done with.
fn editor(app: &mut App, ui: &mut Ui, form: &mut Form) -> bool {
    let mut open = true;
    let folder = form.source.kind == Kind::Folder;
    section_label(ui, kind_name(form.source.kind), None);
    settings_card(ui, |ui| {
        let label = if folder { crate::tr!("server-path") } else { crate::tr!("server-address") };
        field(ui, label, &mut form.source.url, false);
        if !folder {
            divider(ui);
            field(ui, crate::tr!("server-user"), &mut form.source.user, false);
            divider(ui);
            field(ui, crate::tr!("server-password"), &mut form.password, true);
        }
    });
    if folder {
        note(ui, if cfg!(target_os = "macos") { crate::tr!("server-folder-note-macos") } else { crate::tr!("server-folder-note") });
    } else if form.source.url.trim().starts_with("http://") {
        note(ui, crate::tr!("server-plain"));
    }
    let test = crate::server::view().test;
    match &test.said {
        _ if test.busy => note(ui, crate::tr!("server-listing")),
        Some(Ok(n)) => note(ui, &crate::tr!("server-works", count = *n)),
        Some(Err(e)) => note(ui, &crate::tr!("server-failed", error = e.as_str())),
        None => {}
    }
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        let mut source = form.source.clone();
        source.url = source.url.trim().to_owned();
        source.user = source.user.trim().to_owned();
        if pill(ui, crate::tr!("server-test"), None, false).clicked() {
            crate::server::test(&app.backend, ui.ctx(), source.clone(), form.password.clone());
        }
        if pill(ui, crate::tr!("server-save"), None, true).clicked() {
            match crate::server::save(source, &form.password) {
                Ok(()) => open = false,
                Err(e) => app.toast(crate::tr!("server-failed", error = e.to_string())),
            }
        }
        if pill(ui, crate::tr!("server-cancel"), None, false).clicked() {
            open = false;
        }
    });
    open
}

fn overview(app: &mut App, ui: &mut Ui, form: &mut Option<Form>) {
    let view = crate::server::view();
    note(ui, if cfg!(target_os = "macos") { crate::tr!("server-intro-macos") } else { crate::tr!("server-intro") });
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        for kind in [Kind::Subsonic, Kind::WebDav, Kind::Folder] {
            if pill(ui, &crate::tr!("server-add", kind = kind_name(kind)), None, false).clicked() {
                *form = Some(Form { source: Source { kind, on: true, ..Source::default() }, ..Form::default() });
            }
        }
    });
    if view.sources.is_empty() {
        return;
    }
    section_label(ui, crate::tr!("server-order"), None);
    let last = view.sources.len() - 1;
    settings_card(ui, |ui| {
        for (i, (source, status)) in view.sources.iter().enumerate() {
            // Once a run, so opening the page again doesn't ask again.
            if source.on && status.said.is_none() && !status.busy {
                crate::server::refresh(&app.backend, ui.ctx(), &source.id);
            }
            if i > 0 {
                divider(ui);
            }
            let said = match &status.said {
                _ if !source.on => crate::tr!("server-off").to_owned(),
                _ if status.busy => crate::tr!("server-listing").to_owned(),
                Some(Ok(n)) => crate::tr!("server-songs", count = *n),
                Some(Err(e)) => crate::tr!("server-failed", error = e.as_str()),
                None => String::new(),
            };
            ui.push_id(&source.id, |ui| {
                setting_row(ui, &source.url, Some(&format!("{} \u{b7} {said}", kind_name(source.kind))), |ui| {
                    let mut on = source.on;
                    if toggle(ui, &mut on, &source.url).changed() {
                        crate::server::set_on(&source.id, on);
                    }
                });
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    if i > 0 && pill(ui, crate::tr!("server-up"), None, false).clicked() {
                        crate::server::shift(&source.id, -1);
                    }
                    if i < last && pill(ui, crate::tr!("server-down"), None, false).clicked() {
                        crate::server::shift(&source.id, 1);
                    }
                    if source.on && pill(ui, crate::tr!("server-reload"), None, false).clicked() {
                        crate::server::refresh(&app.backend, ui.ctx(), &source.id);
                    }
                    if pill(ui, crate::tr!("server-edit"), None, false).clicked() {
                        *form = Some(Form { source: source.clone(), password: crate::server::password(&source.id) });
                    }
                    if pill(ui, crate::tr!("server-remove"), None, false).clicked() {
                        crate::server::remove(&source.id);
                    }
                });
                ui.add_space(8.0);
            });
        }
    });
    songs(app, ui, &view);
}

fn songs(app: &mut App, ui: &mut Ui, view: &crate::server::View) {
    let all = || view.sources.iter().filter(|(s, _)| s.on).flat_map(|(_, status)| status.songs.iter());
    if all().next().is_none() {
        return;
    }
    section_label(ui, crate::tr!("server-list"), None);
    let id = ui.scope_id().with("source-search");
    let mut query: String = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    ui.add(TextEdit::singleline(&mut query).hint_text(crate::tr!("server-search")).desired_width(f32::INFINITY));
    ui.data_mut(|d| d.insert_temp(id, query.clone()));
    let q = query.trim().to_lowercase();
    let found: Vec<&crate::model::Track> = all()
        .filter(|t| q.is_empty() || t.title.to_lowercase().contains(&q) || t.artist_line().to_lowercase().contains(&q))
        .take(SHOWN)
        .collect();
    ui.add_space(8.0);
    let mut play = None;
    settings_card(ui, |ui| {
        for (i, t) in found.iter().enumerate() {
            if i > 0 {
                divider(ui);
            }
            ui.push_id(&t.id, |ui| {
                setting_row(ui, &t.title, Some(&t.artist_line()), |ui| {
                    if pill(ui, crate::tr!("server-play"), None, false).clicked() {
                        play = Some(i);
                    }
                });
            });
        }
    });
    if let Some(i) = play {
        app.play_list(found.into_iter().cloned().collect(), i);
    }
}
