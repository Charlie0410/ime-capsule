//! Capsule geometry and rim lighting, shared by the app and `build.rs` (which draws the icon).
//! Must stay free of dependencies so the build script can include it.

/// Vertical sheen of the capsule body.
pub const ACCENT_TOP: (f32, f32, f32) = (10.0 / 255.0, 126.0 / 255.0, 242.0 / 255.0); // #0A7EF2
pub const ACCENT_BOTTOM: (f32, f32, f32) = (0.0, 117.0 / 255.0, 235.0 / 255.0); // #0075EB

// Apple/macOS G2 continuous-curvature corner constants (3-cubic-Bezier formula).
const CC_EXT: f32 = 1.528665;
const CC_C1: f32 = 1.088493;
const CC_C2: f32 = 0.868407;
const CC_P1_A: f32 = 0.631494;
const CC_P1_B: f32 = 0.074911;
const CC_C3_A: f32 = 0.372824;
const CC_C3_B: f32 = 0.169060;

// Approved directional rim-lighting constants (top main light + cool-white bottom bounce).
const LIGHT_X: f32 = -0.12;
const LIGHT_Y: f32 = -0.993;
const TOP_DIFFUSE_POW: f32 = 1.8;
const TOP_DIFFUSE_STRENGTH: f32 = 0.22;
const SPEC_POW: f32 = 6.0;
const SPEC_STRENGTH: f32 = 0.34;
const BOT_BOUNCE_RGB: (f32, f32, f32) = (200.0 / 255.0, 228.0 / 255.0, 255.0 / 255.0); // #C8E4FF
const BOT_BOUNCE_POW: f32 = 2.4;
const BOT_BOUNCE_STRENGTH: f32 = 0.15;
const SIDE_GLOW_STRENGTH: f32 = 0.04;

// Sample points per corner quadrant for exact SDF distance + normal evaluation.
const CORNER_SAMPLES_PER_SEG: usize = 8;

#[inline]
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

/// Samples the top-right quadrant of an Apple G2 continuous-curvature rectangle
/// centered at the origin, ordered from top straight edge to right straight edge.
pub fn build_continuous_quadrant_polyline(half_w: f32, half_h: f32) -> Vec<(f32, f32)> {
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

/// Evaluates signed distance (negative inside) and outward unit normal for the
/// G2 continuous-curvature pill centered at (0, 0) using 4-way quadrant symmetry.
pub fn eval_continuous_pill_sdf(
    x: f32,
    y: f32,
    half_w: f32,
    half_h: f32,
    quad: &[(f32, f32)],
) -> (f32, f32, f32) {
    let sx = if x < 0.0 { -1.0 } else { 1.0 };
    // `qy = -y.abs()` keeps the sign of `y < 0`, so mirror only when `y >= 0`.
    let sy = if y < 0.0 { 1.0 } else { -1.0 };
    // Map into first quadrant where x >= 0 and y <= 0 (top-right).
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

    // Determine inside/outside via exact horizontal segment intersection in top-right quadrant.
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

    // Outward normal in quadrant space, then mirrored back to full space.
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

#[inline]
pub fn lerp_f(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Lights a body pixel near the edge: top main light, side glow and cool-white bottom bounce.
/// `sdf` is the signed distance to the edge (negative inside), `(nx, ny)` its outward normal.
pub fn apply_rim_light(
    (mut r, mut g, mut b): (f32, f32, f32),
    sdf: f32,
    rim_width: f32,
    nx: f32,
    ny: f32,
) -> (f32, f32, f32) {
    let inside_dist = (-sdf).max(0.0);
    if inside_dist >= rim_width {
        return (r, g, b);
    }
    let u = (1.0 - inside_dist / rim_width).clamp(0.0, 1.0);
    let band = u * u * (3.0 - 2.0 * u);

    let l_len = (LIGHT_X * LIGHT_X + LIGHT_Y * LIGHT_Y).sqrt();
    let lx = LIGHT_X / l_len;
    let ly = LIGHT_Y / l_len;
    let ndotl = (nx * lx + ny * ly).max(0.0);
    let top_diff = ndotl.powf(TOP_DIFFUSE_POW) * TOP_DIFFUSE_STRENGTH;
    let top_spec = ndotl.powf(SPEC_POW) * SPEC_STRENGTH;
    let top_white = (top_diff + top_spec) * band;

    let bot_bounce = ny.max(0.0).powf(BOT_BOUNCE_POW) * BOT_BOUNCE_STRENGTH * band;
    let side_glow = (1.0 - ny.abs()).max(0.0).powf(1.5) * SIDE_GLOW_STRENGTH * band;

    let w_mix = (top_white + side_glow).clamp(0.0, 1.0);
    r = lerp_f(r, 1.0, w_mix);
    g = lerp_f(g, 1.0, w_mix);
    b = lerp_f(b, 1.0, w_mix);

    let b_mix = bot_bounce.clamp(0.0, 1.0);
    (
        lerp_f(r, BOT_BOUNCE_RGB.0, b_mix),
        lerp_f(g, BOT_BOUNCE_RGB.1, b_mix),
        lerp_f(b, BOT_BOUNCE_RGB.2, b_mix),
    )
}
