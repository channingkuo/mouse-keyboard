//! Tray glyphs drawn by the Windows build.
//!
//! macOS uses the SF Symbols `keyboard`, `keyboard.fill` and `exclamationmark.circle`.
//! Segoe Fluent Icons is not present on every supported Windows release, so the same
//! three shapes are rasterized here at the size the notification area asks for.
//!
//! This module is deliberately platform independent: the Windows tray converts the
//! premultiplied BGRA bitmap into an `HICON`, and the geometry stays unit tested on
//! every host.

/// Glyphs are laid out in a 32 unit square and scaled to the requested pixel size.
pub const CANONICAL: f32 = 32.0;

/// Subpixel samples per axis, giving 16 coverage levels.
const SAMPLES: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    /// Sharing is off.
    Keyboard,
    /// Sharing is on.
    KeyboardFilled,
    /// Pairing or an error needs attention.
    Attention,
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl Rect {
    const fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    fn inset(self, distance: f32) -> Self {
        Self::new(
            self.x0 + distance,
            self.y0 + distance,
            self.x1 - distance,
            self.y1 - distance,
        )
    }
}

const BODY: Rect = Rect::new(2.0, 8.5, 30.0, 23.5);
const BODY_RADIUS: f32 = 3.2;
const KEY_STROKE: f32 = 2.0;

/// Two rows of keys plus a space bar, matching the proportions of the SF Symbol.
const KEYS: [Rect; 15] = [
    Rect::new(5.4, 12.2, 7.4, 14.0),
    Rect::new(8.6, 12.2, 10.6, 14.0),
    Rect::new(11.8, 12.2, 13.8, 14.0),
    Rect::new(15.0, 12.2, 17.0, 14.0),
    Rect::new(18.2, 12.2, 20.2, 14.0),
    Rect::new(21.4, 12.2, 23.4, 14.0),
    Rect::new(24.6, 12.2, 26.6, 14.0),
    Rect::new(5.4, 15.4, 7.4, 17.2),
    Rect::new(8.6, 15.4, 10.6, 17.2),
    Rect::new(11.8, 15.4, 13.8, 17.2),
    Rect::new(15.0, 15.4, 17.0, 17.2),
    Rect::new(18.2, 15.4, 20.2, 17.2),
    Rect::new(21.4, 15.4, 23.4, 17.2),
    Rect::new(24.6, 15.4, 26.6, 17.2),
    Rect::new(10.0, 18.6, 22.0, 20.4),
];

const RING_OUTER: f32 = 13.2;
const RING_INNER: f32 = 10.8;
const BAR: Rect = Rect::new(14.6, 8.4, 17.4, 17.6);
const DOT_CENTER: (f32, f32) = (16.0, 21.6);
const DOT_RADIUS: f32 = 1.9;

fn round_rect(rect: Rect, radius: f32, x: f32, y: f32) -> bool {
    let radius = radius
        .min((rect.x1 - rect.x0) / 2.0)
        .min((rect.y1 - rect.y0) / 2.0)
        .max(0.0);
    let cx = x.clamp(rect.x0 + radius, rect.x1 - radius);
    let cy = y.clamp(rect.y0 + radius, rect.y1 - radius);
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= radius * radius
}

fn in_rect(rect: Rect, x: f32, y: f32) -> bool {
    rect.x0 <= x && x <= rect.x1 && rect.y0 <= y && y <= rect.y1
}

fn in_bar(x: f32, y: f32) -> bool {
    in_rect(BAR, x, y)
}

fn in_dot(x: f32, y: f32) -> bool {
    let dx = x - DOT_CENTER.0;
    let dy = y - DOT_CENTER.1;
    dx * dx + dy * dy <= DOT_RADIUS * DOT_RADIUS
}

fn in_ring(x: f32, y: f32) -> bool {
    let dx = x - CANONICAL / 2.0;
    let dy = y - CANONICAL / 2.0;
    let distance = dx * dx + dy * dy;
    distance <= RING_OUTER * RING_OUTER && distance > RING_INNER * RING_INNER
}

fn keyboard_outline(x: f32, y: f32) -> bool {
    let ring = round_rect(BODY, BODY_RADIUS, x, y)
        && !round_rect(BODY.inset(KEY_STROKE), BODY_RADIUS - KEY_STROKE, x, y);
    ring || KEYS.iter().any(|key| in_rect(*key, x, y))
}

fn keyboard_filled(x: f32, y: f32) -> bool {
    round_rect(BODY, BODY_RADIUS, x, y) && !KEYS.iter().any(|key| in_rect(*key, x, y))
}

fn attention(x: f32, y: f32) -> bool {
    in_ring(x, y) || in_bar(x, y) || in_dot(x, y)
}

fn inside(glyph: Glyph, x: f32, y: f32) -> bool {
    match glyph {
        Glyph::Keyboard => keyboard_outline(x, y),
        Glyph::KeyboardFilled => keyboard_filled(x, y),
        Glyph::Attention => attention(x, y),
    }
}

fn premultiply(channel: u8, coverage: u8) -> u8 {
    ((u32::from(channel) * u32::from(coverage) + 127) / 255) as u8
}

/// Renders one glyph into a top-down premultiplied BGRA bitmap of `size` square pixels.
pub fn render(glyph: Glyph, size: u32, color: [u8; 3]) -> Vec<u8> {
    let size = size.max(1);
    let mut bitmap = vec![0_u8; (size * size * 4) as usize];
    let step = CANONICAL / size as f32;
    for py in 0..size {
        for px in 0..size {
            let mut hits = 0_u32;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let x = (px as f32 + (sx as f32 + 0.5) / SAMPLES as f32) * step;
                    let y = (py as f32 + (sy as f32 + 0.5) / SAMPLES as f32) * step;
                    if inside(glyph, x, y) {
                        hits += 1;
                    }
                }
            }
            if hits == 0 {
                continue;
            }
            let coverage = (hits * 255 / (SAMPLES * SAMPLES)) as u8;
            let offset = ((py * size + px) * 4) as usize;
            bitmap[offset] = premultiply(color[2], coverage);
            bitmap[offset + 1] = premultiply(color[1], coverage);
            bitmap[offset + 2] = premultiply(color[0], coverage);
            bitmap[offset + 3] = coverage;
        }
    }
    bitmap
}

/// Alpha channel of one pixel.
#[cfg(test)]
fn alpha_at(bitmap: &[u8], size: u32, x: u32, y: u32) -> u8 {
    bitmap[((y * size + x) * 4 + 3) as usize]
}

#[cfg(test)]
mod tests {
    use super::{alpha_at, inside, render, Glyph, CANONICAL};

    fn alpha(glyph: Glyph, size: u32, x: f32, y: f32) -> u8 {
        let step = CANONICAL / size as f32;
        let px = (x / step) as u32;
        let py = (y / step) as u32;
        alpha_at(&render(glyph, size, [0, 0, 0]), size, px, py)
    }

    #[test]
    fn every_glyph_fills_the_requested_bitmap() {
        for glyph in [Glyph::Keyboard, Glyph::KeyboardFilled, Glyph::Attention] {
            for size in [16, 20, 24, 32] {
                let bitmap = render(glyph, size, [0, 0, 0]);
                assert_eq!(bitmap.len(), (size * size * 4) as usize);
                let painted = bitmap.chunks(4).filter(|pixel| pixel[3] > 0).count();
                let total = (size * size) as usize;
                assert!(
                    painted > total / 5,
                    "{glyph:?} at {size}px covered {painted} of {total} pixels"
                );
            }
        }
    }

    #[test]
    fn color_channels_are_premultiplied_bgra() {
        let bitmap = render(Glyph::KeyboardFilled, 32, [10, 20, 30]);
        let opaque = bitmap
            .chunks(4)
            .find(|pixel| pixel[3] == 255)
            .expect("a filled body has fully covered pixels");
        assert_eq!(opaque, [30, 20, 10, 255]);
    }

    #[test]
    fn the_outline_keyboard_keeps_its_interior_empty() {
        assert!(inside(Glyph::Keyboard, 16.0, 9.5), "top border");
        assert!(
            !inside(Glyph::Keyboard, 16.0, 14.7),
            "gap between the key rows"
        );
        assert!(
            inside(Glyph::KeyboardFilled, 16.0, 14.7),
            "the filled body is solid"
        );
    }

    #[test]
    fn the_filled_keyboard_knocks_out_its_keys() {
        assert!(!inside(Glyph::KeyboardFilled, 6.4, 13.1));
        assert!(inside(Glyph::Keyboard, 6.4, 13.1));
    }

    #[test]
    fn attention_draws_a_ring_and_an_exclamation() {
        assert!(alpha(Glyph::Attention, 32, 16.0, 3.0) > 0, "ring");
        assert_eq!(alpha(Glyph::Attention, 32, 16.0, 31.0), 0, "no dot below");
        assert!(inside(Glyph::Attention, 16.0, 12.0), "bar");
        assert!(inside(Glyph::Attention, 16.0, 21.6), "dot");
        assert!(
            !inside(Glyph::Attention, 16.0, 18.5),
            "gap between the bar and the dot"
        );
    }

    #[test]
    fn glyphs_are_symmetric_about_the_vertical_axis() {
        for glyph in [Glyph::Keyboard, Glyph::KeyboardFilled, Glyph::Attention] {
            for column in 0..CANONICAL as u32 {
                let x = column as f32 + 0.5;
                for row in 0..CANONICAL as u32 {
                    let y = row as f32 + 0.5;
                    assert_eq!(
                        inside(glyph, x, y),
                        inside(glyph, CANONICAL - x, y),
                        "{glyph:?} at ({x}, {y})"
                    );
                }
            }
        }
    }
}
