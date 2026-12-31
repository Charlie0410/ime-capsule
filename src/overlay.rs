use std::time::Instant;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT, D2D1_COLOR_F,
    D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED,
    D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND,
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_LINE_JOIN_ROUND,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    D2D1CreateFactory, ID2D1Bitmap, ID2D1DCRenderTarget, ID2D1Factory, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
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
use crate::capsule_shape::{
    apply_rim_light, build_continuous_quadrant_polyline, eval_continuous_pill_sdf, lerp_f,
};
use crate::caret::{CaretAnchor, clamp_to_monitor};
use crate::ime::ImeState;
use crate::theme::Palette;

// Fixed transparent canvas sized to hold the uniform continuous-curvature pill plus shadow.
pub const CANVAS_W_DIP: f32 = 62.0;
pub const CANVAS_H_DIP: f32 = 48.0;
pub const PILL_W_DIP: f32 = 28.6;
pub const PILL_H_DIP: f32 = 22.0;

const RIM_WIDTH_DIP: f32 = 1.05;

pub const OVERLAY_CLASS_NAME: PCWSTR = w!("ImeCapsuleOverlayWindow");

fn state_index(state: ImeState) -> usize {
    match state {
        ImeState::ChineseSimplified => 0,
        ImeState::ChineseTraditional => 1,
        ImeState::English => 2,
        ImeState::CapsLock => 3,
    }
}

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
    dib_bits: *mut u8,
    canvas_px_w: i32,
    canvas_px_h: i32,
    current_dpi: u32,

    // Pre-baked static sprites (汉 / 漢 / EN / CapsLock) for zero per-frame geometry cost.
    baked_sprites: [Option<ID2D1Bitmap>; 4],

    pub animator: CapsuleAnimator,
    pub state: ImeState,
    pub palette: Palette,
    pub anchor: CaretAnchor,
    pub last_reported_state: Option<ImeState>,
}

impl OverlayApp {
    pub fn new(hinstance: HINSTANCE) -> Result<Box<Self>, &'static str> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|_| "D2D1CreateFactory failed")?;

            let d2d_target =
                create_dc_target(&d2d_factory).map_err(|_| "CreateDCRenderTarget failed")?;

            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|_| "DWriteCreateFactory failed")?;

            let text_zh = dwrite_factory
                .CreateTextFormat(
                    w!("Microsoft YaHei UI"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.0,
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
            let (dib, dib_bits, px_w, px_h) = match create_dib(mem_dc, initial_dpi) {
                Ok(d) => d,
                Err(e) => {
                    let _ = DeleteDC(mem_dc);
                    return Err(e);
                }
            };
            let _ = SelectObject(mem_dc, dib.into());

            let palette = Palette::for_system();

            let mut app = Box::new(Self {
                hwnd: HWND::default(),
                d2d_factory,
                d2d_target,
                text_zh,
                text_en,
                a_glyph_width,
                round_stroke,
                mem_dc,
                dib,
                dib_bits,
                canvas_px_w: px_w,
                canvas_px_h: px_h,
                current_dpi: initial_dpi,
                baked_sprites: [None, None, None, None],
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
            });
            app.bake_sprites();

            // Created last so a failed attempt leaves no window behind when startup retries.
            let ex_style = WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_NOACTIVATE
                | WS_EX_TOOLWINDOW;
            app.hwnd = CreateWindowExW(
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
            Ok(app)
        }
    }

    pub fn refresh_theme(&mut self) {
        self.palette = Palette::for_system();
        self.bake_sprites();
    }

    /// Rebuilds the render target and its sprites after the graphics device is lost.
    fn recreate_target(&mut self) {
        if let Ok(target) = create_dc_target(&self.d2d_factory) {
            self.d2d_target = target;
            self.bake_sprites();
        }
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
            if let Ok((new_dib, new_bits, px_w, px_h)) = unsafe { create_dib(self.mem_dc, dpi) } {
                unsafe {
                    SelectObject(self.mem_dc, new_dib.into());
                    let _ = DeleteObject(self.dib.into());
                }
                self.dib = new_dib;
                self.dib_bits = new_bits;
                self.canvas_px_w = px_w;
                self.canvas_px_h = px_h;
                self.current_dpi = dpi;
                self.bake_sprites();
            }
        }
    }

    /// Statically bakes the state sprites (汉 / 漢 / EN / padlock+A) at the current DPI:
    /// continuous Gaussian SDF shadow + G2 squircle body + directional rim lighting + glyph.
    /// A sprite that fails to bake stays `None`, which makes the next draw recreate the target.
    fn bake_sprites(&mut self) {
        self.baked_sprites = [None, None, None, None];
        if self.dib_bits.is_null() {
            return;
        }
        let px_w = self.canvas_px_w as u32;
        let px_h = self.canvas_px_h as u32;
        let pitch = px_w * 4;
        let dpi_f = self.current_dpi as f32;

        let base_bgra = bake_rim_lit_pill_bgra(
            px_w as usize,
            px_h as usize,
            CANVAS_W_DIP,
            CANVAS_H_DIP,
            PILL_W_DIP,
            PILL_H_DIP,
            &self.palette,
        );

        let bind_rect = RECT {
            left: 0,
            top: 0,
            right: self.canvas_px_w,
            bottom: self.canvas_px_h,
        };
        let bmp_props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi_f,
            dpiY: dpi_f,
        };

        let pill_pad_x_dip = (CANVAS_W_DIP - PILL_W_DIP) * 0.5;
        let pill_pad_y_dip = (CANVAS_H_DIP - PILL_H_DIP) * 0.5;
        let pill_rect = D2D_RECT_F {
            left: pill_pad_x_dip,
            top: pill_pad_y_dip,
            right: pill_pad_x_dip + PILL_W_DIP,
            bottom: pill_pad_y_dip + PILL_H_DIP,
        };
        let canvas_rect = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: CANVAS_W_DIP,
            bottom: CANVAS_H_DIP,
        };

        unsafe {
            if self.d2d_target.BindDC(self.mem_dc, &bind_rect).is_err() {
                return;
            }
            self.d2d_target.SetDpi(dpi_f, dpi_f);
            self.d2d_target
                .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let Ok(base_bmp) = self.d2d_target.CreateBitmap(
                D2D_SIZE_U {
                    width: px_w,
                    height: px_h,
                },
                Some(base_bgra.as_ptr().cast()),
                pitch,
                &bmp_props,
            ) else {
                return;
            };

            let states = [
                ImeState::ChineseSimplified,
                ImeState::ChineseTraditional,
                ImeState::English,
                ImeState::CapsLock,
            ];
            for st in states {
                self.d2d_target.BeginDraw();
                self.d2d_target.SetTransform(&Matrix3x2::identity());
                self.d2d_target.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));
                self.d2d_target.DrawBitmap(
                    &base_bmp,
                    Some(&canvas_rect),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );

                if let Ok(fg_brush) = self
                    .d2d_target
                    .CreateSolidColorBrush(&self.palette.text, None)
                {
                    match st {
                        ImeState::ChineseSimplified | ImeState::ChineseTraditional => {
                            let ch = if st == ImeState::ChineseTraditional {
                                "漢"
                            } else {
                                "汉"
                            };
                            let txt: Vec<u16> = ch.encode_utf16().collect();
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
                            self.draw_padlock_and_a(&pill_rect, &fg_brush);
                        }
                    }
                }

                if self.d2d_target.EndDraw(None, None).is_ok() {
                    let sprite = self
                        .d2d_target
                        .CreateBitmap(
                            D2D_SIZE_U {
                                width: px_w,
                                height: px_h,
                            },
                            Some(self.dib_bits.cast()),
                            pitch,
                            &bmp_props,
                        )
                        .ok();
                    self.baked_sprites[state_index(st)] = sprite;
                }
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

    fn render_and_present(&mut self, frame: AnimFrame) {
        if !self.draw_frame(frame) {
            self.recreate_target();
            if !self.draw_frame(frame) {
                return;
            }
        }
        self.present();
    }

    /// Runtime animation path: single cached `DrawBitmap` blit with scale & alpha only.
    /// Returns false if the target or sprites are unusable, e.g. after device loss.
    fn draw_frame(&self, frame: AnimFrame) -> bool {
        let Some(ref sprite) = self.baked_sprites[state_index(self.state)] else {
            return false;
        };

        let bind_rect = RECT {
            left: 0,
            top: 0,
            right: self.canvas_px_w,
            bottom: self.canvas_px_h,
        };
        let canvas_rect = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: CANVAS_W_DIP,
            bottom: CANVAS_H_DIP,
        };

        unsafe {
            if self.d2d_target.BindDC(self.mem_dc, &bind_rect).is_err() {
                return false;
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
            let s = frame.scale.clamp(0.75, 1.10);
            let m = Matrix3x2 {
                M11: s,
                M12: 0.0,
                M21: 0.0,
                M22: s,
                M31: cx * (1.0 - s),
                M32: cy * (1.0 - s),
            };
            self.d2d_target.SetTransform(&m);
            self.d2d_target.DrawBitmap(
                sprite,
                Some(&canvas_rect),
                frame.alpha.clamp(0.0, 1.0),
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
            self.d2d_target.SetTransform(&Matrix3x2::identity());
            self.d2d_target.EndDraw(None, None).is_ok()
        }
    }

    fn present(&self) {
        let pill_pad_x_dip = (CANVAS_W_DIP - PILL_W_DIP) * 0.5;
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

        unsafe {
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
    ) {
        let cy = (pill.top + pill.bottom) * 0.5 + 0.4;
        const LOCK_W: f32 = 7.2;
        const GAP_W: f32 = 1.8;
        let total_w = LOCK_W + GAP_W + self.a_glyph_width;
        let group_left = pill.left + (PILL_W_DIP - total_w) * 0.5;
        let lock_cx = group_left + LOCK_W * 0.5;
        let a_cx = group_left + LOCK_W + GAP_W + self.a_glyph_width * 0.5;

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

        let cut = self.palette.bg_bottom;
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
        self.baked_sprites = [None, None, None, None];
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

/// Pure-Rust static baker for the G2 continuous-curvature capsule with:
/// - Smooth continuous Gaussian SDF shadow (zero banding)
/// - Approved macOS directional rim lighting (top main light + cool-white bottom bounce)
/// Returns premultiplied 32-bit BGRA pixels of length `px_w * px_h * 4`.
pub fn bake_rim_lit_pill_bgra(
    px_w: usize,
    px_h: usize,
    canvas_w_dip: f32,
    canvas_h_dip: f32,
    pill_w_dip: f32,
    pill_h_dip: f32,
    palette: &Palette,
) -> Vec<u8> {
    let mut out = vec![0u8; px_w * px_h * 4];
    let half_w = pill_w_dip * 0.5;
    let half_h = pill_h_dip * 0.5;
    let quad = build_continuous_quadrant_polyline(half_w, half_h);

    let px_to_dip_x = canvas_w_dip / px_w as f32;
    let px_to_dip_y = canvas_h_dip / px_h as f32;
    let aa_width = px_to_dip_x.max(px_to_dip_y) * 0.85;

    for py in 0..px_h {
        let y_dip = (py as f32 + 0.5) * px_to_dip_y - canvas_h_dip * 0.5;
        let grad_t = ((y_dip + half_h) / pill_h_dip).clamp(0.0, 1.0);
        let base_r = lerp_f(palette.bg_top.r, palette.bg_bottom.r, grad_t);
        let base_g = lerp_f(palette.bg_top.g, palette.bg_bottom.g, grad_t);
        let base_b = lerp_f(palette.bg_top.b, palette.bg_bottom.b, grad_t);

        for px in 0..px_w {
            let x_dip = (px as f32 + 0.5) * px_to_dip_x - canvas_w_dip * 0.5;

            // 1. Continuous Gaussian SDF drop shadow shifted down 2.2 dip (zero banding).
            let (sh_sdf, _, _) =
                eval_continuous_pill_sdf(x_dip, y_dip - 2.2, half_w, half_h, &quad);
            let sh_d = sh_sdf.max(0.0);
            let halo = (-(sh_d / 4.2) * (sh_d / 4.2)).exp() * 0.55;
            let contact = (-(sh_d / 1.45) * (sh_d / 1.45)).exp() * 0.45;
            let sh_a = ((halo + contact) * palette.shadow_alpha).clamp(0.0, 1.0);

            // 2. Pill body SDF + AA coverage + directional rim lighting.
            let (sdf, nx, ny) = eval_continuous_pill_sdf(x_dip, y_dip, half_w, half_h, &quad);
            let cov = (0.5 - sdf / aa_width).clamp(0.0, 1.0);

            let mut fg = (base_r, base_g, base_b);
            if cov > 0.0 && sdf <= aa_width {
                fg = apply_rim_light(fg, sdf, RIM_WIDTH_DIP, nx, ny);
            }
            let (fg_r, fg_g, fg_b) = fg;

            // Porter-Duff source-over: premultiplied pill over premultiplied shadow.
            let sr = palette.shadow_rgb.0 * sh_a;
            let sg = palette.shadow_rgb.1 * sh_a;
            let sb = palette.shadow_rgb.2 * sh_a;

            let out_a = cov + sh_a * (1.0 - cov);
            let out_r = fg_r * cov + sr * (1.0 - cov);
            let out_g = fg_g * cov + sg * (1.0 - cov);
            let out_b = fg_b * cov + sb * (1.0 - cov);

            let idx = (py * px_w + px) * 4;
            out[idx] = (out_b.clamp(0.0, 1.0) * 255.0).round() as u8;
            out[idx + 1] = (out_g.clamp(0.0, 1.0) * 255.0).round() as u8;
            out[idx + 2] = (out_r.clamp(0.0, 1.0) * 255.0).round() as u8;
            out[idx + 3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    out
}

/// Creates the premultiplied-alpha DC render target shared by the overlay and About window.
pub fn create_dc_target(factory: &ID2D1Factory) -> windows::core::Result<ID2D1DCRenderTarget> {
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
    unsafe {
        let target = factory.CreateDCRenderTarget(&props)?;
        // Grayscale AA eliminates ClearType color fringes on transparent layered windows.
        target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        Ok(target)
    }
}

unsafe fn create_dib(mem_dc: HDC, dpi: u32) -> Result<(HBITMAP, *mut u8, i32, i32), &'static str> {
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
    Ok((hbmp, bits as *mut u8, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rim_lit_pill_has_brighter_top_edge_than_bottom_edge() {
        let palette = Palette::for_system();
        let px_w = 124usize;
        let px_h = 96usize;
        let buf = bake_rim_lit_pill_bgra(
            px_w,
            px_h,
            CANVAS_W_DIP,
            CANVAS_H_DIP,
            PILL_W_DIP,
            PILL_H_DIP,
            &palette,
        );
        // Sample center column just inside top rim and bottom rim.
        let cx = px_w / 2;
        let top_y =
            ((CANVAS_H_DIP * 0.5 - PILL_H_DIP * 0.5 + 0.35) / CANVAS_H_DIP * px_h as f32) as usize;
        let bot_y =
            ((CANVAS_H_DIP * 0.5 + PILL_H_DIP * 0.5 - 0.35) / CANVAS_H_DIP * px_h as f32) as usize;

        let lum = |x: usize, y: usize| -> f32 {
            let i = (y * px_w + x) * 4;
            0.114 * buf[i] as f32 + 0.587 * buf[i + 1] as f32 + 0.299 * buf[i + 2] as f32
        };

        let top_alpha = buf[(top_y * px_w + cx) * 4 + 3];
        let bot_alpha = buf[(bot_y * px_w + cx) * 4 + 3];
        assert!(top_alpha > 200, "top alpha too low: {}", top_alpha);
        assert!(bot_alpha > 200, "bot alpha too low: {}", bot_alpha);
        assert!(
            lum(cx, top_y) > lum(cx, bot_y),
            "expected top rim ({}) brighter than bottom rim ({})",
            lum(cx, top_y),
            lum(cx, bot_y)
        );
    }
}
