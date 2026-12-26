//! Embedded WebView2 YouTube sign-in fallback.
//!
//! Mirrors Electron's `openSignInWindowEmbedded` (`hybrid-player/src/main/youtube-auth.js:1097-1196`):
//! a 470x740 "Sign in to YouTube" window, dedicated persistent profile, Chrome/Edge UA
//! spoof, google.com/youtube.com/gstatic.com navigation allowlist, 1.5s cookie poll that
//! finishes as soon as a new `LOGIN_INFO`/`SAPISID` token appears, and Google
//! "couldn't sign you in" block-page detection.
//!
//! The same hidden profile reader is reused on startup to regenerate a deleted
//! `cookies.txt` from the persisted WebView2 profile, matching Electron's
//! `writeCookiesFromPartition({ silent: true })` self-heal.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, GetAvailableCoreWebView2BrowserVersionString,
    ICoreWebView2, ICoreWebView2Controller, ICoreWebView2Cookie, ICoreWebView2CookieList,
    ICoreWebView2Environment, ICoreWebView2EnvironmentOptions,
    ICoreWebView2NewWindowRequestedEventArgs, ICoreWebView2Settings2, ICoreWebView2_2,
};
use webview2_com::{
    CoTaskMemPWSTR, CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler,
    GetCookiesCompletedHandler, NavigationStartingEventHandler, NewWindowRequestedEventHandler,
};
use windows::core::{Interface, BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{E_POINTER, E_UNEXPECTED, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::UpdateWindow;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForSystem, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW, SetTimer, ShowWindow,
    TranslateMessage, CW_USEDEFAULT, IDC_ARROW, MSG, SW_SHOW, WM_APP, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_SIZE, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_EX_APPWINDOW, WS_MAXIMIZEBOX,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_THICKFRAME,
};

use crate::youtube_auth::{
    atomic_replace_file, build_netscape_cookie_file, evaluate_cookies_session_state,
    get_cookie_file_path, is_youtube_related_domain, staging_cookie_path, AuthError,
    CompanionAuthController, CompanionAuthState, CookieSessionState, NetscapeCookie,
};

pub const EMBEDDED_WINDOW_TITLE: &str = "Sign in to YouTube";
pub const EMBEDDED_WINDOW_WIDTH_DIP: i32 = 470;
pub const EMBEDDED_WINDOW_HEIGHT_DIP: i32 = 740;
pub const EMBEDDED_COOKIE_POLL_MS: u32 = 1_500;
pub const EMBEDDED_PROFILE_DIR_NAME: &str = "webview2-youtube-auth";
pub const EMBEDDED_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/132.0.0.0 Safari/537.36";

const WINDOW_CLASS_NAME: &str = "HybridPlayerYoutubeEmbeddedAuthWindow";
const POLL_TIMER_ID: usize = 0x4842;
const WM_APP_POPUP_NAVIGATION: u32 = WM_APP + 1;
const SIGNED_OUT_MARKER: &str = ".signed-out";
const BLOCK_DETECT_SCRIPT: &str = r#"(() => { try { const t = String(document.title || ''); const b = String((document.body && document.body.innerText) || '').slice(0, 3000); return (/couldn'?t sign you in/i.test(t) || /This browser or app may not be secure/i.test(b)); } catch (_) { return false; } })()"#;

thread_local! {
    static ACTIVE_SESSION: RefCell<Option<Rc<RefCell<SignInSession>>>> = const { RefCell::new(None) };
    static IN_MESSAGE_LOOP: Cell<bool> = const { Cell::new(false) };
}

fn is_auth_login_cookie_name(name: &str) -> bool {
    matches!(name, "LOGIN_INFO" | "SAPISID" | "__Secure-3PSID")
}

/// Directory of the persistent WebView2 profile used by the embedded sign-in window.
pub fn get_embedded_auth_profile_dir(user_data_dir: &Path) -> PathBuf {
    user_data_dir.join(EMBEDDED_PROFILE_DIR_NAME)
}

/// Leaves a marker so a failed profile deletion during sign-out cannot resurrect the
/// session via the startup self-heal on the next launch.
pub(crate) fn mark_embedded_profile_signed_out(user_data_dir: &Path) {
    let dir = get_embedded_auth_profile_dir(user_data_dir);
    let _ = fs::create_dir_all(&dir);
    let _ = fs::write(dir.join(SIGNED_OUT_MARKER), b"signed out");
}

/// Startup self-heal is only allowed for an existing profile that was not explicitly
/// signed out.
fn embedded_profile_can_self_heal(profile_dir: &Path) -> bool {
    profile_dir.is_dir() && !profile_dir.join(SIGNED_OUT_MARKER).is_file()
}

/// Returns true when the Evergreen WebView2 runtime is installed and usable.
pub fn is_webview2_runtime_available() -> bool {
    unsafe {
        let mut version = PWSTR::null();
        let result = GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version);
        if !version.is_null() {
            drop(CoTaskMemPWSTR::from(version));
        }
        result.is_ok()
    }
}

/// URL allowlist matching Electron's `isAllowedAuthNavigationUrl`:
/// only HTTPS URLs on google.com / youtube.com / gstatic.com (and subdomains) may load.
pub fn is_allowed_auth_navigation_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    const BASES: [&str; 3] = ["google.com", "youtube.com", "gstatic.com"];
    BASES
        .iter()
        .any(|base| host == *base || host.ends_with(&format!(".{base}")))
}

/// Runs a closure on a dedicated STA Win32 thread (never on Tokio's reused blocking pool)
/// so COM apartment state and Win32 thread message queues (`WM_QUIT`) never pollute pooled threads.
async fn run_on_dedicated_sta_thread<F, T>(name: &str, f: F) -> Result<T, AuthError>
where
    F: FnOnce() -> Result<T, AuthError> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            let res =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| {
                    Err(AuthError::WebView2(
                        "embedded sign-in STA thread panicked".to_string(),
                    ))
                });
            let _ = tx.send(res);
        })
        .map_err(|e| AuthError::WebView2(format!("failed to spawn WebView2 STA thread: {e}")))?;

    rx.await
        .map_err(|e| AuthError::WebView2(format!("WebView2 STA worker cancelled: {e}")))?
}

/// Runs Electron's embedded BrowserWindow sign-in flow on top of WebView2.
pub async fn run_embedded_youtube_sign_in(
    user_data_dir: &Path,
    controller: Arc<CompanionAuthController>,
    switch_account: bool,
) -> Result<CookieSessionState, AuthError> {
    if !is_webview2_runtime_available() {
        let err = AuthError::WebView2Unavailable;
        controller.set_state(CompanionAuthState::Error(err.to_string()));
        return Err(err);
    }
    let dir = user_data_dir.to_path_buf();
    let profile_dir = get_embedded_auth_profile_dir(&dir);
    if profile_dir.join(SIGNED_OUT_MARKER).is_file() {
        // A previous sign-out could not delete the locked profile; remove it before reusing
        // so a stale session cannot be resurrected. Fail closed if still locked.
        if let Err(err) = fs::remove_dir_all(&profile_dir) {
            if profile_dir.join(SIGNED_OUT_MARKER).is_file() {
                let auth_err = AuthError::WebView2(format!(
                    "previous signed-out WebView2 profile could not be cleared: {err}"
                ));
                controller.set_state(CompanionAuthState::Error(auth_err.to_string()));
                return Err(auth_err);
            }
        }
    }
    let controller_for_worker = Arc::clone(&controller);
    let result = run_on_dedicated_sta_thread("hybrid-webview2-signin", move || {
        run_sign_in_window(&profile_dir, controller_for_worker, switch_account)
    })
    .await?;

    finish_with_outcome(user_data_dir, &controller, result)
}

/// Re-exports authenticated cookies from the persisted WebView2 profile without showing
/// a window. Used by the startup `cookies.txt` self-heal.
pub async fn export_cookies_from_webview2_profile(
    user_data_dir: &Path,
) -> Result<Vec<NetscapeCookie>, AuthError> {
    if !is_webview2_runtime_available() {
        return Err(AuthError::WebView2Unavailable);
    }
    let profile_dir = get_embedded_auth_profile_dir(user_data_dir);
    if !embedded_profile_can_self_heal(&profile_dir) {
        return Err(AuthError::WebView2(
            "embedded profile missing or signed out".to_string(),
        ));
    }
    run_on_dedicated_sta_thread("hybrid-webview2-export", move || {
        read_profile_cookies(&profile_dir)
    })
    .await
}

fn finish_with_outcome(
    user_data_dir: &Path,
    controller: &CompanionAuthController,
    outcome: SignInOutcome,
) -> Result<CookieSessionState, AuthError> {
    let cookie_path = get_cookie_file_path(user_data_dir);
    match outcome {
        SignInOutcome::Complete(cookies) => {
            let state = evaluate_cookies_session_state(&cookies, cookie_path.is_file());
            if state.logged_in {
                let text = build_netscape_cookie_file(&cookies);
                let staging = staging_cookie_path(user_data_dir, "webview2");
                if let Err(e) = fs::write(&staging, text)
                    .and_then(|()| atomic_replace_file(&staging, &cookie_path))
                {
                    let _ = fs::remove_file(&staging);
                    let err = AuthError::Io(e);
                    controller.set_state(CompanionAuthState::Error(err.to_string()));
                    return Err(err);
                }
                let saved = evaluate_cookies_session_state(
                    &cookies,
                    get_cookie_file_path(user_data_dir).is_file(),
                );
                controller.set_state(CompanionAuthState::Complete {
                    cookie_count: saved.cookie_count,
                    logged_in: saved.logged_in,
                });
                Ok(saved)
            } else {
                // Never overwrite a valid cookies.txt with an unauthenticated session.
                controller.set_state(CompanionAuthState::Complete {
                    cookie_count: state.cookie_count,
                    logged_in: false,
                });
                Ok(state)
            }
        }
        SignInOutcome::Cancelled => {
            controller.set_state(CompanionAuthState::Cancelled);
            Ok(CookieSessionState {
                exists: cookie_path.is_file(),
                logged_in: false,
                has_youtube_cookies: false,
                cookie_count: 0,
            })
        }
    }
}

enum SignInOutcome {
    Complete(Vec<NetscapeCookie>),
    Cancelled,
}

struct SignInSession {
    hwnd: HWND,
    webview: ICoreWebView2,
    controller: ICoreWebView2Controller,
    auth: Arc<CompanionAuthController>,
    initial_auth_tokens: HashSet<String>,
    last_cookies: Vec<NetscapeCookie>,
    last_logged_in: bool,
    new_login_token_seen: bool,
    cookie_poll_pending: bool,
    block_check_pending: bool,
    blocked_notified: bool,
    pending_popup_url: Option<String>,
    finished: bool,
    outcome: Option<SignInOutcome>,
}

impl SignInSession {
    fn new(
        hwnd: HWND,
        webview: ICoreWebView2,
        controller: ICoreWebView2Controller,
        auth: Arc<CompanionAuthController>,
        initial_auth_tokens: HashSet<String>,
    ) -> Self {
        Self {
            hwnd,
            webview,
            controller,
            auth,
            initial_auth_tokens,
            last_cookies: Vec::new(),
            last_logged_in: false,
            new_login_token_seen: false,
            cookie_poll_pending: false,
            block_check_pending: false,
            blocked_notified: false,
            pending_popup_url: None,
            finished: false,
            outcome: None,
        }
    }
}

unsafe extern "system" fn auth_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match message {
        WM_TIMER if wparam.0 == POLL_TIMER_ID => {
            poll_active_session();
            LRESULT(0)
        }
        WM_APP_POPUP_NAVIGATION => {
            navigate_pending_popup();
            LRESULT(0)
        }
        WM_SIZE => {
            apply_session_bounds();
            LRESULT(0)
        }
        WM_CLOSE => {
            if !finish_session_from_user_close() {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            if IN_MESSAGE_LOOP.with(|flag| flag.get()) {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }))
    .unwrap_or_else(|_| DefWindowProcW(hwnd, message, wparam, lparam))
}

fn active_session() -> Option<Rc<RefCell<SignInSession>>> {
    ACTIVE_SESSION.with(|slot| slot.borrow().clone())
}

fn defer_popup_navigation(url: String) {
    ACTIVE_SESSION.with(|slot| {
        let session = slot.borrow().clone();
        let Some(session) = session else {
            return;
        };
        let Ok(mut s) = session.try_borrow_mut() else {
            return;
        };
        if s.finished {
            return;
        }
        s.pending_popup_url = Some(url);
        let hwnd = s.hwnd;
        drop(s);
        let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_POPUP_NAVIGATION, WPARAM(0), LPARAM(0)) };
    });
}

fn navigate_pending_popup() {
    let Some(session) = active_session() else {
        return;
    };
    let (webview, target) = {
        let mut s = match session.try_borrow_mut() {
            Ok(s) => s,
            Err(_) => return,
        };
        if s.finished {
            return;
        }
        let Some(target) = s.pending_popup_url.take() else {
            return;
        };
        (s.webview.clone(), target)
    };
    if is_allowed_auth_navigation_url(&target) {
        let target_wide = wide(&target);
        let _ = unsafe { webview.Navigate(PCWSTR::from_raw(target_wide.as_ptr())) };
    }
}

fn poll_active_session() {
    let Some(session) = active_session() else {
        return;
    };
    let (finished, cancel_requested) = {
        let s = session.borrow();
        (s.finished, s.auth.is_cancel_requested())
    };
    if finished {
        return;
    }
    if cancel_requested {
        finish_session(&session, SignInOutcome::Cancelled);
        return;
    }

    let (webview, start_cookie_poll, start_block_check) = {
        let mut s = session.borrow_mut();
        if s.finished {
            return;
        }
        let mut start_cookie_poll = false;
        if !s.cookie_poll_pending {
            s.cookie_poll_pending = true;
            start_cookie_poll = true;
        }
        let mut start_block_check = false;
        if !s.block_check_pending {
            s.block_check_pending = true;
            start_block_check = true;
        }
        (s.webview.clone(), start_cookie_poll, start_block_check)
    };

    if start_cookie_poll {
        let handler_session = Rc::clone(&session);
        let handler = GetCookiesCompletedHandler::create(Box::new(move |error_code, cookies| {
            let result = match error_code {
                Ok(()) => Ok(cookies_to_netscape(cookies.as_ref())),
                Err(err) => Err(err.to_string()),
            };
            handle_cookie_poll_result(&handler_session, result);
            Ok(())
        }));
        let issued = unsafe {
            webview
                .cast::<ICoreWebView2_2>()
                .and_then(|wv| wv.CookieManager())
                .and_then(|manager| manager.GetCookies(PCWSTR::null(), &handler))
        };
        if issued.is_err() {
            if let Ok(mut s) = session.try_borrow_mut() {
                s.cookie_poll_pending = false;
            }
        }
    }

    if start_block_check {
        let handler_session = Rc::clone(&session);
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |error_code, result| {
            let blocked =
                error_code.is_ok() && serde_json::from_str::<bool>(&result).unwrap_or(false);
            handle_block_check_result(&handler_session, blocked);
            Ok(())
        }));
        let script_wide = wide(BLOCK_DETECT_SCRIPT);
        if unsafe { webview.ExecuteScript(PCWSTR::from_raw(script_wide.as_ptr()), &handler) }
            .is_err()
        {
            if let Ok(mut s) = session.try_borrow_mut() {
                s.block_check_pending = false;
            }
        }
    }
}

fn handle_cookie_poll_result(
    session: &Rc<RefCell<SignInSession>>,
    result: Result<Vec<NetscapeCookie>, String>,
) {
    let mut s = match session.try_borrow_mut() {
        Ok(s) => s,
        Err(_) => return,
    };
    s.cookie_poll_pending = false;
    if s.finished {
        return;
    }
    let Ok(cookies) = result else {
        return;
    };
    let logged_in = cookies_are_authenticated(&cookies);
    let has_new_token = cookies.iter().any(|c| {
        is_auth_login_cookie_name(c.name.as_str())
            && !s
                .initial_auth_tokens
                .contains(&format!("{}:{}", c.name, c.value))
    });
    s.last_logged_in = logged_in;
    s.new_login_token_seen = has_new_token;
    s.last_cookies = cookies.clone();
    if logged_in && has_new_token {
        drop(s);
        finish_session(session, SignInOutcome::Complete(cookies));
    }
}

fn handle_block_check_result(session: &Rc<RefCell<SignInSession>>, blocked: bool) {
    let mut s = match session.try_borrow_mut() {
        Ok(s) => s,
        Err(_) => return,
    };
    s.block_check_pending = false;
    if s.finished || !blocked || s.blocked_notified {
        return;
    }
    s.blocked_notified = true;
    s.auth.set_state(CompanionAuthState::Blocked);
}

fn finish_session_from_user_close() -> bool {
    let Some(session) = active_session() else {
        return false;
    };
    let outcome = {
        let s = match session.try_borrow() {
            Ok(s) => s,
            Err(_) => return false,
        };
        if s.finished {
            return false;
        }
        if s.new_login_token_seen && s.last_logged_in && !s.last_cookies.is_empty() {
            SignInOutcome::Complete(s.last_cookies.clone())
        } else {
            SignInOutcome::Cancelled
        }
    };
    finish_session(&session, outcome);
    true
}

fn finish_session(session: &Rc<RefCell<SignInSession>>, outcome: SignInOutcome) {
    let hwnd = {
        let mut s = match session.try_borrow_mut() {
            Ok(s) => s,
            Err(_) => return,
        };
        if s.finished {
            return;
        }
        s.finished = true;
        s.outcome = Some(outcome);
        s.hwnd
    };
    unsafe {
        let _ = KillTimer(Some(hwnd), POLL_TIMER_ID);
        let _ = DestroyWindow(hwnd);
    }
}

fn apply_session_bounds() {
    let Some(session) = active_session() else {
        return;
    };
    let Ok(s) = session.try_borrow() else {
        return;
    };
    if s.finished {
        return;
    }
    let mut rect = RECT::default();
    if unsafe { GetClientRect(s.hwnd, &mut rect) }.is_ok() {
        let bounds = RECT {
            left: 0,
            top: 0,
            right: rect.right,
            bottom: rect.bottom,
        };
        let _ = unsafe { s.controller.SetBounds(bounds) };
    }
}

fn run_sign_in_window(
    profile_dir: &Path,
    auth: Arc<CompanionAuthController>,
    switch_account: bool,
) -> Result<SignInOutcome, AuthError> {
    let com_initialized = unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        hr.is_ok()
    };

    let result = (|| -> Result<SignInOutcome, AuthError> {
        fs::create_dir_all(profile_dir)?;
        let hwnd = create_auth_window(Some(EMBEDDED_WINDOW_TITLE))?;
        let flow = (|| -> Result<SignInOutcome, AuthError> {
            let environment = create_environment(profile_dir)?;
            let controller = create_controller(&environment, hwnd)?;
            let webview = unsafe { controller.CoreWebView2() }.map_err(webview_error)?;
            configure_webview(&webview)?;

            let initial_tokens = initial_auth_tokens(&webview);
            let session = Rc::new(RefCell::new(SignInSession::new(
                hwnd,
                webview.clone(),
                controller,
                Arc::clone(&auth),
                initial_tokens,
            )));
            install_navigation_guards(&webview)?;
            ACTIVE_SESSION.with(|slot| {
                *slot.borrow_mut() = Some(Rc::clone(&session));
            });

            let url = if switch_account {
                crate::youtube_auth::ACCOUNT_CHOOSER_URL
            } else {
                crate::youtube_auth::SIGNIN_URL
            };
            let url_wide = wide(url);
            unsafe {
                webview
                    .Navigate(PCWSTR::from_raw(url_wide.as_ptr()))
                    .map_err(webview_error)?;
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = UpdateWindow(hwnd);
                let _ = SetFocus(Some(hwnd));
                if SetTimer(Some(hwnd), POLL_TIMER_ID, EMBEDDED_COOKIE_POLL_MS, None) == 0 {
                    return Err(AuthError::WebView2(
                        "failed to start embedded sign-in cookie polling timer".into(),
                    ));
                }
            }
            IN_MESSAGE_LOOP.with(|flag| flag.set(true));
            run_message_loop();
            IN_MESSAGE_LOOP.with(|flag| flag.set(false));

            let session = ACTIVE_SESSION.with(|slot| slot.borrow_mut().take());
            if let Some(session) = session {
                let outcome = session.borrow_mut().outcome.take();
                let controller = session.borrow().controller.clone();
                let _ = unsafe { controller.Close() };
                drop(session);
                Ok(outcome.unwrap_or(SignInOutcome::Cancelled))
            } else {
                Ok(SignInOutcome::Cancelled)
            }
        })();
        unsafe {
            let _ = KillTimer(Some(hwnd), POLL_TIMER_ID);
        }
        if flow.is_err() {
            let session = ACTIVE_SESSION.with(|slot| slot.borrow_mut().take());
            if let Some(session) = session {
                if let Ok(session) = session.try_borrow() {
                    let _ = unsafe { session.controller.Close() };
                }
            }
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        flow
    })();

    if com_initialized {
        unsafe {
            CoUninitialize();
        }
    }
    result
}

fn read_profile_cookies(profile_dir: &Path) -> Result<Vec<NetscapeCookie>, AuthError> {
    let com_initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    let result = (|| -> Result<Vec<NetscapeCookie>, AuthError> {
        let hwnd = create_auth_window(None)?;
        let flow = (|| -> Result<Vec<NetscapeCookie>, AuthError> {
            let environment = create_environment(profile_dir)?;
            let controller = create_controller(&environment, hwnd)?;
            let webview = unsafe { controller.CoreWebView2() }.map_err(webview_error)?;
            let cookies = fetch_all_cookies_blocking(&webview);
            let _ = unsafe { controller.Close() };
            cookies
        })();
        let _ = unsafe { DestroyWindow(hwnd) };
        flow
    })();
    if com_initialized {
        unsafe {
            CoUninitialize();
        }
    }
    result
}

fn create_auth_window(title: Option<&str>) -> Result<HWND, AuthError> {
    let class_name = wide(WINDOW_CLASS_NAME);
    let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(auth_window_proc),
        hInstance: hinstance.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
        ..Default::default()
    };
    let atom = unsafe { RegisterClassW(&wc) };
    if atom == 0 {
        let last = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if last != 1410 {
            return Err(AuthError::WebView2(format!(
                "RegisterClassW failed with error {last}"
            )));
        }
    }

    let style =
        WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
    let ex_style = WS_EX_APPWINDOW;
    let dpi = unsafe { GetDpiForSystem() }.max(96);
    let scale = |dip: i32| (dip * dpi as i32) / 96;
    let mut win_rect = RECT {
        left: 0,
        top: 0,
        right: scale(EMBEDDED_WINDOW_WIDTH_DIP),
        bottom: scale(EMBEDDED_WINDOW_HEIGHT_DIP),
    };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut win_rect, style, false, ex_style, dpi);
    }
    let title_wide = wide(title.unwrap_or(""));
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            PCWSTR::from_raw(class_name.as_ptr()),
            PCWSTR::from_raw(title_wide.as_ptr()),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            win_rect.right - win_rect.left,
            win_rect.bottom - win_rect.top,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    }
    .map_err(webview_error)?;
    Ok(hwnd)
}

fn create_environment(profile_dir: &Path) -> Result<ICoreWebView2Environment, AuthError> {
    let profile_wide = wide(&profile_dir.to_string_lossy());
    let options = CoreWebView2EnvironmentOptions::default();
    let (tx, rx) = mpsc::channel();
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            PCWSTR::from_raw(profile_wide.as_ptr()),
            &ICoreWebView2EnvironmentOptions::from(options),
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                move |error_code, environment| {
                    let result = (|| {
                        error_code?;
                        environment.ok_or_else(|| windows::core::Error::from(E_POINTER))
                    })();
                    tx.send(result)
                        .map_err(|_| windows::core::Error::from(E_UNEXPECTED))
                },
            )),
        )
        .map_err(webview_error)?;
        webview2_com::wait_with_pump(rx).map_err(|e| AuthError::WebView2(e.to_string()))?
    }
    .map_err(webview_error)
}

fn create_controller(
    environment: &ICoreWebView2Environment,
    hwnd: HWND,
) -> Result<ICoreWebView2Controller, AuthError> {
    let (tx, rx) = mpsc::channel();
    unsafe {
        environment
            .CreateCoreWebView2Controller(
                hwnd,
                &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                    move |error_code, controller| {
                        let result = (|| {
                            error_code?;
                            controller.ok_or_else(|| windows::core::Error::from(E_POINTER))
                        })();
                        tx.send(result)
                            .map_err(|_| windows::core::Error::from(E_UNEXPECTED))
                    },
                )),
            )
            .map_err(webview_error)?;
        let controller =
            webview2_com::wait_with_pump(rx).map_err(|e| AuthError::WebView2(e.to_string()))?;
        let controller = controller.map_err(webview_error)?;
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect).map_err(webview_error)?;
        controller
            .SetBounds(RECT {
                left: 0,
                top: 0,
                right: rect.right,
                bottom: rect.bottom,
            })
            .map_err(webview_error)?;
        controller.SetIsVisible(true).map_err(webview_error)?;
        Ok(controller)
    }
}

fn configure_webview(webview: &ICoreWebView2) -> Result<(), AuthError> {
    unsafe {
        let settings = webview.Settings().map_err(webview_error)?;
        settings
            .SetAreDefaultContextMenusEnabled(false)
            .map_err(webview_error)?;
        settings
            .SetAreDevToolsEnabled(false)
            .map_err(webview_error)?;
        settings
            .SetIsStatusBarEnabled(false)
            .map_err(webview_error)?;
        settings
            .SetIsZoomControlEnabled(false)
            .map_err(webview_error)?;
        if let Ok(settings2) = settings.cast::<ICoreWebView2Settings2>() {
            let ua = wide(EMBEDDED_USER_AGENT);
            settings2
                .SetUserAgent(PCWSTR::from_raw(ua.as_ptr()))
                .map_err(webview_error)?;
        }
    }
    Ok(())
}

fn install_navigation_guards(webview: &ICoreWebView2) -> Result<(), AuthError> {
    let mut nav_token = 0i64;
    let mut popup_token = 0i64;
    unsafe {
        webview
            .add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(|_sender, args| {
                    if let Some(args) = args {
                        let mut uri = PWSTR::null();
                        if args.Uri(&mut uri).is_ok() {
                            let uri = CoTaskMemPWSTR::from(uri).to_string();
                            if !is_allowed_auth_navigation_url(&uri) {
                                let _ = args.SetCancel(true);
                            }
                        }
                    }
                    Ok(())
                })),
                &mut nav_token,
            )
            .map_err(webview_error)?;

        webview
            .add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(
                    |_sender: Option<ICoreWebView2>,
                     args: Option<ICoreWebView2NewWindowRequestedEventArgs>| {
                        if let Some(args) = args {
                            let mut uri = PWSTR::null();
                            let mut target = String::new();
                            if args.Uri(&mut uri).is_ok() {
                                target = CoTaskMemPWSTR::from(uri).to_string();
                            }
                            let _ = args.SetHandled(true);
                            if !target.is_empty() && is_allowed_auth_navigation_url(&target) {
                                // Electron defers with `setImmediate` before loading the
                                // popup URL in the sign-in window.
                                defer_popup_navigation(target);
                            }
                        }
                        Ok(())
                    },
                )),
                &mut popup_token,
            )
            .map_err(webview_error)?;
    }
    Ok(())
}

fn initial_auth_tokens(webview: &ICoreWebView2) -> HashSet<String> {
    let mut tokens = HashSet::new();
    if let Ok(cookies) = fetch_all_cookies_blocking(webview) {
        for cookie in cookies {
            if is_auth_login_cookie_name(cookie.name.as_str()) {
                tokens.insert(format!("{}:{}", cookie.name, cookie.value));
            }
        }
    }
    tokens
}

fn fetch_all_cookies_blocking(webview: &ICoreWebView2) -> Result<Vec<NetscapeCookie>, AuthError> {
    let (tx, rx) = mpsc::channel();
    let handler = GetCookiesCompletedHandler::create(Box::new(move |error_code, cookies| {
        let result = match error_code {
            Ok(()) => Ok(cookies_to_netscape(cookies.as_ref())),
            Err(err) => Err(err.to_string()),
        };
        tx.send(result)
            .map_err(|_| windows::core::Error::from(E_UNEXPECTED))
    }));
    unsafe {
        let manager = webview
            .cast::<ICoreWebView2_2>()
            .and_then(|wv| wv.CookieManager())
            .map_err(webview_error)?;
        manager
            .GetCookies(PCWSTR::null(), &handler)
            .map_err(webview_error)?;
        webview2_com::wait_with_pump(rx)
            .map_err(|e| AuthError::WebView2(e.to_string()))?
            .map_err(AuthError::WebView2)
    }
}

fn cookies_to_netscape(list: Option<&ICoreWebView2CookieList>) -> Vec<NetscapeCookie> {
    let mut out = Vec::new();
    let Some(list) = list else {
        return out;
    };
    let mut count = 0u32;
    if unsafe { list.Count(&mut count) }.is_err() {
        return out;
    }
    for index in 0..count {
        let Ok(cookie) = (unsafe { list.GetValueAtIndex(index) }) else {
            continue;
        };
        if let Some(converted) = cookie_to_netscape(&cookie) {
            out.push(converted);
        }
    }
    out
}

fn cookie_to_netscape(cookie: &ICoreWebView2Cookie) -> Option<NetscapeCookie> {
    let name = cookie_string(|out| unsafe { cookie.Name(out) })?;
    let value = cookie_string(|out| unsafe { cookie.Value(out) })?;
    let domain = cookie_string(|out| unsafe { cookie.Domain(out) })?;
    if name.is_empty() || !is_youtube_related_domain(&domain) {
        return None;
    }
    let path = cookie_string(|out| unsafe { cookie.Path(out) }).unwrap_or_else(|| "/".to_string());
    let mut expires = 0.0f64;
    let _ = unsafe { cookie.Expires(&mut expires) };
    let mut is_session = BOOL(0);
    let _ = unsafe { cookie.IsSession(&mut is_session) };
    let mut is_secure = BOOL(0);
    let _ = unsafe { cookie.IsSecure(&mut is_secure) };
    let session = is_session.as_bool() || !(expires.is_finite() && expires > 0.0);
    Some(NetscapeCookie {
        name,
        value,
        host_only: !domain.starts_with('.'),
        domain,
        path,
        secure: is_secure.as_bool(),
        session,
        expiration_date: if session {
            None
        } else {
            Some(expires.floor() as i64)
        },
    })
}

fn cookie_string(fetch: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> Option<String> {
    let mut value = PWSTR::null();
    fetch(&mut value).ok()?;
    if value.is_null() {
        return Some(String::new());
    }
    Some(CoTaskMemPWSTR::from(value).to_string())
}

fn cookies_are_authenticated(cookies: &[NetscapeCookie]) -> bool {
    evaluate_cookies_session_state(cookies, false).logged_in
}

fn run_message_loop() {
    let mut msg = MSG::default();
    loop {
        let result = unsafe { GetMessageW(&mut msg, None, 0, 0).0 };
        match result {
            -1 => break,
            0 => break,
            _ => unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            },
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn webview_error(error: windows::core::Error) -> AuthError {
    AuthError::WebView2(error.to_string())
}

/// Poll delay helper used by tests.
pub fn embedded_cookie_poll_interval() -> Duration {
    Duration::from_millis(EMBEDDED_COOKIE_POLL_MS as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_matches_electron_rules() {
        assert!(is_allowed_auth_navigation_url(
            "https://accounts.google.com/ServiceLogin?service=youtube"
        ));
        assert!(is_allowed_auth_navigation_url(
            "https://www.youtube.com/signin?action_handle_signin=true"
        ));
        assert!(is_allowed_auth_navigation_url(
            "https://ssl.gstatic.com/accounts/ui/logo.png"
        ));
        assert!(!is_allowed_auth_navigation_url("http://youtube.com/"));
        assert!(!is_allowed_auth_navigation_url("https://example.com/"));
        assert!(!is_allowed_auth_navigation_url(
            "https://google.com.evil.example/"
        ));
        assert!(!is_allowed_auth_navigation_url(
            "file:///C:/Windows/System32"
        ));
        assert!(!is_allowed_auth_navigation_url("javascript:alert(1)"));
        assert!(!is_allowed_auth_navigation_url("not a url"));
    }

    #[test]
    fn embedded_profile_is_scoped_under_user_data() {
        let base = Path::new("C:/data");
        assert_eq!(
            get_embedded_auth_profile_dir(base),
            base.join(EMBEDDED_PROFILE_DIR_NAME)
        );
        assert_eq!(embedded_cookie_poll_interval(), Duration::from_millis(1500));
    }

    #[test]
    fn cookie_conversion_keeps_only_youtube_domains() {
        // The converter is exercised end-to-end by the WebView2 flow; here we only
        // verify the domain filter and Netscape formatting contract.
        let cookie = NetscapeCookie {
            name: "LOGIN_INFO".into(),
            value: "token".into(),
            domain: ".youtube.com".into(),
            host_only: false,
            path: "/".into(),
            secure: true,
            session: false,
            expiration_date: Some(4_102_444_800),
        };
        assert!(is_youtube_related_domain(&cookie.domain));
        let text = build_netscape_cookie_file(&[cookie]);
        assert!(text.contains(".youtube.com\tTRUE\t/\tTRUE\t4102444800\tLOGIN_INFO\ttoken"));
    }

    #[test]
    fn signed_out_marker_blocks_startup_self_heal() {
        let root = std::env::temp_dir().join(format!(
            "hybrid-webview2-marker-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let profile = get_embedded_auth_profile_dir(&root);
        assert!(!embedded_profile_can_self_heal(&profile));

        fs::create_dir_all(&profile).unwrap();
        assert!(embedded_profile_can_self_heal(&profile));

        mark_embedded_profile_signed_out(&root);
        assert!(profile.join(SIGNED_OUT_MARKER).is_file());
        assert!(!embedded_profile_can_self_heal(&profile));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn embedded_flow_requires_a_new_login_token() {
        let future = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64
            + 3_600;
        let login = NetscapeCookie {
            name: "LOGIN_INFO".into(),
            value: "new-token".into(),
            domain: ".youtube.com".into(),
            host_only: false,
            path: "/".into(),
            secure: true,
            session: false,
            expiration_date: Some(future),
        };
        assert!(cookies_are_authenticated(std::slice::from_ref(&login)));

        let mut initial_tokens = HashSet::new();
        initial_tokens.insert("LOGIN_INFO:new-token".to_string());
        let has_new = |cookies: &[NetscapeCookie], initial: &HashSet<String>| {
            cookies.iter().any(|c| {
                is_auth_login_cookie_name(c.name.as_str())
                    && !initial.contains(&format!("{}:{}", c.name, c.value))
            })
        };
        assert!(!has_new(std::slice::from_ref(&login), &initial_tokens));

        let secure_3psid = NetscapeCookie {
            name: "__Secure-3PSID".into(),
            value: "new-3psid".into(),
            domain: ".youtube.com".into(),
            host_only: false,
            path: "/".into(),
            secure: true,
            session: false,
            expiration_date: Some(future),
        };
        assert!(has_new(&[secure_3psid], &initial_tokens));

        let visitor = NetscapeCookie {
            name: "SOCS".into(),
            value: "visitor".into(),
            domain: ".youtube.com".into(),
            host_only: false,
            path: "/".into(),
            secure: true,
            session: false,
            expiration_date: Some(future),
        };
        assert!(!cookies_are_authenticated(&[visitor]));
    }

    /// Manual smoke test: creates a hidden WebView2 controller on a fresh profile and
    /// verifies the cookie manager used by the startup self-heal can be read.
    #[test]
    #[ignore = "manual WebView2 smoke test; creates a hidden profile"]
    fn webview2_hidden_profile_export_reads_empty_cookies() {
        if !is_webview2_runtime_available() {
            eprintln!("WebView2 runtime not installed; skipping");
            return;
        }
        let root = std::env::temp_dir().join(format!(
            "hybrid-webview2-export-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(get_embedded_auth_profile_dir(&root)).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let cookies = rt
            .block_on(export_cookies_from_webview2_profile(&root))
            .expect("hidden profile cookie export should succeed");
        assert!(cookies.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    /// Manual smoke test: opens the real embedded WebView2 sign-in window for ~3s,
    /// cancels it from another thread, and verifies no cookie file is written.
    #[test]
    #[ignore = "manual WebView2 smoke test; opens and closes the embedded sign-in window"]
    fn webview2_embedded_window_opens_and_cancels() {
        if !is_webview2_runtime_available() {
            eprintln!("WebView2 runtime not installed; skipping");
            return;
        }
        let root = std::env::temp_dir().join(format!(
            "hybrid-webview2-smoke-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let controller = Arc::new(CompanionAuthController::new());
        let cancel_handle = controller.handle();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            cancel_handle.request_cancel();
        });

        let rt = tokio::runtime::Runtime::new().unwrap();
        let state = rt
            .block_on(run_embedded_youtube_sign_in(
                &root,
                Arc::clone(&controller),
                false,
            ))
            .expect("embedded sign-in session should close cleanly");
        assert!(!state.logged_in);
        assert!(!get_cookie_file_path(&root).exists());
        assert!(matches!(
            controller.handle().state(),
            CompanionAuthState::Cancelled
        ));

        let _ = fs::remove_dir_all(&root);
    }
}
