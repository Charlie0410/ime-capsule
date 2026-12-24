use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[path = "src/capsule_shape.rs"]
mod capsule_shape;

use capsule_shape::{
    ACCENT_BOTTOM, ACCENT_TOP, apply_rim_light, build_continuous_quadrant_polyline,
    eval_continuous_pill_sdf, lerp_f,
};

/// Renders a non-premultiplied 32-bit BGRA icon frame in bottom-up DIB order.
fn render_icon_dib(size: u32) -> Vec<u8> {
    let s = size as f32;
    let half_w = s * 0.44;
    let half_h = half_w / 1.3; // Matches AR = 1.3 capsule ratio
    let rim_w = (s * 0.045).max(0.8);
    let dot_r = s * 0.115;
    let aa = 1.0f32;
    let sh_off_y = s * 0.045;

    let quad = build_continuous_quadrant_polyline(half_w, half_h);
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
        let base_r = lerp_f(ACCENT_TOP.0, ACCENT_BOTTOM.0, grad_t);
        let base_g = lerp_f(ACCENT_TOP.1, ACCENT_BOTTOM.1, grad_t);
        let base_b = lerp_f(ACCENT_TOP.2, ACCENT_BOTTOM.2, grad_t);

        for px in 0..size {
            let x = px as f32 + 0.5 - s * 0.5;

            let (sh_sdf, _, _) = eval_continuous_pill_sdf(x, y - sh_off_y, half_w, half_h, &quad);
            let sh_d = sh_sdf.max(0.0);
            let sh_scale = (s * 0.065).max(1.0);
            let sh_a = (-(sh_d / sh_scale) * (sh_d / sh_scale)).exp() * 0.28;

            let (sdf, nx, ny) = eval_continuous_pill_sdf(x, y, half_w, half_h, &quad);
            let cov = (0.5 - sdf / aa).clamp(0.0, 1.0);

            let (mut fr, mut fg, mut fb) = (base_r, base_g, base_b);
            if cov > 0.0 && sdf <= aa {
                (fr, fg, fb) = apply_rim_light((fr, fg, fb), sdf, rim_w, nx, ny);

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
                ((fr * cov) / out_a, (fg * cov) / out_a, (fb * cov) / out_a)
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
    let mut ico =
        Vec::with_capacity(header_len + frames.iter().map(|(_, b)| b.len()).sum::<usize>());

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

/// Exposes `IME_VERSION`: the Cargo version plus the commit when built from a git checkout,
/// e.g. `0.1.0 (f55f40)`.
fn emit_version() {
    // A missing path would make Cargo rerun this script on every build.
    for path in [".git/HEAD", ".git/refs/heads", ".git/packed-refs"] {
        if Path::new(path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let version = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION missing");
    let hash = std::process::Command::new("git")
        .args(["rev-parse", "--short=6", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    match hash {
        Some(hash) => println!("cargo:rustc-env=IME_VERSION={version} ({hash})"),
        None => println!("cargo:rustc-env=IME_VERSION={version}"),
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/capsule_shape.rs");
    emit_version();

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let ico_path = out_dir.join("app.ico");
    let ico_bytes = build_ico(&[16, 24, 32, 48, 64, 128]);
    fs::write(&ico_path, ico_bytes).expect("failed to write app.ico");

    let mut res = winresource::WindowsResource::new();
    res.set_icon_with_id(ico_path.to_str().expect("invalid ico path"), "1");
    res.compile()
        .expect("failed to embed Windows icon resource");
}
