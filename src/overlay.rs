use std::time::Instant;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT, D2D1_COLOR_F,
    D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED,
    D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2, D2D1_LINE_JOIN_ROUND,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory,
    ID2D1DCRenderTarget, ID2D1Factory, ID2D1PathGeometry, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC,
    MONITOR_DEFAULTTONEAREST, MonitorFromPoint, SelectObject,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow, ULW_ALPHA, UpdateLayeredWindow,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::animation::{AnimFrame, CapsuleAnimator, Phase};
use crate::caret::{CaretAnchor, clamp_to_monitor};
use crate::ime::ImeState;
use crate::theme::Palette;

// Fixed transparent canvas sized to hold the uniform continuous-curvature pill plus shadow.
const CANVAS_W_DIP: f32 = 62.0;
const CANVAS_H_DIP: f32 = 48.0;
const PILL_W_DIP: f32 = 28.6;
const PILL_H_DIP: f32 = 22.0;

// G2 continuous-curvature corner constants (3-cubic-Bezier formula). 
const CC_EXT: f32 = 1.528665;
const CC_C1: f32 = 1.088493;
const CC_C2: f32 = 0.868407;
const CC_P1_A: f32 = 0.631494;
const CC_P1_B: f32 = 0.074911;
const CC_C3_A: f32 = 0.372824;
const CC_C3_B: f32 = 0.169060;

// Effective radius so the vertical ends flow seamlessly into horizontal edges.
const PILL_RADIUS_DIP: f32 = (PILL_H_DIP * 0.5) / CC_EXT;

pub const OVERLAY_CLASS_NAME: PCWSTR = w!("ImeCapsuleOverlayWindow");

pub struct OverlayApp {
    pub hwnd: HWND,
    d2d_factory: ID2D1Factory,
    d2d_target: ID2D1DCRenderTarget,
    text_zh: IDWriteTextFormat,
    text_en: IDWriteTextFormat,
    a_glyph_width: f32,
    round_stroke: ID2D1StrokeStyle,

    mem_dc: HDC,
    dib: HBITMAP,
    canvas_px_w: i32,
    canvas_px_h: i32,
    current_dpi: u32,

    pub animator: CapsuleAnimator,
    pub state: ImeState,
    pub palette: Palette,
    pub anchor: CaretAnchor,
    pub last_reported_state: Option<ImeState>,
}

impl OverlayApp {
    pub fn new(
        hinstance: HINSTANCE,
        wnd_proc: Option<
            unsafe extern "system" fn(
                HWND,
                u32,
                windows::Win32::Foundation::WPARAM,
                windows::Win32::Foundation::LPARAM,
            ) -> windows::Win32::Foundation::LRESULT,
        >,
    ) -> Result<Box<Self>, &'static str> {
        let _ = wnd_proc;
        unsafe {
            let ex_style = WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_NOACTIVATE
                | WS_EX_TOOLWINDOW;

            let hwnd = CreateWindowExW(
                ex_style,
                OVERLAY_CLASS_NAME,
                w!("IME Capsule"),
                WS_POPUP,
                0,
                0,
                CANVAS_W_DIP as i32,
                CANVAS_H_DIP as i32,
                None,
                None,
                Some(hinstance),
                None,
            )
            .map_err(|_| "CreateWindowExW failed")?;

            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|_| "D2D1CreateFactory failed")?;

            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: Default::default(),
            };
            let d2d_target = d2d_factory
                .CreateDCRenderTarget(&props)
                .map_err(|_| "CreateDCRenderTarget failed")?;

            // Grayscale AA eliminates ClearType color fringes on transparent layered windows.
            d2d_target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|_| "DWriteCreateFactory failed")?;

            let text_zh = dwrite_factory
                .CreateTextFormat(
                    w!("Microsoft YaHei UI"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.5,
                    w!("zh-CN"),
                )
                .map_err(|_| "CreateTextFormat zh failed")?;
            let _ = text_zh.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = text_zh.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            let text_en = dwrite_factory
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.0,
                    w!("en-US"),
                )
                .map_err(|_| "CreateTextFormat en failed")?;
            let _ = text_en.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = text_en.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            let a_utf16: [u16; 1] = [b'A' as u16];
            let a_glyph_width = dwrite_factory
                .CreateTextLayout(&a_utf16, &text_en, 100.0, 100.0)
                .ok()
                .and_then(|layout| {
                    let mut metrics = Default::default();
                    layout.GetMetrics(&mut metrics).ok().map(|_| metrics.width)
                })
                .filter(|w| *w > 1.0 && *w < 30.0)
                .unwrap_or(7.6);

            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 2.0,
                ..Default::default()
            };
            let round_stroke = d2d_factory
                .CreateStrokeStyle(&stroke_props, None)
                .map_err(|_| "CreateStrokeStyle failed")?;

            let mem_dc = CreateCompatibleDC(None);
            if mem_dc.is_invalid() {
                return Err("CreateCompatibleDC failed");
            }

            let initial_dpi = 96u32;
            let (dib, px_w, px_h) = create_dib(mem_dc, initial_dpi)?;
            let old = SelectObject(mem_dc, dib.into());
            let _ = old;

            let palette = Palette::for_system();

            Ok(Box::new(Self {
                hwnd,
                d2d_factory,
                d2d_target,
                text_zh,
                text_en,
                a_glyph_width,
                round_stroke,
                mem_dc,
                dib,
                canvas_px_w: px_w,
                canvas_px_h: px_h,
                current_dpi: initial_dpi,
                animator: CapsuleAnimator::new(),
                state: ImeState::English,
                palette,
                anchor: CaretAnchor {
                    x: 400,
                    y: 400,
                    height: 18,
                    from_cursor: true,
                },
                last_reported_state: None,
            }))
        }
    }

    pub fn refresh_theme(&mut self) {
        self.palette = Palette::for_system();
    }

    fn ensure_dpi_for_anchor(&mut self, anchor: CaretAnchor) {
        let pt = POINT {
            x: anchor.x,
            y: anchor.y,
        };
        let dpi = unsafe {
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut dpi_x = 96u32;
            let mut dpi_y = 96u32;
            if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
                && dpi_x >= 72
            {
                dpi_x
            } else {
                96
            }
        };

        if dpi != self.current_dpi {
            if let Ok((new_dib, px_w, px_h)) = unsafe { create_dib(self.mem_dc, dpi) } {
                unsafe {
                    SelectObject(self.mem_dc, new_dib.into());
                    let _ = DeleteObject(self.dib.into());
                }
                self.dib = new_dib;
                self.canvas_px_w = px_w;
                self.canvas_px_h = px_h;
                self.current_dpi = dpi;
            }
        }
    }

    /// Shows or updates the indicator.
    /// When already visible, locks current `anchor` in place, cancels fade-out/bounce,
    /// swaps content instantaneously, and returns `Phase::Holding`.
    pub fn show_state(
        &mut self,
        state: ImeState,
        anchor: Option<CaretAnchor>,
        now: Instant,
    ) -> Phase {
        let was_visible = self.animator.phase() != Phase::Hidden;
        self.state = state;

        if was_visible {
            // Keep `self.anchor` locked to eliminate rapid-switch jumping/jitter.
            self.animator.trigger(now);
            let (frame, phase) = self.animator.step(now);
            self.render_and_present(frame);
            return phase;
        }

        if let Some(new_anchor) = anchor {
            self.anchor = new_anchor;
            self.ensure_dpi_for_anchor(new_anchor);
        }
        self.animator.trigger(now);
        let (frame, phase) = self.animator.step(now);
        self.render_and_present(frame);
        let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
        phase
    }

    pub fn hide_immediately(&mut self, now: Instant) {
        self.animator.force_hide(now);
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
    }

    pub fn tick_animation(&mut self, now: Instant) -> Phase {
        let (frame, phase) = self.animator.step(now);
        if phase == Phase::Hidden {
            let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        } else {
            self.render_and_present(frame);
        }
        phase
    }

    fn render_and_present(&self, frame: AnimFrame) {
        let pill_w = PILL_W_DIP;
        let pill_pad_x_dip = (CANVAS_W_DIP - pill_w) * 0.5;
        let pill_pad_y_dip = (CANVAS_H_DIP - PILL_H_DIP) * 0.5;

        let scale_dpi = self.current_dpi as f32 / 96.0;
        let pad_x_px = (pill_pad_x_dip * scale_dpi).round() as i32;
        let pad_y_px = (pill_pad_y_dip * scale_dpi).round() as i32;

        let (win_x, win_y) = clamp_to_monitor(
            self.anchor,
            self.canvas_px_w,
            self.canvas_px_h,
            pad_x_px,
            pad_y_px,
            self.current_dpi,
        );

        let bind_rect = RECT {
            left: 0,
            top: 0,
            right: self.canvas_px_w,
            bottom: self.canvas_px_h,
        };

        unsafe {
            if self.d2d_target.BindDC(self.mem_dc, &bind_rect).is_err() {
                return;
            }
            self.d2d_target
                .SetDpi(self.current_dpi as f32, self.current_dpi as f32);
            self.d2d_target.BeginDraw();
            self.d2d_target.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let cx = CANVAS_W_DIP * 0.5;
            let cy = CANVAS_H_DIP * 0.5;
            let s = frame.scale.clamp(0.85, 1.08);
            let m = Matrix3x2 {
                M11: s,
                M12: 0.0,
                M21: 0.0,
                M22: s,
                M31: cx * (1.0 - s),
                M32: cy * (1.0 - s),
            };
            self.d2d_target.SetTransform(&m);

            let pill_rect = D2D_RECT_F {
                left: pill_pad_x_dip,
                top: pill_pad_y_dip,
                right: pill_pad_x_dip + pill_w,
                bottom: pill_pad_y_dip + PILL_H_DIP,
            };

            // Smooth 5-layer macOS elevation shadow with continuous curvature.
            let (sr, sg, sb) = self.palette.shadow_rgb;
            let layers: [(f32, f32, f32); 5] = [
                (8.4, 3.8, 0.09),
                (5.8, 2.7, 0.13),
                (3.6, 1.8, 0.18),
                (1.8, 1.0, 0.24),
                (0.7, 0.5, 0.30),
            ];
            for (spread, y_off, weight) in layers {
                let shadow_rect = D2D_RECT_F {
                    left: pill_rect.left - spread * 0.45,
                    top: pill_rect.top - spread * 0.2 + y_off,
                    right: pill_rect.right + spread * 0.45,
                    bottom: pill_rect.bottom + spread * 0.45 + y_off,
                };
                let shadow_r = PILL_RADIUS_DIP + (spread * 0.45) / CC_EXT;
                if let (Some(geom), Ok(brush)) = (
                    create_continuous_rounded_rect(&self.d2d_factory, shadow_rect, shadow_r),
                    self.d2d_target.CreateSolidColorBrush(
                        &D2D1_COLOR_F {
                            r: sr,
                            g: sg,
                            b: sb,
                            a: self.palette.shadow_alpha * weight * frame.alpha,
                        },
                        None,
                    ),
                ) {
                    self.d2d_target.FillGeometry(&geom, &brush, None);
                }
            }

            // Borderless G2 continuous-curvature pill body with vertical sheen (#0A7EF2 -> #0075EB).
            let mut top_color = self.palette.bg_top;
            top_color.a *= frame.alpha;
            let mut bottom_color = self.palette.bg_bottom;
            bottom_color.a *= frame.alpha;

            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: top_color,
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: bottom_color,
                },
            ];
            let grad_brush = self
                .d2d_target
                .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                .ok()
                .and_then(|collection| {
                    let grad_props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                        startPoint: Vector2 {
                            X: cx,
                            Y: pill_rect.top,
                        },
                        endPoint: Vector2 {
                            X: cx,
                            Y: pill_rect.bottom,
                        },
                    };
                    self.d2d_target
                        .CreateLinearGradientBrush(&grad_props, None, &collection)
                        .ok()
                });

            if let Some(body_geom) =
                create_continuous_rounded_rect(&self.d2d_factory, pill_rect, PILL_RADIUS_DIP)
            {
                if let Some(brush) = grad_brush {
                    self.d2d_target.FillGeometry(&body_geom, &brush, None);
                } else if let Ok(fallback_brush) =
                    self.d2d_target.CreateSolidColorBrush(&bottom_color, None)
                {
                    self.d2d_target
                        .FillGeometry(&body_geom, &fallback_brush, None);
                }
            }

            // Pure high-contrast white status glyph (no border, no Emoji).
            let mut fg = self.palette.text;
            fg.a *= frame.alpha;
            if let Ok(fg_brush) = self.d2d_target.CreateSolidColorBrush(&fg, None) {
                match self.state {
                    ImeState::Chinese => {
                        let txt: Vec<u16> = "拼".encode_utf16().collect();
                        let text_rect = D2D_RECT_F {
                            left: pill_rect.left,
                            top: pill_rect.top + 0.6,
                            right: pill_rect.right,
                            bottom: pill_rect.bottom + 0.6,
                        };
                        self.d2d_target.DrawText(
                            &txt,
                            &self.text_zh,
                            &text_rect,
                            &fg_brush,
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                            Default::default(),
                        );
                    }
                    ImeState::English => {
                        let txt: Vec<u16> = "EN".encode_utf16().collect();
                        let text_rect = D2D_RECT_F {
                            left: pill_rect.left,
                            top: pill_rect.top + 0.5,
                            right: pill_rect.right,
                            bottom: pill_rect.bottom + 0.5,
                        };
                        self.d2d_target.DrawText(
                            &txt,
                            &self.text_en,
                            &text_rect,
                            &fg_brush,
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                            Default::default(),
                        );
                    }
                    ImeState::CapsLock => {
                        self.draw_padlock_and_a(&pill_rect, &fg_brush, frame.alpha);
                    }
                }
            }

            self.d2d_target.SetTransform(&Matrix3x2::identity());
            let _ = self.d2d_target.EndDraw(None, None);

            let dst = POINT { x: win_x, y: win_y };
            let src = POINT { x: 0, y: 0 };
            let size = SIZE {
                cx: self.canvas_px_w,
                cy: self.canvas_px_h,
            };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&dst),
                Some(&size),
                Some(self.mem_dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    unsafe fn draw_padlock_and_a(
        &self,
        pill: &D2D_RECT_F,
        fg_brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        alpha: f32,
    ) {
        // Optical vertical center nudged downward for balanced gravity with "A".
        let cy = (pill.top + pill.bottom) * 0.5 + 0.4;
        // Center the entire [padlock (7.2)] + [gap (1.8)] + ["A" (measured)] group inside pill.
        const LOCK_W: f32 = 7.2;
        const GAP_W: f32 = 1.8;
        let total_w = LOCK_W + GAP_W + self.a_glyph_width;
        let group_left = pill.left + (PILL_W_DIP - total_w) * 0.5;
        let lock_cx = group_left + LOCK_W * 0.5;
        let a_cx = group_left + LOCK_W + GAP_W + self.a_glyph_width * 0.5;

        // Compact padlock body
        let body = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: lock_cx - 3.6,
                top: cy - 0.4,
                right: lock_cx + 3.6,
                bottom: cy + 4.8,
            },
            radiusX: 1.3,
            radiusY: 1.3,
        };
        unsafe { self.d2d_target.FillRoundedRectangle(&body, fg_brush) };

        // Padlock shackle
        if let Ok(geom) = unsafe { self.d2d_factory.CreatePathGeometry() } {
            if let Ok(sink) = unsafe { geom.Open() } {
                unsafe {
                    sink.BeginFigure(
                        Vector2 {
                            X: lock_cx - 2.1,
                            Y: cy - 0.3,
                        },
                        D2D1_FIGURE_BEGIN_HOLLOW,
                    );
                    sink.AddLine(Vector2 {
                        X: lock_cx - 2.1,
                        Y: cy - 2.2,
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: Vector2 {
                            X: lock_cx - 2.1,
                            Y: cy - 4.4,
                        },
                        point2: Vector2 {
                            X: lock_cx + 2.1,
                            Y: cy - 4.4,
                        },
                        point3: Vector2 {
                            X: lock_cx + 2.1,
                            Y: cy - 2.2,
                        },
                    });
                    sink.AddLine(Vector2 {
                        X: lock_cx + 2.1,
                        Y: cy - 0.3,
                    });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    let _ = sink.Close();
                    self.d2d_target
                        .DrawGeometry(&geom, fg_brush, 1.25, Some(&self.round_stroke));
                }
            }
        }

        // Keyhole cut-out matching #0075EB body color
        let mut cut = self.palette.bg_bottom;
        cut.a = alpha;
        if let Ok(cut_brush) = unsafe { self.d2d_target.CreateSolidColorBrush(&cut, None) } {
            if let Ok(hole) = unsafe { self.d2d_factory.CreatePathGeometry() } {
                if let Ok(sink) = unsafe { hole.Open() } {
                    unsafe {
                        sink.BeginFigure(
                            Vector2 {
                                X: lock_cx - 0.65,
                                Y: cy + 1.2,
                            },
                            D2D1_FIGURE_BEGIN_FILLED,
                        );
                        sink.AddLine(Vector2 {
                            X: lock_cx + 0.65,
                            Y: cy + 1.2,
                        });
                        sink.AddLine(Vector2 {
                            X: lock_cx + 0.65,
                            Y: cy + 3.2,
                        });
                        sink.AddLine(Vector2 {
                            X: lock_cx - 0.65,
                            Y: cy + 3.2,
                        });
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        let _ = sink.Close();
                        self.d2d_target.FillGeometry(&hole, &cut_brush, None);
                    }
                }
            }
        }

        // Letter "A" centered at `a_cx` so [padlock + gap + A] sits symmetrically in the pill.
        let txt: Vec<u16> = "A".encode_utf16().collect();
        let text_rect = D2D_RECT_F {
            left: a_cx - 6.0,
            top: pill.top + 0.5,
            right: a_cx + 6.0,
            bottom: pill.bottom + 0.5,
        };
        unsafe {
            self.d2d_target.DrawText(
                &txt,
                &self.text_en,
                &text_rect,
                fg_brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                Default::default(),
            );
        }
    }
}

impl Drop for OverlayApp {
    fn drop(&mut self) {
        unsafe {
            if !self.dib.is_invalid() {
                let _ = DeleteObject(self.dib.into());
            }
            if !self.mem_dc.is_invalid() {
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

unsafe fn create_continuous_rounded_rect(
    factory: &ID2D1Factory,
    rect: D2D_RECT_F,
    radius: f32,
) -> Option<ID2D1PathGeometry> {
    let w = (rect.right - rect.left).max(0.0);
    let h = (rect.bottom - rect.top).max(0.0);
    let r = radius.max(0.0).min((w * 0.5) / CC_EXT).min((h * 0.5) / CC_EXT);
    let ext = r * CC_EXT;

    let geom = unsafe { factory.CreatePathGeometry() }.ok()?;
    let sink = unsafe { geom.Open() }.ok()?;

    let pt = |vx: f32, vy: f32, ux: f32, uy: f32, wx: f32, wy: f32, a: f32, b: f32| Vector2 {
        X: vx + r * (a * ux + b * wx),
        Y: vy + r * (a * uy + b * wy),
    };

    unsafe {
        let corners = [
            // Top-Right: entering right (+x), exiting down (+y)
            (rect.right, rect.top, 1.0, 0.0, 0.0, 1.0),
            // Bottom-Right: entering down (+y), exiting left (-x)
            (rect.right, rect.bottom, 0.0, 1.0, -1.0, 0.0),
            // Bottom-Left: entering left (-x), exiting up (-y)
            (rect.left, rect.bottom, -1.0, 0.0, 0.0, -1.0),
            // Top-Left: entering up (-y), exiting right (+x)
            (rect.left, rect.top, 0.0, -1.0, 1.0, 0.0),
        ];

        // Start on the top edge where the top-left corner curve finishes.
        sink.BeginFigure(
            Vector2 {
                X: rect.left + ext,
                Y: rect.top,
            },
            D2D1_FIGURE_BEGIN_FILLED,
        );

        for (vx, vy, ux, uy, wx, wy) in corners {
            sink.AddLine(Vector2 {
                X: vx - ext * ux,
                Y: vy - ext * uy,
            });
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pt(vx, vy, ux, uy, wx, wy, -CC_C1, 0.0),
                point2: pt(vx, vy, ux, uy, wx, wy, -CC_C2, 0.0),
                point3: pt(vx, vy, ux, uy, wx, wy, -CC_P1_A, CC_P1_B),
            });
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pt(vx, vy, ux, uy, wx, wy, -CC_C3_A, CC_C3_B),
                point2: pt(vx, vy, ux, uy, wx, wy, -CC_C3_B, CC_C3_A),
                point3: pt(vx, vy, ux, uy, wx, wy, -CC_P1_B, CC_P1_A),
            });
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pt(vx, vy, ux, uy, wx, wy, 0.0, CC_C2),
                point2: pt(vx, vy, ux, uy, wx, wy, 0.0, CC_C1),
                point3: pt(vx, vy, ux, uy, wx, wy, 0.0, CC_EXT),
            });
        }

        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        let _ = sink.Close();
    }

    Some(geom)
}

unsafe fn create_dib(mem_dc: HDC, dpi: u32) -> Result<(HBITMAP, i32, i32), &'static str> {
    let scale = dpi as f32 / 96.0;
    let width = (CANVAS_W_DIP * scale).ceil() as i32;
    let height = (CANVAS_H_DIP * scale).ceil() as i32;

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
    let hbmp = unsafe { CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }
        .map_err(|_| "CreateDIBSection failed")?;
    Ok((hbmp, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_rounded_rect_bounds_match_target_rect() {
        unsafe {
            let factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .expect("D2D1CreateFactory failed");
            let target = D2D_RECT_F {
                left: 10.0,
                top: 10.0,
                right: 46.0,
                bottom: 32.0,
            };
            let geom = create_continuous_rounded_rect(&factory, target, PILL_RADIUS_DIP)
                .expect("create_continuous_rounded_rect returned None");
            let bounds = geom.GetBounds(None).expect("GetBounds failed");
            assert!((bounds.left - target.left).abs() < 0.1, "left: {}", bounds.left);
            assert!((bounds.top - target.top).abs() < 0.1, "top: {}", bounds.top);
            assert!((bounds.right - target.right).abs() < 0.1, "right: {}", bounds.right);
            assert!((bounds.bottom - target.bottom).abs() < 0.1, "bottom: {}", bounds.bottom);
        }
    }
}
