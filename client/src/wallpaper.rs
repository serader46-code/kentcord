//! Telegram-style chat wallpapers: soft 4-color gradient + a doodle pattern on top.
//! The pattern is our own line-art (gamepads, headphones, stars, notes…), drawn once into a
//! tileable texture with tiny-skia.
use std::f32::consts::TAU;
use tiny_skia::{LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

pub struct Preset {
    pub name: &'static str,
    pub colors: [[u8; 3]; 4],
    /// pattern drawn light (true) or dark (false)
    pub light_pattern: bool,
    pub alpha: f32,
}

const fn p(name: &'static str, colors: [[u8; 3]; 4], light_pattern: bool, alpha: f32) -> Preset {
    Preset { name, colors, light_pattern, alpha }
}

pub const PRESETS: [Preset; 10] = [
    p("Ночь", [[27, 42, 73], [45, 30, 79], [15, 59, 79], [36, 32, 74]], true, 0.07),
    p("Аметист", [[106, 48, 147], [160, 68, 255], [75, 29, 122], [43, 16, 85]], true, 0.09),
    p("Закат", [[255, 126, 95], [254, 180, 123], [233, 78, 119], [123, 67, 151]], true, 0.11),
    p("Океан", [[33, 147, 176], [109, 213, 237], [30, 60, 114], [42, 82, 152]], true, 0.10),
    p("Мята", [[168, 230, 207], [220, 237, 193], [136, 216, 176], [95, 180, 156]], false, 0.08),
    p("Персик", [[255, 211, 182], [255, 170, 165], [255, 139, 148], [251, 194, 235]], false, 0.08),
    p("Лес", [[19, 78, 94], [113, 178, 128], [11, 61, 46], [44, 110, 73]], true, 0.08),
    p("Неон", [[18, 194, 233], [196, 113, 237], [246, 79, 89], [58, 28, 113]], true, 0.11),
    p("Графит", [[35, 37, 38], [65, 67, 69], [28, 28, 28], [47, 54, 64]], true, 0.06),
    p("Небо", [[194, 233, 251], [161, 196, 253], [224, 195, 252], [142, 197, 252]], false, 0.07),
];

/// Make a preset fit the app theme: deep, slightly richer colors for dark themes,
/// airy pastel ones for light themes (like Telegram's day/night wallpapers).
pub fn adapt(colors: [[u8; 3]; 4], dark: bool) -> [[u8; 3]; 4] {
    colors.map(|c| {
        let [r, g, b] = c.map(|x| x as f32 / 255.0);
        let l = 0.299 * r + 0.587 * g + 0.114 * b;
        if dark {
            // keep the hue, push saturation a bit, bring brightness down to ~0.13–0.30
            let sat = |x: f32| (l + (x - l) * 1.25).clamp(0.0, 1.0);
            let k = 0.30 / l.max(0.30) * 0.85;
            [sat(r), sat(g), sat(b)].map(|x| ((x * k).powf(1.05) * 255.0).clamp(0.0, 255.0) as u8)
        } else {
            [r, g, b].map(|x| ((x * 0.55 + 0.45) * 255.0) as u8)
        }
    })
}

/// Soft gradient between 4 color points (inverse-distance blend), rotated by `phase` (0..1).
/// Light ordered dithering hides 8-bit banding.
pub fn gradient_image(colors: [[u8; 3]; 4], phase: f32, n: usize) -> egui::ColorImage {
    let base = [(0.22f32, 0.18f32), (0.82, 0.28), (0.74, 0.84), (0.18, 0.72)];
    let a = phase * TAU;
    let (s, c) = a.sin_cos();
    let pts: Vec<(f32, f32)> = base
        .iter()
        .map(|(x, y)| {
            let (dx, dy) = (x - 0.5, y - 0.5);
            (0.5 + dx * c - dy * s, 0.5 + dx * s + dy * c)
        })
        .collect();
    let mut pixels = Vec::with_capacity(n * n);
    for j in 0..n {
        for i in 0..n {
            let (x, y) = (i as f32 / (n - 1) as f32, j as f32 / (n - 1) as f32);
            let mut acc = [0f32; 3];
            let mut wsum = 0.0;
            for (k, (px, py)) in pts.iter().enumerate() {
                let d2 = (x - px).powi(2) + (y - py).powi(2);
                let q = d2 + 0.02;
                let w = 1.0 / (q * q.sqrt());
                for ch in 0..3 {
                    acc[ch] += colors[k][ch] as f32 * w;
                }
                wsum += w;
            }
            const BAYER: [f32; 16] = [0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0];
            let d = BAYER[(j % 4) * 4 + (i % 4)] / 16.0 - 0.5;
            let px = |v: f32| (v / wsum + d).round().clamp(0.0, 255.0) as u8;
            pixels.push(egui::Color32::from_rgb(px(acc[0]), px(acc[1]), px(acc[2])));
        }
    }
    egui::ColorImage { size: [n, n], pixels }
}

struct Rng(u32);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 % 100_000) as f32 / 100_000.0
    }
}

/// White line-art doodles on transparent, tileable. Designed on a 512-unit tile and rendered
/// at `px` real pixels so it stays crisp on high-density phone screens.
pub fn pattern_image(px: u32) -> egui::ColorImage {
    let size = 512u32;
    let k = px as f32 / size as f32;
    let mut pm = Pixmap::new(px, px).unwrap();
    let mut paint = Paint::default();
    paint.set_color_rgba8(255, 255, 255, 255);
    paint.anti_alias = true;
    let stroke = Stroke { width: 2.2, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
    let mut rng = Rng(0x9E37_79B9);
    let cells = 7;
    let cell = size as f32 / cells as f32;
    for cy in 0..cells {
        for cx in 0..cells {
            let x = (cx as f32 + 0.2 + rng.next() * 0.6) * cell;
            let y = (cy as f32 + 0.2 + rng.next() * 0.6) * cell;
            let kind = (rng.next() * 14.0) as usize;
            let rot = (rng.next() - 0.5) * 70.0;
            let scale = 0.85 + rng.next() * 0.35;
            let Some(path) = doodle(kind) else { continue };
            // draw with wrap-around so the tile repeats seamlessly
            for ox in [-1.0f32, 0.0, 1.0] {
                for oy in [-1.0f32, 0.0, 1.0] {
                    let t = Transform::from_scale(k, k)
                        .pre_translate(x + ox * size as f32, y + oy * size as f32)
                        .pre_rotate(rot)
                        .pre_scale(scale, scale);
                    pm.stroke_path(&path, &paint, &stroke, t, None);
                }
            }
        }
    }
    // tiny-skia stores premultiplied RGBA
    egui::ColorImage::from_rgba_premultiplied([px as usize, px as usize], pm.data())
}

/// One doodle centered at (0,0), roughly 30px across.
fn doodle(kind: usize) -> Option<tiny_skia::Path> {
    let mut b = PathBuilder::new();
    match kind {
        // gamepad
        0 => {
            b.move_to(-14.0, -4.0);
            b.cubic_to(-18.0, -8.0, -10.0, -10.0, -6.0, -7.0);
            b.line_to(6.0, -7.0);
            b.cubic_to(10.0, -10.0, 18.0, -8.0, 14.0, -4.0);
            b.line_to(16.0, 6.0);
            b.cubic_to(17.0, 11.0, 11.0, 12.0, 8.0, 7.0);
            b.line_to(-8.0, 7.0);
            b.cubic_to(-11.0, 12.0, -17.0, 11.0, -16.0, 6.0);
            b.close();
            b.move_to(-9.0, -2.0);
            b.line_to(-9.0, 3.0);
            b.move_to(-11.5, 0.5);
            b.line_to(-6.5, 0.5);
            b.push_circle(8.0, -1.0, 1.2);
            b.push_circle(11.0, 2.0, 1.2);
        }
        // headphones
        1 => {
            b.move_to(-12.0, 6.0);
            b.line_to(-12.0, 0.0);
            b.cubic_to(-12.0, -16.0, 12.0, -16.0, 12.0, 0.0);
            b.line_to(12.0, 6.0);
            b.push_rect(tiny_skia::Rect::from_xywh(-15.0, 2.0, 6.0, 10.0)?);
            b.push_rect(tiny_skia::Rect::from_xywh(9.0, 2.0, 6.0, 10.0)?);
        }
        // star
        2 => {
            for i in 0..=10 {
                let r = if i % 2 == 0 { 13.0 } else { 5.5 };
                let a = i as f32 / 10.0 * TAU - TAU / 4.0;
                if i == 0 {
                    b.move_to(r * a.cos(), r * a.sin());
                } else {
                    b.line_to(r * a.cos(), r * a.sin());
                }
            }
            b.close();
        }
        // heart
        3 => {
            b.move_to(0.0, 11.0);
            b.cubic_to(-16.0, 0.0, -10.0, -14.0, 0.0, -5.0);
            b.cubic_to(10.0, -14.0, 16.0, 0.0, 0.0, 11.0);
            b.close();
        }
        // music note
        4 => {
            b.push_circle(-6.0, 8.0, 4.0);
            b.move_to(-2.0, 8.0);
            b.line_to(-2.0, -12.0);
            b.line_to(9.0, -8.0);
            b.line_to(9.0, -3.0);
            b.line_to(-2.0, -7.0);
        }
        // lightning
        5 => {
            b.move_to(3.0, -14.0);
            b.line_to(-7.0, 2.0);
            b.line_to(0.0, 2.0);
            b.line_to(-3.0, 14.0);
            b.line_to(7.0, -2.0);
            b.line_to(0.0, -2.0);
            b.close();
        }
        // smiley
        6 => {
            b.push_circle(0.0, 0.0, 12.0);
            b.push_circle(-4.5, -3.0, 1.0);
            b.push_circle(4.5, -3.0, 1.0);
            b.move_to(-6.0, 3.5);
            b.quad_to(0.0, 9.0, 6.0, 3.5);
        }
        // chat bubble
        7 => {
            b.move_to(-12.0, -8.0);
            b.quad_to(-12.0, -11.0, -9.0, -11.0);
            b.line_to(9.0, -11.0);
            b.quad_to(12.0, -11.0, 12.0, -8.0);
            b.line_to(12.0, 3.0);
            b.quad_to(12.0, 6.0, 9.0, 6.0);
            b.line_to(-2.0, 6.0);
            b.line_to(-8.0, 11.0);
            b.line_to(-7.0, 6.0);
            b.line_to(-9.0, 6.0);
            b.quad_to(-12.0, 6.0, -12.0, 3.0);
            b.close();
        }
        // moon
        8 => {
            b.move_to(4.0, -12.0);
            b.cubic_to(-12.0, -12.0, -12.0, 12.0, 4.0, 12.0);
            b.cubic_to(-4.0, 6.0, -4.0, -6.0, 4.0, -12.0);
            b.close();
        }
        // sparkle
        9 => {
            b.move_to(0.0, -13.0);
            b.quad_to(2.0, -2.0, 13.0, 0.0);
            b.quad_to(2.0, 2.0, 0.0, 13.0);
            b.quad_to(-2.0, 2.0, -13.0, 0.0);
            b.quad_to(-2.0, -2.0, 0.0, -13.0);
            b.close();
        }
        // dice
        10 => {
            b.push_rect(tiny_skia::Rect::from_xywh(-10.0, -10.0, 20.0, 20.0)?);
            b.push_circle(-4.5, -4.5, 1.3);
            b.push_circle(0.0, 0.0, 1.3);
            b.push_circle(4.5, 4.5, 1.3);
        }
        // microphone
        11 => {
            b.move_to(-4.0, -6.0);
            b.line_to(-4.0, 1.0);
            b.quad_to(-4.0, 5.0, 0.0, 5.0);
            b.quad_to(4.0, 5.0, 4.0, 1.0);
            b.line_to(4.0, -6.0);
            b.quad_to(4.0, -10.0, 0.0, -10.0);
            b.quad_to(-4.0, -10.0, -4.0, -6.0);
            b.close();
            b.move_to(-8.0, 0.0);
            b.quad_to(-8.0, 9.0, 0.0, 9.0);
            b.quad_to(8.0, 9.0, 8.0, 0.0);
            b.move_to(0.0, 9.0);
            b.line_to(0.0, 13.0);
        }
        // crosshair
        12 => {
            b.push_circle(0.0, 0.0, 9.0);
            for (x0, y0, x1, y1) in [(0.0, -13.0, 0.0, -5.0), (0.0, 5.0, 0.0, 13.0), (-13.0, 0.0, -5.0, 0.0), (5.0, 0.0, 13.0, 0.0)] {
                b.move_to(x0, y0);
                b.line_to(x1, y1);
            }
        }
        // small dots cluster
        _ => {
            b.push_circle(-6.0, -3.0, 2.0);
            b.push_circle(5.0, -6.0, 1.5);
            b.push_circle(2.0, 6.0, 2.5);
        }
    }
    b.finish()
}
