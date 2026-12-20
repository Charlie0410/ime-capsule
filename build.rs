use std::env;
use std::fs;
use std::path::PathBuf;

// Apple/macOS G2 continuous-curvature corner constants (3-cubic-Bezier formula).
const CC_EXT: f32 = 1.528665;
const CC_C1: f32 = 1.088493;
const CC_C2: f32 = 0.868407;
const CC_P1_A: f32 = 0.631494;
const CC_P1_B: f32 = 0.074911;
const CC_C3_A: f32 = 0.372824;
const CC_C3_B: f32 = 0.169060;

// Approved directional rim-lighting constants.
const LIGHT_X: f32 = -0.12;
const LIGHT_Y: f32 = -0.993;
const TOP_DIFFUSE_POW: f32 = 1.8;
const TOP_DIFFUSE_STRENGTH: f32 = 0.22;
const SPEC_POW: f32 = 6.0;
const SPEC_STRENGTH: f32 = 0.34;
const BOT_BOUNCE_RGB: (f32, f32, f32) = (200.0 / 255.0, 228.0 / 255.0, 255.0 / 255.0);
const BOT_BOUNCE_POW: f32 = 2.4;
const BOT_BOUNCE_STRENGTH: f32 = 0.15;
const SIDE_GLOW_STRENGTH: f32 = 0.04;

const ACCENT_TOP: (f32, f32, f32) = (10.0 / 255.0, 126.0 / 255.0, 242.0 / 255.0); // #0A7EF2
const ACCENT_BOT: (f32, f32, f32) = (0.0, 117.0 / 255.0, 235.0 / 255.0); // #0075EB

const CORNER_SAMPLES_PER_SEG: usize = 8;

fn cubic_bezier(
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    t: f32,
) -> (f32, f32) {
    let it = 1.0 - t;
    let it2 = it * it;
    let t2 = t * t;
    let b0 = it2 * it;
    let b1 = 3.0 * it2 * t;
    let b2 = 3.0 * it * t2;
    let b3 = t2 * t;
    (
        b0 * p0.0 + b1 * p1.0 + b2 * p2.0 + b3 * p3.0,
        b0 * p0.1 + b1 * p1.1 + b2 * p2.1 + b3 * p3.1,
    )
}

fn build_quadrant(half_w: f32, half_h: f32) -> Vec<(f32, f32)> {
    let r = (half_w / CC_EXT).min(half_h / CC_EXT);
    let ext = r * CC_EXT;
    let vx = half_w;
    let vy = -half_h;

    let mut pts = Vec::with_capacity(2 + CORNER_SAMPLES_PER_SEG * 3);
    pts.push((0.0, -half_h));

    let segs = [
        (
            (vx - ext, vy),
            (vx - r * CC_C1, vy),
            (vx - r * CC_C2, vy),
            (vx - r * CC_P1_A, vy + r * CC_P1_B),
        ),
        (
            (vx - r * CC_P1_A, vy + r * CC_P1_B),
            (vx - r * CC_C3_A, vy + r * CC_C3_B),
            (vx - r * CC_C3_B, vy + r * CC_C3_A),
            (vx - r * CC_P1_B, vy + r * CC_P1_A),
        ),
        (
            (vx - r * CC_P1_B, vy + r * CC_P1_A),
            (vx, vy + r * CC_C2),
            (vx, vy + r * CC_C1),
            (vx, vy + ext),
        ),
    ];

    for (p0, p1, p2, p3) in segs {
        for i in 0..=CORNER_SAMPLES_PER_SEG {
            let t = i as f32 / CORNER_SAMPLES_PER_SEG as f32;
            let p = cubic_bezier(p0, p1, p2, p3, t);
            if pts.last() != Some(&p) {
                pts.push(p);
            }
        }
    }
    pts.push((half_w, 0.0));
    pts
}

fn eval_sdf(x: f32, y: f32, half_w: f32, half_h: f32, quad: &[(f32, f32)]) -> (f32, f32, f32) {
    let sx = if x < 0.0 { -1.0 } else { 1.0 };
    let sy = if y < 0.0 { 1.0 } else { -1.0 };
    let qx = x.abs();
    let qy = -y.abs();

    let mut best_d2 = f32::MAX;
    let mut best_cx = half_w;
    let mut best_cy = 0.0;

    for w in quad.windows(2) {
        let (ax, ay) = w[0];
        let (bx, by) = w[1];
        let abx = bx - ax;
        let aby = by - ay;
        let ab2 = abx * abx + aby * aby;
        let t = if ab2 > 1e-10 {
            (((qx - ax) * abx + (qy - ay) * aby) / ab2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let cx = ax + t * abx;
        let cy = ay + t * aby;
        let dx = qx - cx;
        let dy = qy - cy;
        let d2 = dx * dx + dy * dy;
        if d2 < best_d2 {
            best_d2 = d2;
            best_cx = cx;
            best_cy = cy;
        }
    }

    let inside = if qx > half_w || qy < -half_h {
        false
    } else {
        let mut inside_flag = true;
        for w in quad.windows(2) {
            let (ax, ay) = w[0];
            let (bx, by) = w[1];
            if (ay <= qy && qy <= by) || (by <= qy && qy <= ay) {
                if (by - ay).abs() > 1e-6 {
                    let frac = (qy - ay) / (by - ay);
                    let ix = ax + frac * (bx - ax);
                    if qx > ix {
                        inside_flag = false;
                        break;
                    }
                }
            }
        }
        inside_flag
    };

    let dist = best_d2.sqrt();
    let sdf = if inside { -dist } else { dist };
    let (mut nx, mut ny) = if dist > 1e-5 {
        let vx = qx - best_cx;
        let vy = qy - best_cy;
        let sign = if inside { -1.0 } else { 1.0 };
        (vx * sign / dist, vy * sign / dist)
    } else {
        (0.0, -1.0)
    };
    nx *= sx;
    ny *= sy;
    (sdf, nx, ny)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Renders a non-premultiplied 32-bit BGRA icon frame in bottom-up DIB order.
fn render_icon_dib(size: u32) -> Vec<u8> {
    let s = size as f32;
    let half_w = s * 0.44;
    let half_h = half_w / 1.3; // Matches AR = 1.3 capsule ratio
    let rim_w = (s * 0.045).max(0.8);
    let dot_r = s * 0.115;
    let aa = 1.0f32;
    let sh_off_y = s * 0.045;

    let quad = build_quadrant(half_w, half_h);
    let l_len = (LIGHT_X * LIGHT_X + LIGHT_Y * LIGHT_Y).sqrt();
    let lx = LIGHT_X / l_len;
    let ly = LIGHT_Y / l_len;

    let pixel_count = (size * size) as usize;
    let mask_row_bytes = ((size + 31) / 32) * 4;
    let mask_bytes = (mask_row_bytes * size) as usize;

    let mut data = Vec::with_capacity(40 + pixel_count * 4 + mask_bytes);

    // BITMAPINFOHEADER (40 bytes)
    data.extend_from_slice(&40u32.to_le_bytes()); // biSize
    data.extend_from_slice(&(size as i32).to_le_bytes()); // biWidth
    data.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // biHeight (color + mask)
    data.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    data.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    data.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    data.extend_from_slice(&((pixel_count * 4 + mask_bytes) as u32).to_le_bytes()); // biSizeImage
    data.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    data.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    data.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    data.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // Bottom-up pixel rows for ICO DIB.
    for row in 0..size {
        let py = (size - 1 - row) as f32;
        let y = py + 0.5 - s * 0.5 + s * 0.015;
        let grad_t = ((y + half_h) / (half_h * 2.0)).clamp(0.0, 1.0);
        let base_r = lerp(ACCENT_TOP.0, ACCENT_BOT.0, grad_t);
        let base_g = lerp(ACCENT_TOP.1, ACCENT_BOT.1, grad_t);
        let base_b = lerp(ACCENT_TOP.2, ACCENT_BOT.2, grad_t);

        for px in 0..size {
            let x = px as f32 + 0.5 - s * 0.5;

            let (sh_sdf, _, _) = eval_sdf(x, y - sh_off_y, half_w, half_h, &quad);
            let sh_d = sh_sdf.max(0.0);
            let sh_scale = (s * 0.065).max(1.0);
            let sh_a = (-(sh_d / sh_scale) * (sh_d / sh_scale)).exp() * 0.28;

            let (sdf, nx, ny) = eval_sdf(x, y, half_w, half_h, &quad);
            let cov = (0.5 - sdf / aa).clamp(0.0, 1.0);

            let (mut fr, mut fg, mut fb) = (base_r, base_g, base_b);
            if cov > 0.0 && sdf <= aa {
                let inside_dist = (-sdf).max(0.0);
                if inside_dist < rim_w {
                    let u = (1.0 - inside_dist / rim_w).clamp(0.0, 1.0);
                    let band = u * u * (3.0 - 2.0 * u);

                    let ndotl = (nx * lx + ny * ly).max(0.0);
                    let top_diff = ndotl.powf(TOP_DIFFUSE_POW) * TOP_DIFFUSE_STRENGTH;
                    let top_spec = ndotl.powf(SPEC_POW) * SPEC_STRENGTH;
                    let top_white = (top_diff + top_spec) * band;
                    let bot_bounce = ny.max(0.0).powf(BOT_BOUNCE_POW) * BOT_BOUNCE_STRENGTH * band;
                    let side_glow = (1.0 - ny.abs()).max(0.0).powf(1.5) * SIDE_GLOW_STRENGTH * band;

                    let w_mix = (top_white + side_glow).clamp(0.0, 1.0);
                    fr = fr + (1.0 - fr) * w_mix;
                    fg = fg + (1.0 - fg) * w_mix;
                    fb = fb + (1.0 - fb) * w_mix;

                    let b_mix = bot_bounce.clamp(0.0, 1.0);
                    fr = fr + (BOT_BOUNCE_RGB.0 - fr) * b_mix;
                    fg = fg + (BOT_BOUNCE_RGB.1 - fg) * b_mix;
                    fb = fb + (BOT_BOUNCE_RGB.2 - fb) * b_mix;
                }

                // Crisp centered white dot emblem matching the tray icon.
                let dot_dist = (x * x + y * y).sqrt();
                let dot_cov = (0.5 - (dot_dist - dot_r) / aa).clamp(0.0, 1.0);
                if dot_cov > 0.0 {
                    fr = fr + (1.0 - fr) * dot_cov;
                    fg = fg + (1.0 - fg) * dot_cov;
                    fb = fb + (1.0 - fb) * dot_cov;
                }
            }

            // Straight alpha composite of capsule over black shadow.
            let out_a = cov + sh_a * (1.0 - cov);
            let (out_r, out_g, out_b) = if out_a > 1e-5 {
                (
                    (fr * cov) / out_a,
                    (fg * cov) / out_a,
                    (fb * cov) / out_a,
                )
            } else {
                (0.0, 0.0, 0.0)
            };

            data.push((out_b.clamp(0.0, 1.0) * 255.0).round() as u8);
            data.push((out_g.clamp(0.0, 1.0) * 255.0).round() as u8);
            data.push((out_r.clamp(0.0, 1.0) * 255.0).round() as u8);
            data.push((out_a.clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    }

    // AND mask (all zero since 32-bit alpha channel defines transparency).
    data.resize(data.len() + mask_bytes, 0);
    data
}

fn build_ico(sizes: &[u32]) -> Vec<u8> {
    let frames: Vec<(u32, Vec<u8>)> = sizes.iter().map(|&sz| (sz, render_icon_dib(sz))).collect();
    let header_len = 6 + 16 * frames.len();
    let mut ico = Vec::with_capacity(header_len + frames.iter().map(|(_, b)| b.len()).sum::<usize>());

    // ICONDIR
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = icon
    ico.extend_from_slice(&(frames.len() as u16).to_le_bytes()); // count

    let mut offset = header_len as u32;
    for (sz, bytes) in &frames {
        let dim = if *sz >= 256 { 0u8 } else { *sz as u8 };
        ico.push(dim); // bWidth
        ico.push(dim); // bHeight
        ico.push(0); // bColorCount
        ico.push(0); // bReserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        ico.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        ico.extend_from_slice(&(bytes.len() as u32).to_le_bytes()); // dwBytesInRes
        ico.extend_from_slice(&offset.to_le_bytes()); // dwImageOffset
        offset += bytes.len() as u32;
    }

    for (_, bytes) in frames {
        ico.extend_from_slice(&bytes);
    }
    ico
}

fn emit_git_hash() {
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/refs/heads/main");
    let hash = std::process::Command::new("git")
        .args(["rev-parse", "--short=6", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string()));
    println!("cargo:rustc-env=IME_GIT_HASH={}", hash);
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    emit_git_hash();

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let ico_path = out_dir.join("app.ico");
    let ico_bytes = build_ico(&[16, 24, 32, 48, 64, 128]);
    fs::write(&ico_path, ico_bytes).expect("failed to write app.ico");

    let mut res = winresource::WindowsResource::new();
    res.set_icon_with_id(ico_path.to_str().expect("invalid ico path"), "1");
    res.compile().expect("failed to embed Windows icon resource");
}
