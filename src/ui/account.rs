//! The Google and Spotify sign-ins, and uploading songs to the account.

use std::sync::atomic::Ordering;

use crate::backend::Req;

use super::App;

impl App {
    /// Open the system file picker for songs to upload; it runs on its own thread.
    pub(super) fn pick_uploads(&self, ctx: &egui::Context) {
        let (slot, ctx) = (self.picked_uploads.clone(), ctx.clone());
        std::thread::spawn(move || {
            let files = rfd::FileDialog::new().set_title("Upload music").add_filter("Audio", UPLOAD_EXTS).pick_files();
            if let Some(files) = files {
                *slot.lock().unwrap() = Some(files);
                ctx.request_repaint();
            }
        });
    }

    pub(super) fn upload_files(&mut self, files: Vec<std::path::PathBuf>) {
        let (ok, skipped): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| {
            f.extension().and_then(|e| e.to_str()).is_some_and(|e| UPLOAD_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        });
        if !self.logged_in {
            self.toast(crate::tr!("status-sign-in-upload"));
        } else if ok.is_empty() {
            if !skipped.is_empty() {
                self.toast(crate::tr!("status-upload-formats"));
            }
        } else {
            self.toast(crate::tr!("status-uploading", count = ok.len()));
            self.backend.request(Req::Upload(ok));
        }
    }

    pub(super) fn start_spotify_sign_in(&mut self, ctx: &egui::Context) {
        self.sign_in_with(crate::login::Site::Spotify, ctx);
    }

    pub(super) fn start_sign_in(&mut self, ctx: &egui::Context) {
        self.sign_in_with(crate::login::Site::Google, ctx);
    }

    /// The native sign-in window where supported; else the cookie dialog.
    fn sign_in_with(&mut self, site: crate::login::Site, ctx: &egui::Context) {
        #[cfg(any(windows, target_os = "macos"))]
        if crate::login_window::available() {
            use crate::login::{Outcome, Site};
            let busy = match site {
                Site::Google => self.signing_in.clone(),
                Site::Spotify => self.spotify_signing_in.clone(),
            };
            if busy.swap(true, Ordering::Relaxed) {
                return;
            }
            let (backend, ctx, transfer) = (self.backend.clone(), ctx.clone(), self.transfer.clone());
            let profile = match site {
                Site::Google => self.backend.login_profile(),
                Site::Spotify => transfer.spotify_profile(),
            };
            crate::login_window::spawn(site, profile, move |outcome| {
                match (outcome, site) {
                    (Outcome::Cookie(c), Site::Google) => backend.request(Req::SetCookie(c)),
                    (Outcome::Cookie(c), Site::Spotify) => transfer.set_cookie(Some(c), &backend),
                    (Outcome::Cancelled, _) => {}
                    (Outcome::Failed(e), Site::Google) => backend.report_error(crate::tr!("login-failed", error = e.as_str())),
                    (Outcome::Failed(e), Site::Spotify) => backend.report_error(crate::tr!("login-spotify-failed", error = e.as_str())),
                }
                busy.store(false, Ordering::Relaxed);
                ctx.request_repaint();
            });
            return;
        }
        let _ = ctx;
        self.paste_sign_in(site);
    }

    pub(super) fn paste_sign_in(&mut self, site: crate::login::Site) {
        self.dialog = Some(super::Dialog::SignIn { site, text: String::new(), bad: false });
    }

    /// Hand a pasted or imported session to whoever signs in with it. `false`: there's
    /// none in the text.
    pub(super) fn finish_sign_in(&mut self, site: crate::login::Site, text: &str) -> bool {
        let Some(cookie) = crate::login::parse_pasted(site, text) else { return false };
        match site {
            crate::login::Site::Google => self.backend.request(Req::SetCookie(cookie)),
            crate::login::Site::Spotify => self.transfer.clone().set_cookie(Some(cookie), &self.backend),
        }
        true
    }
}

/// File types YouTube Music accepts for upload.
const UPLOAD_EXTS: &[&str] = &["mp3", "m4a", "flac", "ogg", "wma"];
