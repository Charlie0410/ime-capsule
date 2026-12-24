use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_LCONTROL, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RETURN, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
    VK_SPACE, VK_TAB,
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
static SHIFT_PRESSED: AtomicBool = AtomicBool::new(false);
static SHIFT_SOLO: AtomicBool = AtomicBool::new(false);
static CTRL_SHIFT_F_ARMED: AtomicBool = AtomicBool::new(false);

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

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam.0 != 0 {
        let msg = wparam.0 as u32;
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let vk = kb.vkCode as u16;

        let is_shift = vk == VK_LSHIFT.0 || vk == VK_RSHIFT.0 || vk == VK_SHIFT.0;
        let is_alt = vk == VK_LMENU.0 || vk == VK_RMENU.0 || vk == VK_MENU.0;
        let is_ctrl = vk == VK_LCONTROL.0 || vk == VK_RCONTROL.0 || vk == VK_CONTROL.0;
        let is_win = vk == VK_LWIN.0 || vk == VK_RWIN.0;

        match msg {
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if is_shift {
                    if !SHIFT_PRESSED.swap(true, Ordering::AcqRel) {
                        SHIFT_SOLO.store(true, Ordering::Release);
                    }
                } else {
                    SHIFT_SOLO.store(false, Ordering::Release);
                }

                // Arm Ctrl+Shift+F (Microsoft Pinyin Simplified/Traditional toggle).
                if vk == VK_F {
                    let ctrl_held = is_key_down(VK_CONTROL.0)
                        || is_key_down(VK_LCONTROL.0)
                        || is_key_down(VK_RCONTROL.0);
                    let shift_held = is_key_down(VK_SHIFT.0)
                        || is_key_down(VK_LSHIFT.0)
                        || is_key_down(VK_RSHIFT.0);
                    let alt_held = is_key_down(VK_MENU.0)
                        || is_key_down(VK_LMENU.0)
                        || is_key_down(VK_RMENU.0);
                    let win_held = is_key_down(VK_LWIN.0) || is_key_down(VK_RWIN.0);
                    if ctrl_held && shift_held && !alt_held && !win_held {
                        CTRL_SHIFT_F_ARMED.store(true, Ordering::Release);
                    }
                }

                // Zero-overhead fast path: skip completely when capsule is hidden.
                if msg == WM_KEYDOWN
                    && OVERLAY_VISIBLE.load(Ordering::Acquire)
                    && (kb.flags.0 & LLKHF_INJECTED.0) == 0
                {
                    let ctrl_held = is_key_down(VK_CONTROL.0)
                        || is_key_down(VK_LCONTROL.0)
                        || is_key_down(VK_RCONTROL.0);
                    let alt_held = is_key_down(VK_MENU.0)
                        || is_key_down(VK_LMENU.0)
                        || is_key_down(VK_RMENU.0);
                    let win_held = is_key_down(VK_LWIN.0) || is_key_down(VK_RWIN.0);
                    if is_typing_key(vk, ctrl_held || alt_held || win_held) {
                        post_early_dismiss();
                    }
                }
            }
            WM_KEYUP | WM_SYSKEYUP => {
                if (vk == VK_F || is_ctrl || is_shift)
                    && CTRL_SHIFT_F_ARMED.swap(false, Ordering::AcqRel)
                {
                    post_check(false);
                }
                if is_shift {
                    SHIFT_PRESSED.store(false, Ordering::Release);
                    let solo = SHIFT_SOLO.swap(false, Ordering::AcqRel);
                    let alt_held = is_key_down(VK_MENU.0)
                        || is_key_down(VK_LMENU.0)
                        || is_key_down(VK_RMENU.0);
                    if solo || alt_held {
                        post_check(false);
                    }
                } else if vk == VK_CAPITAL.0 {
                    post_check(false);
                } else if vk == VK_SPACE.0 {
                    let ctrl_held = is_key_down(VK_CONTROL.0)
                        || is_key_down(VK_LCONTROL.0)
                        || is_key_down(VK_RCONTROL.0);
                    let win_held = is_key_down(VK_LWIN.0) || is_key_down(VK_RWIN.0);
                    if ctrl_held || win_held {
                        post_check(false);
                    }
                } else if is_alt
                    && (is_key_down(VK_SHIFT.0)
                        || is_key_down(VK_LSHIFT.0)
                        || is_key_down(VK_RSHIFT.0))
                {
                    post_check(false);
                } else if (is_ctrl || is_win) && is_key_down(VK_SPACE.0) {
                    post_check(false);
                }
            }
            _ => {}
        }
    }

    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
