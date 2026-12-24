use std::cell::RefCell;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1CreateFactory, ID2D1Factory,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, PAINTSTRUCT,
};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos, GetSystemMetrics,
    HICON, IMAGE_ICON, IsWindow, LR_DEFAULTCOLOR, LoadImageW, RegisterClassExW, SM_CXICON,
    SM_CXSMICON, SM_CYICON, SM_CYSMICON, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetWindowPos, SetWindowTextW, ShowWindow,
    WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_KEYDOWN, WM_PAINT, WM_SETTINGCHANGE, WNDCLASSEXW,
    WS_CAPTION, WS_OVERLAPPED, WS_SYSMENU,
};
use windows::core::{PCWSTR, w};

use crate::i18n::Language;
use crate::overlay::{
    CANVAS_H_DIP, CANVAS_W_DIP, PILL_H_DIP, PILL_W_DIP, bake_rim_lit_pill_bgra, create_dc_target,
};
use crate::theme::{Palette, system_uses_light_theme};

const ABOUT_CLASS_NAME: PCWSTR = w!("ImeCapsuleAboutWindow");
const ABOUT_W_DIP: f32 = 300.0;
const ABOUT_H_DIP: f32 = 206.0;
const BADGE_SCALE: f32 = 1.45;

struct AboutState {
    hwnd: HWND,
    lang: Language,
    d2d_factory: ID2D1Factory,
    font_title: IDWriteTextFormat,
    font_body: IDWriteTextFormat,
    font_badge: IDWriteTextFormat,
}

thread_local! {
    static ABOUT: RefCell<Option<AboutState>> = const { RefCell::new(None) };
    static CLASS_REGISTERED: RefCell<bool> = const { RefCell::new(false) };
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

fn ensure_class(hinstance: HINSTANCE) -> bool {
    CLASS_REGISTERED.with(|cell| {
        if *cell.borrow() {
            return true;
        }
        let icon_lg = unsafe {
            LoadImageW(
                Some(hinstance),
                PCWSTR(1 as *const u16),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXICON),
                GetSystemMetrics(SM_CYICON),
                LR_DEFAULTCOLOR,
            )
            .ok()
            .map(|h| HICON(h.0))
            .unwrap_or_default()
        };
        let icon_sm = unsafe {
            LoadImageW(
                Some(hinstance),
                PCWSTR(1 as *const u16),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_DEFAULTCOLOR,
            )
            .ok()
            .map(|h| HICON(h.0))
            .unwrap_or_default()
        };
        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(about_wnd_proc),
            hInstance: hinstance,
            hIcon: icon_lg,
            hIconSm: icon_sm,
            lpszClassName: ABOUT_CLASS_NAME,
            ..Default::default()
        };
        let ok = unsafe { RegisterClassExW(&wc) } != 0;
        if ok {
            *cell.borrow_mut() = true;
        }
        ok
    })
}

fn apply_dwm_attributes(hwnd: HWND) {
    let is_dark: i32 = if system_uses_light_theme() { 0 } else { 1 };
    let corner = DWMWCP_ROUND.0;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&is_dark as *const i32).cast(),
            core::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const i32).cast(),
            core::mem::size_of::<i32>() as u32,
        );
    }
}

pub fn open_or_focus(hinstance: HINSTANCE, lang: Language) {
    let existing = ABOUT.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|s| s.hwnd)
            .filter(|h| unsafe { IsWindow(Some(*h)).as_bool() })
    });

    if let Some(hwnd) = existing {
        update_language(lang);
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
        return;
    }

    if !ensure_class(hinstance) {
        return;
    }

    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
    let mut pt = POINT::default();
    let _ = unsafe { GetCursorPos(&mut pt) };
    let monitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    let mut dpi_x = 96u32;
    let mut dpi_y = 96u32;
    let dpi = if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
        .is_ok()
        && dpi_x >= 72
    {
        dpi_x
    } else {
        96
    };
    let scale = dpi as f32 / 96.0;
    let client_w = (ABOUT_W_DIP * scale).round() as i32;
    let client_h = (ABOUT_H_DIP * scale).round() as i32;

    let mut wr = RECT {
        left: 0,
        top: 0,
        right: client_w,
        bottom: client_h,
    };
    let _ = unsafe { AdjustWindowRectExForDpi(&mut wr, style, false, Default::default(), dpi) };
    let win_w = wr.right - wr.left;
    let win_h = wr.bottom - wr.top;

    let mut mi = MONITORINFO {
        cbSize: core::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (win_x, win_y) = if unsafe { GetMonitorInfoW(monitor, &mut mi) }.as_bool() {
        let w = mi.rcWork;
        (
            w.left + (w.right - w.left - win_w) / 2,
            w.top + (w.bottom - w.top - win_h) / 2,
        )
    } else {
        (300, 300)
    };

    let title = to_wide_nul(lang.strings().about_title);
    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            Default::default(),
            ABOUT_CLASS_NAME,
            PCWSTR(title.as_ptr()),
            style,
            win_x,
            win_y,
            win_w,
            win_h,
            None,
            None,
            Some(hinstance),
            None,
        )
    }) else {
        return;
    };

    let Ok(d2d_factory): Result<ID2D1Factory, _> =
        (unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) })
    else {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };

    let Ok(dwrite): Result<IDWriteFactory, _> =
        (unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) })
    else {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };

    let (Ok(font_title), Ok(font_body), Ok(font_badge)) = (unsafe {
        (
            dwrite.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                17.0,
                w!("en-US"),
            ),
            dwrite.CreateTextFormat(
                w!("Microsoft YaHei UI"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.5,
                w!("zh-CN"),
            ),
            dwrite.CreateTextFormat(
                w!("Microsoft YaHei UI"),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.5 * BADGE_SCALE,
                w!("zh-CN"),
            ),
        )
    }) else {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };

    unsafe {
        for f in [&font_title, &font_body, &font_badge] {
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }
    }

    apply_dwm_attributes(hwnd);

    ABOUT.with(|cell| {
        *cell.borrow_mut() = Some(AboutState {
            hwnd,
            lang,
            d2d_factory,
            font_title,
            font_body,
            font_badge,
        });
    });

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
        );
        let _ = SetForegroundWindow(hwnd);
    }
}

pub fn update_language(lang: Language) {
    ABOUT.with(|cell| {
        if let Some(state) = cell.borrow_mut().as_mut() {
            state.lang = lang;
            let title = to_wide_nul(lang.strings().about_title);
            unsafe {
                let _ = SetWindowTextW(state.hwnd, PCWSTR(title.as_ptr()));
                let _ = InvalidateRect(Some(state.hwnd), None, false);
            }
        }
    });
}

pub fn refresh_theme() {
    ABOUT.with(|cell| {
        if let Some(state) = cell.borrow().as_ref() {
            apply_dwm_attributes(state.hwnd);
            unsafe {
                let _ = InvalidateRect(Some(state.hwnd), None, false);
            }
        }
    });
}

fn paint_about(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    if hdc.is_invalid() {
        return;
    }

    let mut rc = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut rc) };
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let scale = dpi as f32 / 96.0;
    let w_dip = (rc.right - rc.left) as f32 / scale;
    let h_dip = (rc.bottom - rc.top) as f32 / scale;

    ABOUT.with(|cell| {
        let guard = cell.borrow();
        let Some(state) = guard.as_ref() else {
            return;
        };

        let is_light = system_uses_light_theme();
        let bg = if is_light {
            D2D1_COLOR_F {
                r: 251.0 / 255.0,
                g: 251.0 / 255.0,
                b: 253.0 / 255.0,
                a: 1.0,
            }
        } else {
            D2D1_COLOR_F {
                r: 28.0 / 255.0,
                g: 28.0 / 255.0,
                b: 30.0 / 255.0,
                a: 1.0,
            }
        };
        let fg_primary = if is_light {
            D2D1_COLOR_F {
                r: 0.11,
                g: 0.11,
                b: 0.12,
                a: 1.0,
            }
        } else {
            D2D1_COLOR_F {
                r: 0.96,
                g: 0.96,
                b: 0.98,
                a: 1.0,
            }
        };
        let fg_secondary = if is_light {
            D2D1_COLOR_F {
                r: 0.42,
                g: 0.42,
                b: 0.45,
                a: 1.0,
            }
        } else {
            D2D1_COLOR_F {
                r: 0.62,
                g: 0.62,
                b: 0.66,
                a: 1.0,
            }
        };

        // Painting is rare, so a fresh target per paint also covers graphics device loss.
        let Ok(target) = create_dc_target(&state.d2d_factory) else {
            return;
        };

        unsafe {
            if target.BindDC(hdc, &rc).is_err() {
                return;
            }
            target.SetDpi(dpi as f32, dpi as f32);
            target.BeginDraw();
            target.Clear(Some(&bg));

            // Baked rim-lit capsule badge centered at top.
            let badge_w_dip = CANVAS_W_DIP * BADGE_SCALE;
            let badge_h_dip = CANVAS_H_DIP * BADGE_SCALE;
            let badge_px_w = (badge_w_dip * scale).ceil() as usize;
            let badge_px_h = (badge_h_dip * scale).ceil() as usize;
            let palette = Palette::for_system();
            let badge_bgra = bake_rim_lit_pill_bgra(
                badge_px_w,
                badge_px_h,
                badge_w_dip,
                badge_h_dip,
                PILL_W_DIP * BADGE_SCALE,
                PILL_H_DIP * BADGE_SCALE,
                &palette,
            );
            let bmp_props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi as f32,
                dpiY: dpi as f32,
            };
            let badge_left = (w_dip - badge_w_dip) * 0.5;
            let badge_top = 24.0;
            let badge_rect = D2D_RECT_F {
                left: badge_left,
                top: badge_top,
                right: badge_left + badge_w_dip,
                bottom: badge_top + badge_h_dip,
            };
            if let Ok(bmp) = target.CreateBitmap(
                D2D_SIZE_U {
                    width: badge_px_w as u32,
                    height: badge_px_h as u32,
                },
                Some(badge_bgra.as_ptr().cast()),
                (badge_px_w * 4) as u32,
                &bmp_props,
            ) {
                target.DrawBitmap(
                    &bmp,
                    Some(&badge_rect),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }

            if let Ok(white_brush) = target.CreateSolidColorBrush(&palette.text, None) {
                let badge_ch = if state.lang == Language::ZhHant {
                    "漢"
                } else {
                    "汉"
                };
                let txt: Vec<u16> = badge_ch.encode_utf16().collect();
                let glyph_rect = D2D_RECT_F {
                    left: badge_rect.left,
                    top: badge_rect.top + 0.8,
                    right: badge_rect.right,
                    bottom: badge_rect.bottom + 0.8,
                };
                target.DrawText(
                    &txt,
                    &state.font_badge,
                    &glyph_rect,
                    &white_brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                    Default::default(),
                );
            }

            let s = state.lang.strings();
            if let Ok(primary_brush) = target.CreateSolidColorBrush(&fg_primary, None) {
                let name: Vec<u16> = "IME Capsule".encode_utf16().collect();
                let name_rect = D2D_RECT_F {
                    left: 16.0,
                    top: 102.0,
                    right: w_dip - 16.0,
                    bottom: 130.0,
                };
                target.DrawText(
                    &name,
                    &state.font_title,
                    &name_rect,
                    &primary_brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                    Default::default(),
                );
            }

            if let Ok(secondary_brush) = target.CreateSolidColorBrush(&fg_secondary, None) {
                let version_str = format!("{}{}", s.about_version_prefix, env!("IME_GIT_HASH"));
                let version: Vec<u16> = version_str.encode_utf16().collect();
                let ver_rect = D2D_RECT_F {
                    left: 16.0,
                    top: 130.0,
                    right: w_dip - 16.0,
                    bottom: 152.0,
                };
                target.DrawText(
                    &version,
                    &state.font_body,
                    &ver_rect,
                    &secondary_brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                    Default::default(),
                );

                let subtitle: Vec<u16> = s.about_subtitle.encode_utf16().collect();
                let sub_rect = D2D_RECT_F {
                    left: 20.0,
                    top: 156.0,
                    right: w_dip - 20.0,
                    bottom: h_dip - 20.0,
                };
                target.DrawText(
                    &subtitle,
                    &state.font_body,
                    &sub_rect,
                    &secondary_brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                    Default::default(),
                );
            }

            let _ = target.EndDraw(None, None);
        }
    });

    unsafe {
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn about_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_about(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SETTINGCHANGE => {
            apply_dwm_attributes(hwnd);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            // lparam points at the window rect Windows suggests for the new DPI.
            let suggested = lparam.0 as *const RECT;
            if !suggested.is_null() {
                unsafe {
                    let r = *suggested;
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            ABOUT.with(|cell| {
                *cell.borrow_mut() = None;
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
