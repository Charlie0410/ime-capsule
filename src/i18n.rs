use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW,
    RegGetValueW, RegSetValueExW,
};
use windows::core::w;

const REG_KEY_PATH: windows::core::PCWSTR = w!("Software\\ImeCapsule");
const REG_VALUE_LANG: windows::core::PCWSTR = w!("Language");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    ZhHans,
    ZhHant,
    En,
}

#[derive(Debug, Clone, Copy)]
pub struct Strings {
    pub menu_language: &'static str,
    pub menu_autostart: &'static str,
    pub menu_about: &'static str,
    pub menu_exit: &'static str,
    pub about_title: &'static str,
    pub about_version_prefix: &'static str,
    pub about_subtitle: &'static str,
}

impl Language {
    pub fn as_code(self) -> &'static str {
        match self {
            Language::ZhHans => "zh-Hans",
            Language::ZhHant => "zh-Hant",
            Language::En => "en",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code.trim() {
            "zh-Hans" => Some(Language::ZhHans),
            "zh-Hant" => Some(Language::ZhHant),
            "en" => Some(Language::En),
            _ => None,
        }
    }

    pub fn from_lang_id(lang_id: u16) -> Self {
        let primary = lang_id & 0x03FF;
        if primary != 0x04 {
            return Language::En;
        }
        match lang_id {
            0x0804 | 0x1004 => Language::ZhHans,
            _ => Language::ZhHant,
        }
    }

    pub fn strings(self) -> Strings {
        match self {
            Language::ZhHans => Strings {
                menu_language: "语言",
                menu_autostart: "开机自启",
                menu_about: "关于",
                menu_exit: "退出",
                about_title: "关于 IME Capsule",
                about_version_prefix: "版本 ",
                about_subtitle: "轻量原生 Windows 输入法状态指示器",
            },
            Language::ZhHant => Strings {
                menu_language: "語言",
                menu_autostart: "開機自啟",
                menu_about: "關於",
                menu_exit: "退出",
                about_title: "關於 IME Capsule",
                about_version_prefix: "版本 ",
                about_subtitle: "輕量原生 Windows 輸入法狀態指示器",
            },
            Language::En => Strings {
                menu_language: "Language",
                menu_autostart: "Launch at Startup",
                menu_about: "About",
                menu_exit: "Exit",
                about_title: "About IME Capsule",
                about_version_prefix: "Version ",
                about_subtitle: "Lightweight native IME status indicator",
            },
        }
    }
}

pub fn load_language() -> Language {
    let mut buf = [0u16; 32];
    let mut size = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            REG_KEY_PATH,
            REG_VALUE_LANG,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status.is_ok() {
        let len = (size as usize / 2).min(buf.len());
        let slice = &buf[..len];
        let trimmed = slice
            .iter()
            .position(|&c| c == 0)
            .map(|p| &slice[..p])
            .unwrap_or(slice);
        let code = String::from_utf16_lossy(trimmed);
        if let Some(lang) = Language::from_code(&code) {
            return lang;
        }
    }

    let lang_id = unsafe { GetUserDefaultUILanguage() };
    Language::from_lang_id(lang_id)
}

pub fn save_language(lang: Language) {
    unsafe {
        let mut hkey = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            REG_KEY_PATH,
            None,
            None,
            Default::default(),
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
        .is_err()
        {
            return;
        }
        let mut wide: Vec<u16> = lang.as_code().encode_utf16().collect();
        wide.push(0);
        let bytes = core::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
        let _ = RegSetValueExW(hkey, REG_VALUE_LANG, None, REG_SZ, Some(bytes));
        let _ = RegCloseKey(hkey);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_system_lang_ids_accurately() {
        assert_eq!(Language::from_lang_id(0x0804), Language::ZhHans);
        assert_eq!(Language::from_lang_id(0x1004), Language::ZhHans);
        assert_eq!(Language::from_lang_id(0x0404), Language::ZhHant);
        assert_eq!(Language::from_lang_id(0x0C04), Language::ZhHant);
        assert_eq!(Language::from_lang_id(0x0409), Language::En);
        assert_eq!(Language::from_lang_id(0x0411), Language::En);
    }
}
