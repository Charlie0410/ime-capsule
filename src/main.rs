#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod about;
mod animation;
mod capsule_shape;
mod caret;
mod hooks;
mod i18n;
mod ime;
mod overlay;
mod theme;
mod tray;

use std::cell::RefCell;
use std::process::ExitCode;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DispatchMessageW, GetMessageW, KillTimer, MSG, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SetTimer, TranslateMessage, WM_DESTROY, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_TIMER, WNDCLASSEXW,
};
use windows::core::{PCWSTR, w};

use crate::animation::Phase;
use crate::caret::CaretLocator;
use crate::hooks::{EventHooks, WM_APP_EARLY_DISMISS, WM_APP_IME_CHECK, set_overlay_visible};
use crate::i18n::{Language, load_language, save_language};
use crate::ime::{is_fullscreen_active, query_ime_state};
use crate::overlay::{OVERLAY_CLASS_NAME, OverlayApp};
use crate::tray::{
    CMD_ABOUT, CMD_AUTOSTART, CMD_EXIT, CMD_LANG_EN, CMD_LANG_ZH_HANS, CMD_LANG_ZH_HANT,
    TrayManager, WM_APP_TRAY, add_tray_icon, show_menu, toggle_autostart,
};

const TIMER_DEBOUNCE: usize = 1;
const TIMER_ANIM: usize = 2;
const TIMER_HOLD: usize = 3;
const TIMER_TRAY_RETRY: usize = 4;

const DEBOUNCE_MS: u32 = 40;
const ANIM_INTERVAL_MS: u32 = 16;
const TRAY_RETRY_MS: u32 = 3000;

const STARTUP_ATTEMPTS: u32 = 4;
const STARTUP_RETRY_DELAY: Duration = Duration::from_secs(3);

struct AppState {
    hinstance: HINSTANCE,
    overlay: Box<OverlayApp>,
    caret: CaretLocator,
    tray: TrayManager,
    lang: Language,
    pending_from_hotkey: bool,
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

/// Message Explorer broadcasts when its taskbar is (re)created and tray icons must be re-added.
static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();

/// Runs `f` on the app state. Returns `None` before startup finishes, after shutdown begins,
/// or if a nested message arrives while the state is already borrowed.
fn with_app<R>(f: impl FnOnce(&mut AppState) -> R) -> Option<R> {
    APP.with(|cell| cell.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Retries a startup step that can fail transiently, e.g. while the session is still loading.
fn retry<T>(
    attempts: u32,
    delay: Duration,
    mut step: impl FnMut() -> Result<T, &'static str>,
) -> Result<T, &'static str> {
    let mut attempt = 1;
    loop {
        match step() {
            Err(_) if attempt < attempts => {
                attempt += 1;
                std::thread::sleep(delay);
            }
            result => return result,
        }
    }
}

/// Failures stay silent for the user: a debugger line and a non-zero exit code only.
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            let line: Vec<u16> = format!("ime-capsule: {reason}\n\0")
                .encode_utf16()
                .collect();
            unsafe { OutputDebugStringW(PCWSTR(line.as_ptr())) };
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), &'static str> {
    unsafe {
        // Must be called before creating any window for crisp cross-monitor scaling.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // Enforce single instance.
        let _mutex = CreateMutexW(None, false, w!("Local\\ime-capsule-single-instance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }

        let hinstance: HINSTANCE = GetModuleHandleW(None)
            .map_err(|_| "GetModuleHandleW failed")?
            .into();
        let _ = TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));

        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance,
            lpszClassName: OVERLAY_CLASS_NAME,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err("RegisterClassExW failed");
        }

        let mut overlay = retry(STARTUP_ATTEMPTS, STARTUP_RETRY_DELAY, || {
            OverlayApp::new(hinstance)
        })?;
        overlay.last_reported_state = query_ime_state();
        let hwnd = overlay.hwnd;

        // Before the tray icon appears, so a failed start leaves nothing on screen.
        let _hooks = retry(STARTUP_ATTEMPTS, STARTUP_RETRY_DELAY, || {
            EventHooks::install(hwnd)
        })?;

        let caret = CaretLocator::new();
        let tray = TrayManager::new(hwnd, hinstance);
        let lang = load_language();

        APP.with(|cell| {
            *cell.borrow_mut() = Some(AppState {
                hinstance,
                overlay,
                caret,
                tray,
                lang,
                pending_from_hotkey: false,
            });
        });

        ensure_tray_icon(hwnd);

        let mut msg = MSG::default();
        // GetMessageW returns -1 on error, which must end the loop too.
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Release the borrow before dropping: removing the tray icon can dispatch messages.
        let app = APP.with(|cell| cell.borrow_mut().take());
        drop(app);
    }
    Ok(())
}

/// Adds the tray icon, retrying on a timer while the taskbar is not ready.
fn ensure_tray_icon(hwnd: HWND) {
    let Some(icon) = with_app(|s| s.tray.icon()) else {
        return;
    };
    unsafe {
        if add_tray_icon(hwnd, icon) {
            let _ = KillTimer(Some(hwnd), TIMER_TRAY_RETRY);
        } else {
            let _ = SetTimer(Some(hwnd), TIMER_TRAY_RETRY, TRAY_RETRY_MS, None);
        }
    }
}

fn set_language(lang: Language) {
    save_language(lang);
    with_app(|s| s.lang = lang);
    about::update_language(lang);
}

fn handle_ime_check(state: &mut AppState) {
    let from_hotkey = core::mem::take(&mut state.pending_from_hotkey);

    let Some(new_state) = query_ime_state() else {
        return;
    };

    let now = Instant::now();
    if is_fullscreen_active(state.overlay.hwnd) {
        // Silently sync state and suppress indicator while a fullscreen app is running.
        state.overlay.last_reported_state = Some(new_state);
        if state.overlay.animator.phase() != Phase::Hidden {
            unsafe {
                let _ = KillTimer(Some(state.overlay.hwnd), TIMER_ANIM);
                let _ = KillTimer(Some(state.overlay.hwnd), TIMER_HOLD);
            }
            state.overlay.hide_immediately(now);
            set_overlay_visible(false);
        }
        return;
    }

    // macOS-consistent policy: only show indicator on active hotkey IME switch.
    // Foreground/focus events silently sync internal state without popping up.
    if !from_hotkey {
        state.overlay.last_reported_state = Some(new_state);
        return;
    }

    if state.overlay.last_reported_state == Some(new_state) {
        return;
    }

    state.overlay.last_reported_state = Some(new_state);
    let is_visible = state.overlay.animator.phase() != Phase::Hidden;
    let anchor_opt = if is_visible {
        None
    } else {
        Some(state.caret.locate())
    };
    let phase = state.overlay.show_state(new_state, anchor_opt, now);
    set_overlay_visible(true);
    let hwnd = state.overlay.hwnd;

    match phase {
        Phase::Holding => unsafe {
            // Rapid switch: cancel entrance/exit animation timer and reset hold countdown.
            let _ = KillTimer(Some(hwnd), TIMER_ANIM);
            let hold_ms = state.overlay.animator.hold_duration().as_millis() as u32;
            let _ = SetTimer(Some(hwnd), TIMER_HOLD, hold_ms, None);
        },
        Phase::Entering => unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_HOLD);
            let _ = SetTimer(Some(hwnd), TIMER_ANIM, ANIM_INTERVAL_MS, None);
        },
        Phase::Exiting | Phase::Hidden => {}
    }
}

fn handle_anim_tick(state: &mut AppState) {
    let now = Instant::now();
    let phase = state.overlay.tick_animation(now);
    let hwnd = state.overlay.hwnd;

    match phase {
        Phase::Holding => unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_ANIM);
            let hold_ms = state.overlay.animator.hold_duration().as_millis() as u32;
            let _ = SetTimer(Some(hwnd), TIMER_HOLD, hold_ms, None);
        },
        Phase::Hidden => unsafe {
            set_overlay_visible(false);
            let _ = KillTimer(Some(hwnd), TIMER_ANIM);
            let _ = KillTimer(Some(hwnd), TIMER_HOLD);
        },
        Phase::Entering | Phase::Exiting => {}
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg != 0 && TASKBAR_CREATED.get() == Some(&msg) {
        ensure_tray_icon(hwnd);
        return LRESULT(0);
    }
    match msg {
        WM_APP_IME_CHECK => {
            let is_focus_event = wparam.0 != 0;
            if !is_focus_event {
                with_app(|state| state.pending_from_hotkey = true);
            }
            unsafe {
                let _ = SetTimer(Some(hwnd), TIMER_DEBOUNCE, DEBOUNCE_MS, None);
            }
            LRESULT(0)
        }
        WM_APP_EARLY_DISMISS => {
            with_app(|state| {
                let phase = state.overlay.animator.phase();
                if phase == Phase::Entering || phase == Phase::Holding {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), TIMER_HOLD);
                    }
                    state.overlay.animator.begin_fast_exit(Instant::now());
                    unsafe {
                        let _ = SetTimer(Some(hwnd), TIMER_ANIM, ANIM_INTERVAL_MS, None);
                    }
                }
            });
            LRESULT(0)
        }
        WM_TIMER => {
            let timer_id = wparam.0;
            if timer_id == TIMER_TRAY_RETRY {
                ensure_tray_icon(hwnd);
                return LRESULT(0);
            }
            with_app(|state| match timer_id {
                TIMER_DEBOUNCE => {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), TIMER_DEBOUNCE);
                    }
                    handle_ime_check(state);
                }
                TIMER_ANIM => handle_anim_tick(state),
                TIMER_HOLD => {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), TIMER_HOLD);
                    }
                    state.overlay.animator.begin_exit(Instant::now());
                    unsafe {
                        let _ = SetTimer(Some(hwnd), TIMER_ANIM, ANIM_INTERVAL_MS, None);
                    }
                }
                _ => {}
            });
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            with_app(|state| state.overlay.refresh_theme());
            about::refresh_theme();
            LRESULT(0)
        }
        WM_APP_TRAY => {
            if lparam.0 as u32 == WM_RBUTTONUP {
                // Copy the language out first: the menu's modal loop keeps dispatching messages
                // to this window, so app state must not stay borrowed while it is open.
                let Some(lang) = with_app(|s| s.lang) else {
                    return LRESULT(0);
                };
                let cmd = show_menu(hwnd, lang);
                match cmd {
                    CMD_LANG_ZH_HANS => set_language(Language::ZhHans),
                    CMD_LANG_ZH_HANT => set_language(Language::ZhHant),
                    CMD_LANG_EN => set_language(Language::En),
                    CMD_AUTOSTART => toggle_autostart(),
                    CMD_ABOUT => {
                        if let Some((hinst, lang)) = with_app(|s| (s.hinstance, s.lang)) {
                            about::open_or_focus(hinst, lang);
                        }
                    }
                    CMD_EXIT => unsafe { PostQuitMessage(0) },
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_stops_at_first_success() {
        let mut calls = 0;
        let result = retry(4, Duration::ZERO, || {
            calls += 1;
            if calls == 3 {
                Ok(calls)
            } else {
                Err("not yet")
            }
        });
        assert_eq!(result, Ok(3));
    }

    #[test]
    fn retry_gives_up_after_the_last_attempt() {
        let mut calls = 0;
        let result: Result<(), _> = retry(4, Duration::ZERO, || {
            calls += 1;
            Err("still failing")
        });
        assert_eq!(result, Err("still failing"));
        assert_eq!(calls, 4);
    }
}
