use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW,
};
use windows::core::w;

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg_top: D2D1_COLOR_F,
    pub bg_bottom: D2D1_COLOR_F,
    pub text: D2D1_COLOR_F,
    pub shadow_rgb: (f32, f32, f32),
    pub shadow_alpha: f32,
}

// Refined macOS-style vertical sheen anchored on #0075EB.
const ACCENT_TOP: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 10.0 / 255.0,
    g: 126.0 / 255.0,
    b: 242.0 / 255.0,
    a: 1.0,
};

const ACCENT_BOTTOM: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.0,
    g: 117.0 / 255.0,
    b: 235.0 / 255.0,
    a: 1.0,
};

const WHITE_TEXT: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};

impl Palette {
    pub fn for_system() -> Self {
        let is_dark = !system_uses_light_theme();
        Self {
            bg_top: ACCENT_TOP,
            bg_bottom: ACCENT_BOTTOM,
            text: WHITE_TEXT,
            shadow_rgb: (0.0, 0.0, 0.0),
            shadow_alpha: if is_dark { 0.38 } else { 0.28 },
        }
    }
}

pub fn system_uses_light_theme() -> bool {
    let mut value: u32 = 1;
    let mut size: u32 = core::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if status.is_ok() {
        value != 0
    } else {
        true
    }
}
