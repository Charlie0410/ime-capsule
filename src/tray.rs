use windows::Win32::Foundation::{HINSTANCE, HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, HBITMAP,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey,
    RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    GetSystemMetrics, HICON, ICONINFO, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, MF_CHECKED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, SM_CXSMICON, SM_CYSMICON,
    SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TrackPopupMenu, WM_APP,
};
use windows::core::{PCWSTR, w};

use crate::i18n::Language;

pub const WM_APP_TRAY: u32 = WM_APP + 2;

pub const CMD_LANG_ZH_HANS: u32 = 1001;
pub const CMD_LANG_ZH_HANT: u32 = 1002;
pub const CMD_LANG_EN: u32 = 1003;
pub const CMD_AUTOSTART: u32 = 1004;
pub const CMD_ABOUT: u32 = 1005;
pub const CMD_EXIT: u32 = 1099;

const RUN_KEY_PATH: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE_NAME: PCWSTR = w!("ImeCapsule");

fn to_wide_nul(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

pub struct TrayManager {
    hwnd: HWND,
    icon: HICON,
}

impl TrayManager {
    pub fn new(hwnd: HWND, hinstance: HINSTANCE) -> Self {
        let icon = unsafe {
            let cx = GetSystemMetrics(SM_CXSMICON).max(16);
            let cy = GetSystemMetrics(SM_CYSMICON).max(16);
            LoadImageW(
                Some(hinstance),
                PCWSTR(1 as *const u16),
                IMAGE_ICON,
                cx,
                cy,
                LR_DEFAULTCOLOR,
            )
            .ok()
            .map(|h| HICON(h.0))
            .filter(|h| !h.is_invalid())
            .unwrap_or_else(|| create_capsule_tray_icon())
        };
        Self { hwnd, icon }
    }

    pub fn icon(&self) -> HICON {
        self.icon
    }
}

/// Adds the tray icon, or refreshes it if the shell already has it.
/// Call without borrowing app state: the shell call can dispatch incoming messages.
pub fn add_tray_icon(hwnd: HWND, icon: HICON) -> bool {
    let mut nid = NOTIFYICONDATAW {
        cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        hIcon: icon,
        ..Default::default()
    };
    let tip = "IME Capsule";
    for (i, ch) in tip.encode_utf16().enumerate() {
        if i + 1 < nid.szTip.len() {
            nid.szTip[i] = ch;
        }
    }
    // NIM_ADD can time out yet still succeed; NIM_MODIFY then confirms the icon exists.
    unsafe {
        Shell_NotifyIconW(NIM_ADD, &nid).as_bool() || Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool()
    }
}

/// Shows the tray menu and returns the chosen command (0 if dismissed).
/// Runs a modal message loop, so no app state may be borrowed while it is open.
pub fn show_menu(hwnd: HWND, lang: Language) -> u32 {
        let s = lang.strings();
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return 0;
            };
            let Ok(lang_menu) = CreatePopupMenu() else {
                let _ = DestroyMenu(menu);
                return 0;
            };

            let flag = |active: bool| {
                MF_STRING | if active { MF_CHECKED } else { MF_UNCHECKED }
            };

            let _ = AppendMenuW(
                lang_menu,
                flag(lang == Language::ZhHans),
                CMD_LANG_ZH_HANS as usize,
                w!("简体中文"),
            );
            let _ = AppendMenuW(
                lang_menu,
                flag(lang == Language::ZhHant),
                CMD_LANG_ZH_HANT as usize,
                w!("繁體中文"),
            );
            let _ = AppendMenuW(
                lang_menu,
                flag(lang == Language::En),
                CMD_LANG_EN as usize,
                w!("English"),
            );

            let lang_label = to_wide_nul(s.menu_language);
            let _ = AppendMenuW(
                menu,
                MF_POPUP,
                lang_menu.0 as usize,
                PCWSTR(lang_label.as_ptr()),
            );

            let autostart_label = to_wide_nul(s.menu_autostart);
            let _ = AppendMenuW(
                menu,
                flag(is_autostart_enabled()),
                CMD_AUTOSTART as usize,
                PCWSTR(autostart_label.as_ptr()),
            );

            let about_label = to_wide_nul(s.menu_about);
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_ABOUT as usize,
                PCWSTR(about_label.as_ptr()),
            );

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

            let exit_label = to_wide_nul(s.menu_exit);
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_EXIT as usize,
                PCWSTR(exit_label.as_ptr()),
            );

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
                pt.x,
                pt.y,
                None,
                hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            cmd.0 as u32
        }
}

impl Drop for TrayManager {
    fn drop(&mut self) {
        unsafe {
            let nid = NOTIFYICONDATAW {
                cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            if !self.icon.is_invalid() {
                let _ = DestroyIcon(self.icon);
            }
        }
    }
}

/// Whether a Run entry command line launches exactly `exe`.
fn run_command_matches(command: &str, exe: &str) -> bool {
    command.trim().trim_matches('"').to_lowercase() == exe.to_lowercase()
}

/// True only if the Run entry points at this executable; an entry left behind by a
/// moved copy counts as disabled, so toggling rewrites it with the current path.
pub fn is_autostart_enabled() -> bool {
    let mut buf = vec![0u16; 4096];
    let mut size = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY_PATH,
            RUN_VALUE_NAME,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status.is_err() {
        return false;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let command = String::from_utf16_lossy(&buf[..len]);
    std::env::current_exe().is_ok_and(|exe| run_command_matches(&command, &exe.to_string_lossy()))
}

pub fn toggle_autostart() {
    let currently = is_autostart_enabled();
    unsafe {
        let mut hkey = HKEY::default();
        let access = if currently { KEY_WRITE } else { KEY_WRITE | KEY_READ };
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY_PATH, None, access, &mut hkey).is_err() {
            return;
        }
        if currently {
            let _ = RegDeleteValueW(hkey, RUN_VALUE_NAME);
        } else if let Ok(exe) = std::env::current_exe() {
            let quoted = format!("\"{}\"", exe.to_string_lossy());
            let mut wide: Vec<u16> = quoted.encode_utf16().collect();
            wide.push(0);
            let bytes = core::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            let _ = RegSetValueExW(hkey, RUN_VALUE_NAME, None, REG_SZ, Some(bytes));
        }
        let _ = RegCloseKey(hkey);
    }
}

/// Programmatically draws a clean 32x32 rounded pill tray icon with zero external assets.
unsafe fn create_capsule_tray_icon() -> HICON {
    let w = 32i32;
    let h = 32i32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
    let Ok(color_bmp) = (unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) })
    else {
        return HICON::default();
    };

    if !bits.is_null() {
        let pixels = unsafe { core::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize) };
        let cx = 15.5f32;
        let cy = 15.5f32;
        let half_w = 13.0f32;
        let half_h = 8.5f32;
        let radius = 8.5f32;
        for y in 0..h {
            for x in 0..w {
                let px = x as f32;
                let py = y as f32;
                let dx = (px - cx).abs() - (half_w - radius);
                let dy = (py - cy).abs() - (half_h - radius);
                let outside = (dx.max(0.0) * dx.max(0.0) + dy.max(0.0) * dy.max(0.0)).sqrt();
                let inside = dx.max(dy).min(0.0);
                let sdf = outside + inside - radius;

                let coverage = (0.5 - sdf).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    let dist_dot = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                    let dot_mix = (3.4 - dist_dot).clamp(0.0, 1.0);

                    let base_r = 0.0 * (1.0 - dot_mix) + 255.0 * dot_mix;
                    let base_g = 117.0 * (1.0 - dot_mix) + 255.0 * dot_mix;
                    let base_b = 235.0 * (1.0 - dot_mix) + 255.0 * dot_mix;
                    let a = (coverage * 255.0).round() as u32;
                    let r = (base_r * coverage).round() as u32;
                    let g = (base_g * coverage).round() as u32;
                    let b = (base_b * coverage).round() as u32;
                    pixels[(y * w + x) as usize] = (a << 24) | (r << 16) | (g << 8) | b;
                } else {
                    pixels[(y * w + x) as usize] = 0;
                }
            }
        }
    }

    let mask_data = [0u8; 128];
    let mask_bmp: HBITMAP =
        unsafe { CreateBitmap(w, h, 1, 1, Some(mask_data.as_ptr() as *const core::ffi::c_void)) };
    let info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };
    let icon = unsafe { CreateIconIndirect(&info) }.unwrap_or_default();
    unsafe {
        let _ = DeleteObject(color_bmp.into());
        let _ = DeleteObject(mask_bmp.into());
    }
    icon
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autostart_entry_must_point_at_this_exe() {
        let exe = r"C:\Tools\ime-capsule.exe";
        assert!(run_command_matches(r#""C:\Tools\ime-capsule.exe""#, exe));
        assert!(run_command_matches(r"c:\tools\IME-capsule.exe", exe));
        assert!(!run_command_matches(r#""C:\Old\ime-capsule.exe""#, exe));
        assert!(!run_command_matches("", exe));
    }
}
