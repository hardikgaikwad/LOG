//! Colours, sizes and motion for the "Pocket console" look: a dark four-shade LCD with
//! one red power LED.

use egui::Color32;

/// Ground of every surface.
pub const G0: Color32 = Color32::from_rgb(0x12, 0x14, 0x10);
/// Raised: hovered rows, unlit pixels, inputs.
pub const G1: Color32 = Color32::from_rgb(0x1b, 0x1f, 0x18);
/// Unlit segments, quiet buttons.
pub const G2: Color32 = Color32::from_rgb(0x26, 0x2b, 0x21);
/// Third shade: mid segments, decorative marks.
pub const G3: Color32 = Color32::from_rgb(0x6b, 0x7a, 0x58);
/// Lit pixels and primary text.
pub const G4: Color32 = Color32::from_rgb(0xd4, 0xdc, 0xc0);
/// Secondary text (7:1 on G0).
pub const T2: Color32 = Color32::from_rgb(0x9a, 0xa8, 0x89);
/// Ghost pixels behind the digits: the raised shade.
pub const GHOST: Color32 = G1;
/// Hovered primary button.
pub const G4_HOVER: Color32 = Color32::from_rgb(0xe4, 0xea, 0xd4);
/// Hovered quiet button.
pub const G2_HOVER: Color32 = Color32::from_rgb(0x30, 0x36, 0x2a);
/// The power LED: lit only while a session is running.
pub const LED: Color32 = Color32::from_rgb(0xe0, 0x48, 0x3e);

/// Hairline: primary text at 10%.
pub fn hairline() -> Color32 {
    G4.gamma_multiply(0.10)
}

/// Day-total shades: the LCD's own four steps, fixed (none, under 2h, under 4h, 4h+).
pub const STEPS: [Color32; 4] = [G1, G2, G3, G4];

/// One easing curve everywhere: a fast-out quint, close to cubic-bezier(0.22, 1, 0.36, 1).
pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(5)
}

/// Pill to panel and back.
pub const GROW_SECS: f32 = 0.26;

/// The pill gliding fully onto a display after it's dropped across an edge.
pub const GLIDE_SECS: f32 = 0.18;
