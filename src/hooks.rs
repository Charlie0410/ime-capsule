use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_LCONTROL, VK_LMENU, VK_LSHIFT,
    VK_LWIN, VK_MENU, VK_RCONTROL, VK_RETURN, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SPACE,
    VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, EVENT_OBJECT_FOCUS, EVENT_SYSTEM_FOREGROUND, GetMessageW, KBDLLHOOKSTRUCT,
    LLKHF_INJECTED, MSG, PM_NOREMOVE, PeekMessageW, PostMessageW, PostThreadMessageW,
    SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

pub const WM_APP_IME_CHECK: u32 = WM_APP + 1;
pub const WM_APP_EARLY_DISMISS: u32 = WM_APP + 3;

static TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
static OVERLAY_VISIBLE: AtomicBool = AtomicBool::new(false);

const VK_F: u16 = 0x46;

pub fn set_overlay_visible(visible: bool) {
    OVERLAY_VISIBLE.store(visible, Ordering::Release);
}

/// Low-level keyboard hook on its own thread. Every keystroke in the system waits for the
/// hook's thread to respond, so it must not share the UI thread, which blocks on IME and
/// caret queries. Slow responses also make Windows silently remove the hook.
struct KeyboardHook {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl KeyboardHook {
    fn install() -> Result<Self, &'static str> {
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("ime-kb-hook".to_string())
            .spawn(move || keyboard_hook_thread(ready_tx))
            .map_err(|_| "keyboard hook thread failed to start")?;
        let thread_id = ready_rx
            .recv()
            .map_err(|_| "keyboard hook thread stopped")??;
        Ok(Self {
            thread_id,
            thread: Some(thread),
        })
    }
}

impl Drop for KeyboardHook {
    fn drop(&mut self) {
        // If the thread cannot be told to stop, do not wait for it.
        let posted =
            unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok();
        if let Some(thread) = self.thread.take().filter(|_| posted) {
            let _ = thread.join();
        }
    }
}

fn keyboard_hook_thread(ready_tx: SyncSender<Result<u32, &'static str>>) {
    unsafe {
        let mut msg = MSG::default();
        // Creates this thread's message queue before its id is shared, so WM_QUIT cannot be lost.
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);

        let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0) {
            Ok(hook) => hook,
            Err(_) => {
                let _ = ready_tx.send(Err("SetWindowsHookExW failed"));
                return;
            }
        };
        let _ = ready_tx.send(Ok(GetCurrentThreadId()));

        // Hook callbacks are delivered while this thread waits for messages.
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {}
        let _ = UnhookWindowsHookEx(hook);
    }
}

pub struct EventHooks {
    _keyboard: KeyboardHook,
    fg_hook: HWINEVENTHOOK,
    focus_hook: HWINEVENTHOOK,
}

impl EventHooks {
    pub fn install(overlay_hwnd: HWND) -> Result<Self, &'static str> {
        TARGET_HWND.store(overlay_hwnd.0 as isize, Ordering::Release);

        let keyboard = KeyboardHook::install()?;

        unsafe {
            let fg_hook = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            let focus_hook = SetWinEventHook(
                EVENT_OBJECT_FOCUS,
                EVENT_OBJECT_FOCUS,
                None,
                Some(win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );

            Ok(Self {
                _keyboard: keyboard,
                fg_hook,
                focus_hook,
            })
        }
    }
}

impl Drop for EventHooks {
    fn drop(&mut self) {
        unsafe {
            if !self.fg_hook.is_invalid() {
                let _ = UnhookWinEvent(self.fg_hook);
            }
            if !self.focus_hook.is_invalid() {
                let _ = UnhookWinEvent(self.focus_hook);
            }
        }
        OVERLAY_VISIBLE.store(false, Ordering::Release);
        TARGET_HWND.store(0, Ordering::Release);
    }
}

#[inline]
fn post_check(source_is_focus: bool) {
    let raw = TARGET_HWND.load(Ordering::Acquire);
    if raw != 0 {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        let _ = unsafe {
            PostMessageW(
                Some(hwnd),
                WM_APP_IME_CHECK,
                WPARAM(source_is_focus as usize),
                LPARAM(0),
            )
        };
    }
}

#[inline]
fn post_early_dismiss() {
    let raw = TARGET_HWND.load(Ordering::Acquire);
    if raw != 0 {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_EARLY_DISMISS, WPARAM(0), LPARAM(0)) };
    }
}

#[inline]
fn is_key_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

#[inline]
fn is_typing_key(vk: u16, has_command_mod: bool) -> bool {
    if has_command_mod {
        return false;
    }
    matches!(
        vk,
        0x30..=0x39 // 0-9
            | 0x41..=0x5A // A-Z
            | 0x60..=0x6F // Numpad 0-9 and operators
            | 0xBA..=0xC0 // OEM punctuation
            | 0xDB..=0xDF // OEM brackets/backslash/quote
            | 0xE2 // OEM 102
    ) || vk == VK_SPACE.0
        || vk == VK_RETURN.0
        || vk == VK_BACK.0
        || vk == VK_DELETE.0
        || vk == VK_TAB.0
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    post_check(true);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    Ctrl,
    Shift,
    Alt,
    Win,
    Space,
}

/// Physical state of a key, counting either side of a modifier.
fn is_held(key: Held) -> bool {
    match key {
        Held::Ctrl => {
            is_key_down(VK_CONTROL.0) || is_key_down(VK_LCONTROL.0) || is_key_down(VK_RCONTROL.0)
        }
        Held::Shift => {
            is_key_down(VK_SHIFT.0) || is_key_down(VK_LSHIFT.0) || is_key_down(VK_RSHIFT.0)
        }
        Held::Alt => is_key_down(VK_MENU.0) || is_key_down(VK_LMENU.0) || is_key_down(VK_RMENU.0),
        Held::Win => is_key_down(VK_LWIN.0) || is_key_down(VK_RWIN.0),
        Held::Space => is_key_down(VK_SPACE.0),
    }
}

/// Recognizes the key sequences that may switch the input method.
#[derive(Clone, Copy)]
struct HotkeyTracker {
    shift_pressed: bool,
    /// Shift went down and no other key has been pressed since.
    shift_solo: bool,
    /// Ctrl+Shift+F is down (Microsoft Pinyin Simplified/Traditional toggle).
    ctrl_shift_f_armed: bool,
}

impl HotkeyTracker {
    const fn new() -> Self {
        Self {
            shift_pressed: false,
            shift_solo: false,
            ctrl_shift_f_armed: false,
        }
    }

    fn key_down(&mut self, vk: u16, held: impl Fn(Held) -> bool) {
        if is_shift(vk) {
            // Auto-repeat must not make a used Shift count as solo again.
            if !self.shift_pressed {
                self.shift_solo = true;
            }
            self.shift_pressed = true;
        } else {
            self.shift_solo = false;
        }
        if vk == VK_F
            && held(Held::Ctrl)
            && held(Held::Shift)
            && !held(Held::Alt)
            && !held(Held::Win)
        {
            self.ctrl_shift_f_armed = true;
        }
    }

    /// Returns true if this release may have switched the input method.
    fn key_up(&mut self, vk: u16, held: impl Fn(Held) -> bool) -> bool {
        let is_alt = vk == VK_LMENU.0 || vk == VK_RMENU.0 || vk == VK_MENU.0;
        let is_ctrl = vk == VK_LCONTROL.0 || vk == VK_RCONTROL.0 || vk == VK_CONTROL.0;
        let is_win = vk == VK_LWIN.0 || vk == VK_RWIN.0;

        let charset_toggled = (vk == VK_F || is_ctrl || is_shift(vk))
            && core::mem::take(&mut self.ctrl_shift_f_armed);

        let switched = if is_shift(vk) {
            self.shift_pressed = false;
            core::mem::take(&mut self.shift_solo) || held(Held::Alt)
        } else if vk == VK_CAPITAL.0 {
            true
        } else if vk == VK_SPACE.0 {
            held(Held::Ctrl) || held(Held::Win)
        } else if is_alt {
            held(Held::Shift)
        } else if is_ctrl || is_win {
            held(Held::Space)
        } else {
            false
        };
        charset_toggled || switched
    }
}

fn is_shift(vk: u16) -> bool {
    vk == VK_LSHIFT.0 || vk == VK_RSHIFT.0 || vk == VK_SHIFT.0
}

thread_local! {
    // Only the hook thread runs `keyboard_proc`.
    static TRACKER: Cell<HotkeyTracker> = const { Cell::new(HotkeyTracker::new()) };
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam.0 != 0 {
        let msg = wparam.0 as u32;
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let vk = kb.vkCode as u16;
        let mut tracker = TRACKER.get();

        match msg {
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                tracker.key_down(vk, is_held);

                // Zero-overhead fast path: skip completely when capsule is hidden.
                if msg == WM_KEYDOWN
                    && OVERLAY_VISIBLE.load(Ordering::Acquire)
                    && (kb.flags.0 & LLKHF_INJECTED.0) == 0
                    && is_typing_key(
                        vk,
                        is_held(Held::Ctrl) || is_held(Held::Alt) || is_held(Held::Win),
                    )
                {
                    post_early_dismiss();
                }
            }
            WM_KEYUP | WM_SYSKEYUP => {
                if tracker.key_up(vk, is_held) {
                    post_check(false);
                }
            }
            _ => {}
        }
        TRACKER.set(tracker);
    }

    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u16 = 0x41;

    /// Feeds (key, is_down) events and reports whether the last one signalled a switch.
    /// `held` lists the modifiers physically down during the whole sequence.
    fn last_signals(events: &[(u16, bool)], held: &[Held]) -> bool {
        let mut tracker = HotkeyTracker::new();
        let mut signalled = false;
        for &(vk, down) in events {
            signalled = if down {
                tracker.key_down(vk, |k| held.contains(&k));
                false
            } else {
                tracker.key_up(vk, |k| held.contains(&k))
            };
        }
        signalled
    }

    #[test]
    fn shift_alone_switches_but_shift_with_a_letter_does_not() {
        let shift = VK_LSHIFT.0;
        assert!(last_signals(&[(shift, true), (shift, false)], &[]));
        assert!(!last_signals(
            &[(shift, true), (A, true), (A, false), (shift, false)],
            &[]
        ));
        // Auto-repeat of Shift after the letter.
        assert!(!last_signals(
            &[(shift, true), (A, true), (shift, true), (shift, false)],
            &[]
        ));
    }

    #[test]
    fn system_switch_hotkeys_signal() {
        assert!(last_signals(&[(VK_CAPITAL.0, false)], &[]));
        assert!(last_signals(&[(VK_SPACE.0, false)], &[Held::Ctrl]));
        assert!(last_signals(&[(VK_SPACE.0, false)], &[Held::Win]));
        assert!(last_signals(&[(VK_LWIN.0, false)], &[Held::Space]));
        assert!(last_signals(&[(VK_LMENU.0, false)], &[Held::Shift]));
        assert!(last_signals(&[(VK_LSHIFT.0, false)], &[Held::Alt]));
    }

    #[test]
    fn plain_typing_does_not_signal() {
        assert!(!last_signals(&[(A, true), (A, false)], &[]));
        assert!(!last_signals(
            &[(VK_SPACE.0, true), (VK_SPACE.0, false)],
            &[]
        ));
        assert!(!last_signals(
            &[(VK_LMENU.0, true), (VK_LMENU.0, false)],
            &[]
        ));
    }

    #[test]
    fn ctrl_shift_f_signals_once() {
        let held = [Held::Ctrl, Held::Shift];
        assert!(last_signals(&[(VK_F, true), (VK_F, false)], &held));
        assert!(!last_signals(
            &[(VK_F, true), (VK_F, false), (VK_LCONTROL.0, false)],
            &held
        ));
        let with_alt = [Held::Ctrl, Held::Shift, Held::Alt];
        assert!(!last_signals(&[(VK_F, true), (VK_F, false)], &with_alt));
    }

    #[test]
    fn typing_keys_dismiss_but_shortcuts_and_navigation_do_not() {
        for vk in [A, 0x30, 0x60, 0xBA, VK_SPACE.0, VK_RETURN.0, VK_BACK.0] {
            assert!(is_typing_key(vk, false), "{vk:#x}");
            assert!(!is_typing_key(vk, true), "{vk:#x}");
        }
        // Left arrow, F5, Shift.
        for vk in [0x25, 0x74, VK_SHIFT.0] {
            assert!(!is_typing_key(vk, false), "{vk:#x}");
        }
    }
}
