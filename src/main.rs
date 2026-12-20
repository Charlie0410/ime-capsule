#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod about;
mod animation;
mod caret;
mod hooks;
mod i18n;
mod ime;
mod overlay;
mod theme;
mod tray;

use std::cell::RefCell;
use std::time::Instant;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DispatchMessageW, GetMessageW, KillTimer, MSG, PostQuitMessage,
    RegisterClassExW, SetTimer, TranslateMessage, WM_DESTROY, WM_RBUTTONUP, WM_SETTINGCHANGE,
    WM_TIMER, WNDCLASSEXW,
};
use windows::core::w;

use crate::animation::Phase;
use crate::caret::CaretLocator;
use crate::hooks::{EventHooks, WM_APP_EARLY_DISMISS, WM_APP_IME_CHECK, set_overlay_visible};
use crate::i18n::{Language, load_language, save_language};
use crate::ime::{is_fullscreen_active, query_ime_state};
use crate::overlay::{OVERLAY_CLASS_NAME, OverlayApp};
use crate::tray::{
    CMD_ABOUT, CMD_AUTOSTART, CMD_EXIT, CMD_LANG_EN, CMD_LANG_ZH_HANS, CMD_LANG_ZH_HANT,
    TrayManager, WM_APP_TRAY, toggle_autostart,
};

const TIMER_DEBOUNCE: usize = 1;
const TIMER_ANIM: usize = 2;
const TIMER_HOLD: usize = 3;

const DEBOUNCE_MS: u32 = 40;
const ANIM_INTERVAL_MS: u32 = 16;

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

fn main() {
    unsafe {
        // Must be called before creating any window for crisp cross-monitor scaling.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // Enforce single instance.
        let _mutex = CreateMutexW(None, false, w!("Local\\ime-capsule-single-instance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }

        let hinstance = match GetModuleHandleW(None) {
            Ok(h) => h.into(),
            Err(_) => return,
        };

        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance,
            lpszClassName: OVERLAY_CLASS_NAME,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return;
        }

        let mut overlay = match OverlayApp::new(hinstance, Some(wnd_proc)) {
            Ok(o) => o,
            Err(_) => return,
        };
        overlay.last_reported_state = query_ime_state();
        let hwnd = overlay.hwnd;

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

        let _hooks = match EventHooks::install(hwnd) {
            Ok(h) => h,
            Err(_) => return,
        };

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        APP.with(|cell| {
            *cell.borrow_mut() = None;
        });
    }
}

fn set_language(lang: Language) {
    save_language(lang);
    APP.with(|cell| {
        if let Some(s) = cell.borrow_mut().as_mut() {
            s.lang = lang;
        }
    });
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
    match msg {
        WM_APP_IME_CHECK => {
            let is_focus_event = wparam.0 != 0;
            if !is_focus_event {
                APP.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        state.pending_from_hotkey = true;
                    }
                });
            }
            unsafe {
                let _ = SetTimer(Some(hwnd), TIMER_DEBOUNCE, DEBOUNCE_MS, None);
            }
            LRESULT(0)
        }
        WM_APP_EARLY_DISMISS => {
            APP.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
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
                }
            });
            LRESULT(0)
        }
        WM_TIMER => {
            let timer_id = wparam.0;
            APP.with(|cell| {
                let mut guard = cell.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return;
                };
                match timer_id {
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
                }
            });
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            APP.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    state.overlay.refresh_theme();
                }
            });
            about::refresh_theme();
            LRESULT(0)
        }
        WM_APP_TRAY => {
            if lparam.0 as u32 == WM_RBUTTONUP {
                let cmd = APP.with(|cell| {
                    let guard = cell.borrow();
                    guard
                        .as_ref()
                        .map(|s| s.tray.show_menu(s.lang))
                        .unwrap_or(0)
                });
                match cmd {
                    CMD_LANG_ZH_HANS => set_language(Language::ZhHans),
                    CMD_LANG_ZH_HANT => set_language(Language::ZhHant),
                    CMD_LANG_EN => set_language(Language::En),
                    CMD_AUTOSTART => toggle_autostart(),
                    CMD_ABOUT => {
                        let ctx = APP.with(|cell| {
                            cell.borrow().as_ref().map(|s| (s.hinstance, s.lang))
                        });
                        if let Some((hinst, lang)) = ctx {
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
