//! Configurable display name for the window, menu bar, media controls and tray.
//!
//! Stored in `<data dir>/app_name` as plain text so `main` can read it before the
//! window opens. Defaults to `"Rustle"`.

use std::path::Path;
use std::sync::{OnceLock, RwLock};

pub const DEFAULT: &str = "Rustle";
pub const APPLE_MUSIC: &str = "Apple Music";
pub const PRESETS: &[&str] = &[DEFAULT, APPLE_MUSIC];

static CURRENT: OnceLock<RwLock<String>> = OnceLock::new();

fn slot() -> &'static RwLock<String> {
    CURRENT.get_or_init(|| RwLock::new(DEFAULT.to_owned()))
}

fn normalize(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() { DEFAULT.to_owned() } else { trimmed.to_owned() }
}

/// Reads the saved name from `<data_dir>/app_name`, defaulting to `"Rustle"`.
pub fn load(data_dir: &Path) -> String {
    let raw = std::fs::read_to_string(data_dir.join("app_name")).unwrap_or_default();
    normalize(&raw)
}

/// Initializes the process-wide app name from `<data_dir>/app_name`.
pub fn init(data_dir: &Path) {
    let name = load(data_dir);
    *slot().write().unwrap() = name;
}

/// Returns the active display name.
pub fn current() -> String {
    slot().read().unwrap().clone()
}

/// Persists `name` to `<data_dir>/app_name`, updates in-process state and refreshes
/// native macOS menu bar items.
pub fn save(data_dir: &Path, name: &str) -> String {
    let clean = normalize(name);
    *slot().write().unwrap() = clean.clone();
    if clean == DEFAULT {
        let _ = std::fs::remove_file(data_dir.join("app_name"));
    } else if let Err(e) = std::fs::write(data_dir.join("app_name"), &clean) {
        log::warn!("couldn't save the app name: {e}");
    }
    apply(&clean);
    clean
}

/// Updates the running macOS application menu items ("About ...", "Hide ...", "Quit ...").
#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
pub fn apply(name: &str) {
    #[cfg(target_os = "macos")]
    mac::apply(name);
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Sel};
    use objc2::{MainThreadMarker, class, msg_send, sel};
    use objc2_foundation::NSString;

    pub fn apply(name: &str) {
        let Some(_mtm) = MainThreadMarker::new() else { return };
        // SAFETY: queries AppKit's main menu and NSMenuItem objects on the main thread.
        unsafe {
            let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
            let menu: Option<Retained<AnyObject>> = msg_send![&app, mainMenu];
            let Some(menu) = menu else { return };
            let count: isize = msg_send![&menu, numberOfItems];
            if count <= 0 {
                return;
            }
            let top: Option<Retained<AnyObject>> = msg_send![&menu, itemAtIndex: 0isize];
            let Some(top) = top else { return };
            let sub: Option<Retained<AnyObject>> = msg_send![&top, submenu];
            let Some(sub) = sub else { return };
            let sub_title = NSString::from_str(name);
            let _: () = msg_send![&sub, setTitle: &*sub_title];
            let n: isize = msg_send![&sub, numberOfItems];
            for i in 0..n {
                let item: Option<Retained<AnyObject>> = msg_send![&sub, itemAtIndex: i];
                let Some(item) = item else { continue };
                let action: Option<Sel> = msg_send![&item, action];
                let title = if action == Some(sel!(orderFrontStandardAboutPanel:)) {
                    format!("About {name}")
                } else if action == Some(sel!(hide:)) {
                    format!("Hide {name}")
                } else if action == Some(sel!(terminate:)) {
                    format!("Quit {name}")
                } else {
                    continue;
                };
                let ns = NSString::from_str(&title);
                let _: () = msg_send![&item, setTitle: &*ns];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_name_normalizes_to_default() {
        assert_eq!(normalize(""), DEFAULT);
        assert_eq!(normalize("   \n "), DEFAULT);
        assert_eq!(normalize("  Apple Music  "), APPLE_MUSIC);
    }
}
