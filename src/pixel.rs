//! Pixel digits drawn as squares, like a handheld console's dot-matrix LCD.
//!
//! Every glyph is a 5x7 grid. Unlit cells are drawn too, faintly, the way an LCD shows
//! its ghost pixels. Squares are snapped to physical pixels so the digits stay crisp at
//! any Windows scale.

use egui::{Color32, Painter, Pos2, Rect};

const ROWS: usize = 7;

/// 5-wide glyphs, one bitmask per row, top to bottom.
fn glyph(c: char) -> Option<(usize, [u8; ROWS])> {
    Some(match c {
        '0' => (
            5,
            [
                0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110,
            ],
        ),
        '1' => (
            5,
            [
                0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
            ],
        ),
        '2' => (
            5,
            [
                0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111,
            ],
        ),
        '3' => (
            5,
            [
                0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
            ],
        ),
        '4' => (
            5,
            [
                0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
            ],
        ),
        '5' => (
            5,
            [
                0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
            ],
        ),
        '6' => (
            5,
            [
                0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
            ],
        ),
        '7' => (
            5,
            [
                0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
            ],
        ),
        '8' => (
            5,
            [
                0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
            ],
        ),
        '9' => (
            5,
            [
                0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
            ],
        ),
        'L' => (
            5,
            [
                0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
            ],
        ),
        'O' => (
            5,
            [
                0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
            ],
        ),
        'G' => (
            5,
            [
                0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
            ],
        ),
        '-' => (5, [0, 0, 0, 0b11111, 0, 0, 0]),
        ':' => (1, [0, 0, 1, 0, 1, 0, 0]),
        '/' => (
            5,
            [
                0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000,
            ],
        ),
        _ => return None,
    })
}

/// Width in points of `text` at `cell` points per pixel (1 cell gap between glyphs).
pub fn width(text: &str, cell: f32) -> f32 {
    let cols: usize = text.chars().filter_map(glyph).map(|(w, _)| w + 1).sum();
    cols.saturating_sub(1) as f32 * cell
}

/// Height in points at `cell` points per pixel.
pub fn height(cell: f32) -> f32 {
    ROWS as f32 * cell
}

/// Draws `text` placed by `align` relative to `anchor` (e.g. right-centre on a row edge).
pub fn draw_at(
    painter: &Painter,
    anchor: Pos2,
    align: egui::Align2,
    text: &str,
    cell: f32,
    lit: Color32,
) {
    let size = egui::vec2(width(text, cell), height(cell));
    let origin = align.anchor_size(anchor, size).min;
    draw(painter, origin, text, cell, lit, Color32::TRANSPARENT);
}

/// Draws `text` with its top-left at `origin`. `ghost` paints unlit cells; pass
/// `Color32::TRANSPARENT` to skip them.
pub fn draw(painter: &Painter, origin: Pos2, text: &str, cell: f32, lit: Color32, ghost: Color32) {
    let ppp = painter.ctx().pixels_per_point();
    let snap = |v: f32| (v * ppp).round() / ppp;
    // A hairline gap between squares reads as LCD pixels; skip it when cells are tiny.
    let gap = if cell * ppp >= 3.0 { 1.0 / ppp } else { 0.0 };
    let mut x = origin.x;
    for c in text.chars() {
        let Some((w, rows)) = glyph(c) else { continue };
        for (r, bits) in rows.iter().enumerate() {
            for col in 0..w {
                let on = bits >> (w - 1 - col) & 1 == 1;
                let color = if on { lit } else { ghost };
                if color == Color32::TRANSPARENT {
                    continue;
                }
                let min = Pos2::new(
                    snap(x + col as f32 * cell),
                    snap(origin.y + r as f32 * cell),
                );
                let max = Pos2::new(
                    snap(x + (col + 1) as f32 * cell) - gap,
                    snap(origin.y + (r + 1) as f32 * cell) - gap,
                );
                painter.rect_filled(Rect::from_min_max(min, max), 0.0, color);
            }
        }
        x += (w + 1) as f32 * cell;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_count_glyph_columns_and_gaps() {
        // "12:34" = four 5-wide digits + one 1-wide colon + four gaps = 25 cells.
        assert!((width("12:34", 2.0) - 50.0).abs() < f32::EPSILON);
        assert!((width("", 2.0)).abs() < f32::EPSILON);
    }

    #[test]
    fn every_timer_character_has_a_glyph() {
        for c in "0123456789:-/LOG".chars() {
            assert!(glyph(c).is_some(), "missing glyph for {c:?}");
        }
    }
}
