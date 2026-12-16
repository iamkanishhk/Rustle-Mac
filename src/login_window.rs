//! "Sign in with Google" (and with Spotify): a small window on the service's own sign-in
//! page in the system web view (WebView2 on Windows, WebKit WKWebView on macOS). Once
//! the flow lands on the service's site signed in, its session cookies go to the app and
//! the window closes.
//!
//! The window runs in a child process (`rustle --login <dir>`), so everything the web
//! view took goes back to the OS when it ends, and the app itself never loads it.

use std::path::{Path, PathBuf};

use crate::login::{Outcome, Site};

/// Command-line flags that make the binary run only a sign-in window.
pub const FLAG: &str = "--login";
pub const SPOTIFY_FLAG: &str = "--login-spotify";

/// Whether this system has the built-in web view runtime.
pub fn available() -> bool {
    os::available()
}

fn start(site: Site) -> &'static str {
    match site {
        Site::Google => "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F",
        Site::Spotify => "https://accounts.spotify.com/en/login?continue=https%3A%2F%2Fopen.spotify.com%2F",
    }
}

/// Show the sign-in window in a child process; `done` is called exactly once.
pub fn spawn(site: Site, profile_dir: PathBuf, done: impl FnOnce(Outcome) + Send + 'static) {
    let started = std::thread::Builder::new().name("login".into()).spawn(move || {
        let result = std::env::current_exe().and_then(|exe| {
            let mut cmd = std::process::Command::new(exe);
            crate::proxy::pass_to(&mut cmd);
            cmd.arg(if site == Site::Spotify { SPOTIFY_FLAG } else { FLAG })
                .arg(&profile_dir)
                .arg(crate::i18n::current())
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
        });
        let outcome = match result {
            Err(e) => Outcome::Failed(format!("could not start the sign-in window: {e}")),
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stdout);
                parse_answer(text.lines().last().unwrap_or_default()).unwrap_or_else(|| Outcome::Failed(format!("the sign-in window closed unexpectedly ({})", out.status)))
            }
        };
        // Signed in or not, the web view's profile isn't kept: the app has the cookie.
        crate::login::forget(&profile_dir);
        done(outcome);
    });
    if let Err(e) = started {
        log::error!("couldn't start the sign-in thread: {e}");
    }
}

/// The child's one line of output.
fn parse_answer(line: &str) -> Option<Outcome> {
    if let Some(c) = line.strip_prefix("cookie ") {
        Some(Outcome::Cookie(c.to_owned()))
    } else if let Some(e) = line.strip_prefix("failed ") {
        Some(Outcome::Failed(e.to_owned()))
    } else {
        (line == "cancelled").then_some(Outcome::Cancelled)
    }
}

/// Entry point of the child process: run the window and report on stdout.
pub fn child_main(site: Site, profile_dir: &Path) {
    match os::run(site, profile_dir) {
        Ok(Some(cookie)) => println!("cookie {cookie}"),
        Ok(None) => println!("cancelled"),
        Err(e) => println!("failed {}", e.to_string().replace('\n', " ")),
    }
}

#[cfg(windows)]
mod os {
    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::Rc;
    use std::sync::mpsc;

    use webview2_com::Microsoft::Web::WebView2::Win32::{
        CreateCoreWebView2EnvironmentWithOptions, GetAvailableCoreWebView2BrowserVersionString, ICoreWebView2, ICoreWebView2_2, ICoreWebView2Controller, ICoreWebView2CookieList,
        ICoreWebView2EnvironmentOptions,
    };
    use webview2_com::{
        CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler, GetCookiesCompletedHandler,
        NavigationCompletedEventHandler, take_pwstr,
    };
    use windows::Win32::Foundation::{E_POINTER, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, SetProcessDpiAwarenessContext};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW, GetSystemMetrics, IDC_ARROW, LoadCursorW, MSG, PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN,
        SW_SHOW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE, WM_SIZE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
    };
    use windows::core::{HSTRING, Interface, PCWSTR, PWSTR, w};

    use super::{Site, start};

    pub fn available() -> bool {
        let mut version = PWSTR::null();
        // SAFETY: an out pointer, whose string is ours to free (`take_pwstr`).
        let ok = unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) }.is_ok();
        ok && !version.is_null() && !take_pwstr(version).is_empty()
    }

    thread_local! {
        static CONTROLLER: RefCell<Option<ICoreWebView2Controller>> = const { RefCell::new(None) };
    }

    fn fill(window: HWND) {
        CONTROLLER.with_borrow(|c| {
            if let Some(c) = c {
                let mut r = RECT::default();
                // SAFETY: our own window and controller, on the thread that made both.
                unsafe {
                    if GetClientRect(window, &mut r).is_ok() {
                        let _ = c.SetBounds(r);
                    }
                }
            }
        });
    }

    unsafe extern "system" fn procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match message {
            WM_SIZE => fill(window),
            WM_CLOSE => {
                // SAFETY: ends this thread's message loop; the process exits after it.
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            _ => {}
        }
        // SAFETY: passing the message on as it came.
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    /// The session in `list`: for Google the `Cookie` header value, for Spotify `sp_dc`'s.
    /// `None` while signed out.
    fn session(site: Site, list: &ICoreWebView2CookieList) -> windows::core::Result<Option<String>> {
        let mut count = 0;
        let mut pairs = Vec::new();
        // SAFETY: indices below the count, and strings that are ours to free.
        unsafe {
            list.Count(&mut count)?;
            for i in 0..count {
                let cookie = list.GetValueAtIndex(i)?;
                let (mut name, mut value) = (PWSTR::null(), PWSTR::null());
                cookie.Name(&mut name)?;
                cookie.Value(&mut value)?;
                pairs.push(format!("{}={}", take_pwstr(name), take_pwstr(value)));
            }
        }
        Ok(crate::login::parse_pasted(site, &pairs.join("; ")))
    }

    pub fn run(site: Site, profile_dir: &Path) -> Result<Option<String>, Box<dyn std::error::Error>> {
    // SAFETY: standard Win32 set-up on this process's only thread.
    let window = unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let instance = GetModuleHandleW(None)?;
        let class = w!("RustleSignIn");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance.into(), lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() });
        let scale = GetDpiForSystem() as i32;
        let (w, h) = (500 * scale / 96, 720 * scale / 96);
        let h = h.min(GetSystemMetrics(SM_CYSCREEN) - 60);
        let (mut x, y) = ((GetSystemMetrics(SM_CXSCREEN) - w) / 2, ((GetSystemMetrics(SM_CYSCREEN) - h) / 2).max(0));
        // Dev hook: off the screen, for a test run that mustn't get in the way.
        if std::env::var_os("YTM_LOGIN_TEST").is_some() {
            x = -3000;
        }
        let title = HSTRING::from(match site {
            Site::Google => crate::tr!("login-youtube"),
            Site::Spotify => crate::tr!("transfer-sign-in-spotify"),
        });
        let window = CreateWindowExW(WINDOW_EX_STYLE(0), class, &title, WS_OVERLAPPEDWINDOW, x, y, w, h, None, None, Some(instance.into()), None)?;
        let _ = ShowWindow(window, SW_SHOW);
        window
    };

    let options = CoreWebView2EnvironmentOptions::default();
    // Google binds a sign-in from a browser that offers device-bound sessions to a key
    // only that browser holds, so a copied cookie stops working after some hours.
    // SAFETY: set before the options are handed to anything.
    unsafe { options.set_additional_browser_arguments(crate::proxy::browser_args()) };
    let options: ICoreWebView2EnvironmentOptions = options.into();
    let folder = HSTRING::from(profile_dir.as_os_str());

    let (tx, rx) = mpsc::channel();
    CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| {
            // SAFETY: strings and options live across the call.
            unsafe { CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &folder, &options, &handler) }.map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |status, environment| {
            status?;
            let _ = tx.send(environment.ok_or_else(|| windows::core::Error::from(E_POINTER)));
            Ok(())
        }),
    )?;
    let environment = rx.recv()??;

    let (tx, rx) = mpsc::channel();
    CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
        // SAFETY: our own window.
        Box::new(move |handler| unsafe { environment.CreateCoreWebView2Controller(window, &handler) }.map_err(webview2_com::Error::WindowsError)),
        Box::new(move |status, controller| {
            status?;
            let _ = tx.send(controller.ok_or_else(|| windows::core::Error::from(E_POINTER)));
            Ok(())
        }),
    )?;
    let controller = rx.recv()??;
    // SAFETY: the controller was just made on this thread.
    let webview: ICoreWebView2 = unsafe { controller.CoreWebView2()? };
    CONTROLLER.set(Some(controller));
    fill(window);

    let found: Rc<RefCell<Option<String>>> = Rc::default();
    let result = found.clone();
    let on_page = NavigationCompletedEventHandler::create(Box::new(move |view, _| {
        let Some(view) = view else { return Ok(()) };
        let mut source = PWSTR::null();
        // SAFETY: an out string that's ours to free.
        unsafe { view.Source(&mut source)? };
        let source = take_pwstr(source);
        if std::env::var_os("YTM_LOGIN_TEST").is_some() {
            // The address alone, without what's in its query.
            eprintln!("loaded {}", source.split('?').next().unwrap_or_default());
            log::info!("sign-in window loaded {}", source.split('?').next().unwrap_or_default());
        }
        if !source.starts_with(site.page()) {
            return Ok(());
        }
        // Landing there signed out also gets here: only a session has the cookie.
        // SAFETY: calls on this thread's web view.
        let cookies = unsafe { view.cast::<ICoreWebView2_2>()?.CookieManager()? };
        let result = result.clone();
        let handler = GetCookiesCompletedHandler::create(Box::new(move |status, list| {
            status?;
            if let Some(list) = list
                && let Some(c) = session(site, &list)?
            {
                *result.borrow_mut() = Some(c);
                // SAFETY: ends this thread's message loop.
                unsafe { PostQuitMessage(0) };
            }
            Ok(())
        }));
        let address = HSTRING::from(site.page());
        // SAFETY: the address lives across the call.
        unsafe { cookies.GetCookies(&address, &handler)? };
        Ok(())
    }));
    let mut token = 0;
    // SAFETY: the handler outlives the registration, which ends with the process.
    unsafe {
        webview.add_NavigationCompleted(&on_page, &mut token)?;
        webview.Navigate(&HSTRING::from(start(site)))?;
    }

    // Dev hook: close after these many seconds.
    if let Some(secs) = std::env::var("YTM_LOGIN_TEST").ok().and_then(|v| v.parse::<u64>().ok()) {
        // SAFETY: only reads this thread's id.
        let thread = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            // SAFETY: posts a quit to the window's thread.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(thread, windows::Win32::UI::WindowsAndMessaging::WM_QUIT, WPARAM(0), LPARAM(0));
            }
        });
    }

    let mut message = MSG::default();
    // SAFETY: the ordinary message loop.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        if let Some(c) = CONTROLLER.take() {
            let _ = c.Close();
        }
    }
    Ok(found.take())
    }
}

#[cfg(target_os = "macos")]
mod os {
    use std::ffi::c_void;
    use std::path::Path;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::AnyObject;
    use objc2::{MainThreadMarker, class, msg_send, sel};
    use objc2_app_kit::{NSBackingStoreType, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    use super::{Site, start};

    #[link(name = "WebKit", kind = "framework")]
    unsafe extern "C" {}

    #[repr(C)]
    struct BlockDescriptor {
        reserved: u64,
        size: u64,
    }

    #[repr(C)]
    struct CookieBlock {
        isa: *const c_void,
        flags: i32,
        reserved: i32,
        invoke: unsafe extern "C" fn(*mut c_void, *mut AnyObject),
        descriptor: *const BlockDescriptor,
    }

    unsafe impl Sync for CookieBlock {}
    unsafe impl Sync for BlockDescriptor {}

    unsafe extern "C" {
        static _NSConcreteGlobalBlock: c_void;
    }

    static SITE: OnceLock<Site> = OnceLock::new();
    static FOUND: Mutex<Option<String>> = Mutex::new(None);
    static IN_FLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    unsafe extern "C" fn on_cookies(_block: *mut c_void, cookies: *mut AnyObject) {
        IN_FLIGHT.store(false, std::sync::atomic::Ordering::Release);
        let Some(&site) = SITE.get() else { return };
        if cookies.is_null() {
            return;
        }
        unsafe {
            let count: usize = msg_send![cookies, count];
            let mut pairs = Vec::with_capacity(count);
            for i in 0..count {
                let c: *mut AnyObject = msg_send![cookies, objectAtIndex: i];
                if c.is_null() {
                    continue;
                }
                let name: Retained<NSString> = msg_send![c, name];
                let value: Retained<NSString> = msg_send![c, value];
                pairs.push(format!("{name}={value}"));
            }
            if let Some(session) = crate::login::parse_pasted(site, &pairs.join("; ")) {
                *FOUND.lock().unwrap() = Some(session);
            }
        }
    }

    static COOKIE_DESC: BlockDescriptor = BlockDescriptor { reserved: 0, size: std::mem::size_of::<CookieBlock>() as u64 };
    static COOKIE_BLOCK: CookieBlock = CookieBlock {
        isa: &raw const _NSConcreteGlobalBlock,
        flags: 1 << 28,
        reserved: 0,
        invoke: on_cookies,
        descriptor: &COOKIE_DESC,
    };

    pub fn available() -> bool {
        true
    }

    fn setup_edit_menu(app: &AnyObject) {
        unsafe {
            let menubar: Retained<AnyObject> = msg_send![class!(NSMenu), new];
            let app_item: Retained<AnyObject> = msg_send![class!(NSMenuItem), new];
            let _: () = msg_send![&menubar, addItem: &*app_item];
            let app_menu: Retained<AnyObject> = msg_send![class!(NSMenu), new];
            let close_title = NSString::from_str("Close");
            let close_key = NSString::from_str("w");
            let alloc: Allocated<AnyObject> = msg_send![class!(NSMenuItem), alloc];
            let close_item: Retained<AnyObject> = msg_send![alloc, initWithTitle: &*close_title, action: sel!(performClose:), keyEquivalent: &*close_key];
            let _: () = msg_send![&app_menu, addItem: &*close_item];
            let _: () = msg_send![&app_item, setSubmenu: &*app_menu];

            let edit_item: Retained<AnyObject> = msg_send![class!(NSMenuItem), new];
            let _: () = msg_send![&menubar, addItem: &*edit_item];
            let edit_title = NSString::from_str("Edit");
            let edit_alloc: Allocated<AnyObject> = msg_send![class!(NSMenu), alloc];
            let edit_menu: Retained<AnyObject> = msg_send![edit_alloc, initWithTitle: &*edit_title];
            for (title, action, key) in [
                ("Cut", sel!(cut:), "x"),
                ("Copy", sel!(copy:), "c"),
                ("Paste", sel!(paste:), "v"),
                ("Select All", sel!(selectAll:), "a"),
            ] {
                let t = NSString::from_str(title);
                let k = NSString::from_str(key);
                let a: Allocated<AnyObject> = msg_send![class!(NSMenuItem), alloc];
                let item: Retained<AnyObject> = msg_send![a, initWithTitle: &*t, action: action, keyEquivalent: &*k];
                let _: () = msg_send![&edit_menu, addItem: &*item];
            }
            let _: () = msg_send![&edit_item, setSubmenu: &*edit_menu];
            let _: () = msg_send![app, setMainMenu: &*menubar];
        }
    }

    pub fn run(site: Site, _profile_dir: &Path) -> Result<Option<String>, Box<dyn std::error::Error>> {
        let _ = SITE.set(site);
        let mtm = MainThreadMarker::new().ok_or("login window must run on main thread")?;
        let app: Retained<AnyObject> = unsafe { msg_send![class!(NSApplication), sharedApplication] };
        // NSApplicationActivationPolicyRegular = 0
        let _: bool = unsafe { msg_send![&app, setActivationPolicy: 0isize] };
        setup_edit_menu(&app);

        let title = NSString::from_str(match site {
            Site::Google => crate::tr!("login-youtube"),
            Site::Spotify => crate::tr!("transfer-sign-in-spotify"),
        });
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(500.0, 720.0));
        let mask = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Resizable | NSWindowStyleMask::Miniaturizable;
        let window: Retained<NSWindow> = unsafe {
            let alloc: Allocated<NSWindow> = msg_send![class!(NSWindow), alloc];
            msg_send![
                alloc,
                initWithContentRect: rect,
                styleMask: mask,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        window.setTitle(&title);
        unsafe {
            let _: () = msg_send![&window, setReleasedWhenClosed: false];
        }
        window.center();
        if std::env::var_os("YTM_LOGIN_TEST").is_some() {
            window.setFrameOrigin(NSPoint::new(-3000.0, 0.0));
        }

        let (webview, cookie_store): (Retained<AnyObject>, Retained<AnyObject>) = unsafe {
            let cfg: Retained<AnyObject> = msg_send![class!(WKWebViewConfiguration), new];
            let store: Retained<AnyObject> = msg_send![class!(WKWebsiteDataStore), nonPersistentDataStore];
            let cookie_store: Retained<AnyObject> = msg_send![&store, httpCookieStore];
            let _: () = msg_send![&cfg, setWebsiteDataStore: &*store];

            let bounds: NSRect = msg_send![&window.contentView().unwrap(), bounds];
            let alloc: Allocated<AnyObject> = msg_send![class!(WKWebView), alloc];
            let wv: Retained<AnyObject> = msg_send![alloc, initWithFrame: bounds, configuration: &*cfg];
            // Autoresize with content view (NSViewWidthSizable | NSViewHeightSizable = 18)
            let _: () = msg_send![&wv, setAutoresizingMask: 18usize];
            let url_str = NSString::from_str(start(site));
            let url: Retained<AnyObject> = msg_send![class!(NSURL), URLWithString: &*url_str];
            let req: Retained<AnyObject> = msg_send![class!(NSURLRequest), requestWithURL: &*url];
            let _: Option<Retained<AnyObject>> = msg_send![&wv, loadRequest: &*req];
            (wv, cookie_store)
        };

        unsafe {
            let view: &objc2_app_kit::NSView = &*(Retained::as_ptr(&webview) as *const objc2_app_kit::NSView);
            window.setContentView(Some(view));
        }
        window.makeKeyAndOrderFront(None);
        unsafe {
            let _: () = msg_send![&app, activateIgnoringOtherApps: true];
        }

        let timeout = std::env::var("YTM_LOGIN_TEST").ok().and_then(|v| v.parse::<u64>().ok()).map(Duration::from_secs);
        let started = Instant::now();
        let mut last_poll = Instant::now() - Duration::from_secs(1);
        let mode = NSString::from_str("kCFRunLoopDefaultMode");

        let _ = mtm;
        loop {
            if let Some(cookie) = FOUND.lock().unwrap().take() {
                window.close();
                return Ok(Some(cookie));
            }
            if !window.isVisible() || timeout.is_some_and(|t| started.elapsed() >= t) {
                window.close();
                return Ok(None);
            }
            if last_poll.elapsed() >= Duration::from_millis(250) {
                last_poll = Instant::now();
                let current_url: Option<String> = unsafe {
                    let u: Option<Retained<AnyObject>> = msg_send![&webview, URL];
                    u.and_then(|u| {
                        let s: Option<Retained<NSString>> = msg_send![&u, absoluteString];
                        s.map(|s| s.to_string())
                    })
                };
                if let Some(src) = current_url
                    && src.starts_with(site.page())
                    && !IN_FLIGHT.swap(true, std::sync::atomic::Ordering::AcqRel)
                {
                    unsafe {
                        let _: () = msg_send![&cookie_store, getAllCookies: (&raw const COOKIE_BLOCK).cast::<c_void>()];
                    }
                }
            }
            unsafe {
                let until: Retained<AnyObject> = msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: 0.1f64];
                let ev: Option<Retained<AnyObject>> = msg_send![
                    &app,
                    nextEventMatchingMask: usize::MAX,
                    untilDate: &*until,
                    inMode: &*mode,
                    dequeue: true
                ];
                if let Some(ev) = ev {
                    let _: () = msg_send![&app, sendEvent: &*ev];
                    let _: () = msg_send![&app, updateWindows];
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_answer;
    use crate::login::Outcome;

    #[test]
    fn the_windows_answers_are_read_and_anything_else_refused() {
        assert!(matches!(parse_answer("cookie SAPISID=x"), Some(Outcome::Cookie(c)) if c == "SAPISID=x"));
        assert!(matches!(parse_answer("cancelled"), Some(Outcome::Cancelled)));
        assert!(matches!(parse_answer("failed no runtime"), Some(Outcome::Failed(e)) if e == "no runtime"));
        assert!(parse_answer("panic").is_none());
    }
}
