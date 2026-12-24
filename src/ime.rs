use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, GetKeyboardLayout, VK_CAPITAL};
use windows::Win32::UI::Shell::{
    QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GWL_STYLE, GetClassNameW, GetDesktopWindow, GetForegroundWindow,
    GetGUIThreadInfo, GetShellWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId,
    SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW, WM_IME_CONTROL, WS_CAPTION, WS_THICKFRAME,
};
use windows::core::w;

const LANG_CHINESE: usize = 0x04;
const IMC_GETCONVERSIONMODE: u32 = 0x0001;
const IMC_GETOPENSTATUS: u32 = 0x0005;
const IME_CMODE_NATIVE: usize = 0x0001;
const IME_TIMEOUT_MS: u32 = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImeState {
    ChineseSimplified,
    ChineseTraditional,
    English,
    CapsLock,
}

/// Reads Microsoft Pinyin's `Output charset` registry value (`0` = Simplified, `1` = Traditional).
fn is_traditional_chinese_charset() -> bool {
    let mut value: u32 = 0;
    let mut size: u32 = core::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\InputMethod\\Settings\\CHS"),
            w!("Output charset"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if status.is_ok() { value != 0 } else { false }
}

/// Picks the glyph variant for a Chinese keyboard layout. Taiwan, Hong Kong and Macau layouts
/// are Traditional; others follow Microsoft Pinyin's output charset setting.
fn chinese_state(lang_id: u16, pinyin_outputs_traditional: impl FnOnce() -> bool) -> ImeState {
    match lang_id {
        0x0404 | 0x0C04 | 0x1404 => ImeState::ChineseTraditional,
        _ if pinyin_outputs_traditional() => ImeState::ChineseTraditional,
        _ => ImeState::ChineseSimplified,
    }
}

/// Returns the foreground window and its focused child HWND (falling back to foreground).
pub fn foreground_focus_target() -> Option<(HWND, u32, HWND)> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return None;
        }
        let tid = GetWindowThreadProcessId(fg, None);
        if tid == 0 {
            return None;
        }
        let mut gui = GUITHREADINFO {
            cbSize: core::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let focus = if GetGUIThreadInfo(tid, &mut gui).is_ok() && !gui.hwndFocus.is_invalid() {
            gui.hwndFocus
        } else {
            fg
        };
        Some((fg, tid, focus))
    }
}

fn send_ime_control(ime_hwnd: HWND, command: u32) -> Option<usize> {
    let mut result: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            ime_hwnd,
            WM_IME_CONTROL,
            WPARAM(command as usize),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            IME_TIMEOUT_MS,
            Some(&mut result),
        )
    };
    if ok.0 == 0 { None } else { Some(result) }
}

/// Two-layer IME state detection:
/// 1. Keyboard layout layer (`GetKeyboardLayout` + `VK_CAPITAL`)
/// 2. IME internal mode layer (`ImmGetDefaultIMEWnd` + `SendMessageTimeoutW` 40 ms)
/// Returns `None` if foreground is invalid or the IME query timed out.
pub fn query_ime_state() -> Option<ImeState> {
    let (fg, tid, focus) = foreground_focus_target()?;

    // CapsLock overrides layout display with the padlock + A indicator.
    let caps_on = unsafe { (GetKeyState(VK_CAPITAL.0 as i32) & 1) != 0 };
    if caps_on {
        return Some(ImeState::CapsLock);
    }

    let hkl = unsafe { GetKeyboardLayout(tid) };
    let primary_lang = (hkl.0 as usize) & 0x03FF;
    if primary_lang != LANG_CHINESE {
        return Some(ImeState::English);
    }

    let ime_hwnd = unsafe {
        let h = ImmGetDefaultIMEWnd(focus);
        if h.is_invalid() {
            ImmGetDefaultIMEWnd(fg)
        } else {
            h
        }
    };
    if ime_hwnd.is_invalid() {
        return Some(ImeState::English);
    }

    let open_status = send_ime_control(ime_hwnd, IMC_GETOPENSTATUS)?;
    if open_status == 0 {
        return Some(ImeState::English);
    }

    let conv_mode = send_ime_control(ime_hwnd, IMC_GETCONVERSIONMODE)?;
    Some(state_for_conversion_mode(
        conv_mode,
        hkl.0 as usize as u16,
        is_traditional_chinese_charset,
    ))
}

/// State of an open Chinese IME: its own English mode, or Chinese in the layout's variant.
fn state_for_conversion_mode(
    conv_mode: usize,
    lang_id: u16,
    pinyin_outputs_traditional: impl FnOnce() -> bool,
) -> ImeState {
    if (conv_mode & IME_CMODE_NATIVE) != 0 {
        chinese_state(lang_id, pinyin_outputs_traditional)
    } else {
        ImeState::English
    }
}

fn is_shell_class(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return false;
    }
    let name = String::from_utf16_lossy(&buf[..len as usize]);
    matches!(name.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd")
}

/// Detects exclusive/D3D fullscreen, presentation mode, busy notification state,
/// and borderless fullscreen windows covering a monitor.
pub fn is_fullscreen_active(own_hwnd: HWND) -> bool {
    unsafe {
        if let Ok(state) = SHQueryUserNotificationState() {
            // Note: QUNS_BUSY (2) is intentionally excluded because Windows 11 reports it
            // broadly during Focus Assist / background full-size apps on other monitors.
            if state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE {
                return true;
            }
        }

        let fg = GetForegroundWindow();
        if fg.is_invalid() || fg == own_hwnd {
            return false;
        }
        if fg == GetDesktopWindow() || fg == GetShellWindow() || is_shell_class(fg) {
            return false;
        }

        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        if (style & (WS_CAPTION.0 | WS_THICKFRAME.0)) != 0 {
            return false;
        }

        let mut win_rect = RECT::default();
        if GetWindowRect(fg, &mut win_rect).is_err() {
            return false;
        }

        let monitor = MonitorFromWindow(fg, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: core::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut mi).as_bool() {
            return false;
        }

        let m = mi.rcMonitor;
        win_rect.left <= m.left
            && win_rect.top <= m.top
            && win_rect.right >= m.right
            && win_rect.bottom >= m.bottom
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traditional_layouts_ignore_pinyin_charset() {
        for lang_id in [0x0404, 0x0C04, 0x1404] {
            assert_eq!(
                chinese_state(lang_id, || false),
                ImeState::ChineseTraditional
            );
        }
    }

    #[test]
    fn simplified_layouts_follow_pinyin_charset() {
        for lang_id in [0x0804, 0x1004] {
            assert_eq!(
                chinese_state(lang_id, || false),
                ImeState::ChineseSimplified
            );
            assert_eq!(
                chinese_state(lang_id, || true),
                ImeState::ChineseTraditional
            );
        }
    }

    #[test]
    fn ime_english_mode_is_english_for_every_layout() {
        for lang_id in [0x0804, 0x0404] {
            // Full-width and symbol bits set, native bit clear.
            assert_eq!(
                state_for_conversion_mode(0x0408, lang_id, || true),
                ImeState::English
            );
        }
        assert_eq!(
            state_for_conversion_mode(0x0401, 0x0804, || false),
            ImeState::ChineseSimplified
        );
    }
}
