// The OnlyClean icon, drawn in code so there is no binary asset to keep in
// sync: a teal rounded square with a large and a small white sparkle.
// Included by build.rs (exe icon resource, .ico for the MSI) and by the
// program (tray and window icon), so both always match.

/// RGBA pixels, row by row from the top, `size` x `size`.
pub fn icon_rgba(size: u32) -> Vec<u8> {
    const SAMPLES: u32 = 4;
    let s = size as f32;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (mut bg, mut fg) = (0.0f32, 0.0f32);
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    // Sample position in 0..1 over the icon.
                    let px = (x as f32 + (sx as f32 + 0.5) / SAMPLES as f32) / s;
                    let py = (y as f32 + (sy as f32 + 0.5) / SAMPLES as f32) / s;
                    if in_rounded_square(px, py) {
                        bg += 1.0;
                        if in_sparkle(px, py, 0.43, 0.57, 0.33)
                            || in_sparkle(px, py, 0.73, 0.27, 0.15)
                        {
                            fg += 1.0;
                        }
                    }
                }
            }
            let n = (SAMPLES * SAMPLES) as f32;
            let (bg, fg) = (bg / n, fg / n);
            // Vertical gradient from #16A88E (top) to #0B6F86 (bottom).
            let t = y as f32 / s;
            let base = [
                lerp(0x16, 0x0B, t),
                lerp(0xA8, 0x6F, t),
                lerp(0x8E, 0x86, t),
            ];
            // Inside the square: blend white sparkle over the gradient.
            let mix = if bg > 0.0 { fg / bg } else { 0.0 };
            for c in base {
                out.push((c * (1.0 - mix) + 255.0 * mix).round() as u8);
            }
            out.push((bg * 255.0).round() as u8);
        }
    }
    out
}

fn lerp(a: u8, b: u8, t: f32) -> f32 {
    a as f32 + (b as f32 - a as f32) * t
}

fn in_rounded_square(x: f32, y: f32) -> bool {
    const M: f32 = 0.04; // margin
    const R: f32 = 0.22; // corner radius
    if !(M..=1.0 - M).contains(&x) || !(M..=1.0 - M).contains(&y) {
        return false;
    }
    let cx = x.clamp(M + R, 1.0 - M - R);
    let cy = y.clamp(M + R, 1.0 - M - R);
    (x - cx).powi(2) + (y - cy).powi(2) <= R * R
}

/// Four-pointed star (astroid-like): |dx|^p + |dy|^p <= r^p with p < 1.
fn in_sparkle(x: f32, y: f32, cx: f32, cy: f32, r: f32) -> bool {
    const P: f32 = 0.55;
    let dx = (x - cx).abs() / r;
    let dy = (y - cy).abs() / r;
    dx.powf(P) + dy.powf(P) <= 1.0
}
