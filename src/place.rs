//! Where the windows go, in physical screen pixels. Pure geometry, so every display layout
//! can be tested.
//!
//! The pill sits in one corner of a larger invisible canvas, which gives the panel room to
//! grow. Which corner depends on where the pill is: near the left edge the panel opens to
//! the right, near the top it opens downwards. What is remembered is the pill's own corner
//! on that side, so it stays put when its width changes.

use serde::{Deserialize, Serialize};

/// A display's usable area: left, top, right, bottom.
pub type Area = (i32, i32, i32, i32);

/// The canvas corner the pill sits in. The default is the bottom right.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Anchor {
    pub left: bool,
    pub top: bool,
}

impl Anchor {
    /// The corner closest to the display's own corner, so the panel opens into the
    /// larger side.
    pub fn nearest(center: [f32; 2], area: Area) -> Self {
        let middle = |lo: i32, hi: i32| (lo as f32 + hi as f32) / 2.0;
        Self {
            left: center[0] < middle(area.0, area.2),
            top: center[1] < middle(area.1, area.3),
        }
    }

    /// A pixel just inside the pill from its corner, to ask Windows which display it's on.
    pub fn inside(self, corner: [f32; 2]) -> (i32, i32) {
        let step = |near: bool| if near { 1 } else { -1 };
        (
            corner[0].round() as i32 + step(self.left),
            corner[1].round() as i32 + step(self.top),
        )
    }

    /// Moves `corner` as little as possible so a box of `size` hanging from it fits in
    /// `area`. If the box is too big, the corner itself stays in view.
    pub fn fit(self, corner: [f32; 2], size: [f32; 2], area: Area) -> [f32; 2] {
        let axis = |at: f32, near: bool, size: f32, lo: i32, hi: i32| {
            let (lo, hi) = (lo as f32, hi as f32);
            if near {
                at.min(hi - size).max(lo)
            } else {
                at.max(lo + size).min(hi)
            }
        };
        [
            axis(corner[0], self.left, size[0], area.0, area.2),
            axis(corner[1], self.top, size[1], area.1, area.3),
        ]
    }

    /// The same box's corner on another side.
    pub fn convert(self, corner: [f32; 2], size: [f32; 2], to: Self) -> [f32; 2] {
        let axis = |at: f32, size: f32, from: bool, to: bool| match (from, to) {
            (true, false) => at + size,
            (false, true) => at - size,
            _ => at,
        };
        [
            axis(corner[0], size[0], self.left, to.left),
            axis(corner[1], size[1], self.top, to.top),
        ]
    }

    /// The middle of the box of `size` hanging from `corner`.
    pub fn center(self, corner: [f32; 2], size: [f32; 2]) -> [f32; 2] {
        let half = |at: f32, size: f32, near: bool| at + if near { size } else { -size } / 2.0;
        [
            half(corner[0], size[0], self.left),
            half(corner[1], size[1], self.top),
        ]
    }

    /// The canvas's top-left for a pill corner. `inset` is the strip kept free along the
    /// canvas's top edge.
    pub fn canvas_origin(self, corner: [f32; 2], canvas: (i32, i32), inset: f32) -> (i32, i32) {
        let (x, y) = (corner[0].round() as i32, corner[1].round() as i32);
        (
            if self.left { x } else { x - canvas.0 },
            if self.top {
                y - inset.round() as i32
            } else {
                y - canvas.1
            },
        )
    }

    /// The pill corner for a canvas already on screen; undoes [`Self::canvas_origin`].
    pub fn corner_of(self, window: Area, inset: f32) -> [f32; 2] {
        [
            if self.left { window.0 } else { window.2 } as f32,
            if self.top {
                window.1 as f32 + inset.round()
            } else {
                window.3 as f32
            },
        ]
    }
}

/// Top-left for a whole window that should stay inside `area`. If it's too big, its top
/// left, where the header is, stays in view.
pub fn keep_window(at: (i32, i32), size: (i32, i32), area: Area) -> (i32, i32) {
    (
        at.0.min(area.2 - size.0).max(area.0),
        at.1.min(area.3 - size.1).max(area.1),
    )
}

/// Top-left that centres a window in `area`.
pub fn centered(size: (i32, i32), area: Area) -> (i32, i32) {
    let at = (
        (area.0 + area.2 - size.0) / 2,
        (area.1 + area.3 - size.1) / 2,
    );
    keep_window(at, size, area)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANCHORS: [Anchor; 4] = [
        Anchor {
            left: false,
            top: false,
        },
        Anchor {
            left: true,
            top: false,
        },
        Anchor {
            left: false,
            top: true,
        },
        Anchor {
            left: true,
            top: true,
        },
    ];
    const PILL: [f32; 2] = [221.0, 36.0];
    const INSET: f32 = 2.0;

    /// Display areas: one left of the main one (negative), the main one with a top taskbar,
    /// one above, one to the right, and a very small one.
    const AREAS: [Area; 5] = [
        (-1920, 0, 0, 1080),
        (0, 45, 1920, 1080),
        (300, -1440, 2860, 0),
        (1920, 0, 5760, 2112),
        (0, 0, 800, 560),
    ];

    fn pill_box(anchor: Anchor, corner: [f32; 2], size: [f32; 2]) -> [f32; 4] {
        let a = anchor.convert(
            corner,
            size,
            Anchor {
                left: true,
                top: true,
            },
        );
        [a[0], a[1], a[0] + size[0], a[1] + size[1]]
    }

    fn within(b: [f32; 4], area: Area) -> bool {
        b[0] >= area.0 as f32
            && b[1] >= area.1 as f32
            && b[2] <= area.2 as f32
            && b[3] <= area.3 as f32
    }

    #[test]
    fn pill_reaches_all_four_corners_of_every_display() {
        for area in AREAS {
            let (l, t, r, b) = (area.0 as f32, area.1 as f32, area.2 as f32, area.3 as f32);
            for anchor in ANCHORS {
                // Drag far past each corner of the display.
                for (x, y) in [(l, t), (r, t), (l, b), (r, b)] {
                    let far = [x + (x - (l + r) / 2.0) * 9.0, y + (y - (t + b) / 2.0) * 9.0];
                    let corner = anchor.fit(far, PILL, area);
                    let got = pill_box(anchor, corner, PILL);
                    assert!(within(got, area), "{anchor:?} {area:?} {got:?}");
                    let touches_x = if x == l { got[0] == l } else { got[2] == r };
                    let touches_y = if y == t { got[1] == t } else { got[3] == b };
                    assert!(touches_x && touches_y, "{anchor:?} {area:?} {got:?}");
                }
            }
        }
    }

    #[test]
    fn switching_sides_after_a_drag_does_not_move_the_pill() {
        for from in ANCHORS {
            for to in ANCHORS {
                let corner = [-900.0, 300.0];
                let moved = from.convert(corner, PILL, to);
                assert_eq!(pill_box(from, corner, PILL), pill_box(to, moved, PILL));
                assert_eq!(from.center(corner, PILL), to.center(moved, PILL));
            }
        }
    }

    #[test]
    fn panel_opens_on_screen_wherever_the_pill_is() {
        for scale in [1.0, 1.25, 1.5] {
            let pill = PILL.map(|v| v * scale);
            let panel = [320.0 * scale, 334.0 * scale];
            for area in &AREAS[..4] {
                for step in 0..=400 {
                    let at = [
                        area.0 as f32 + (area.2 - area.0) as f32 * (step % 21) as f32 / 20.0,
                        area.1 as f32 + (area.3 - area.1) as f32 * (step / 21) as f32 / 19.0,
                    ];
                    let dropped = Anchor::default().fit(at, pill, *area);
                    let center = Anchor::default().center(dropped, pill);
                    let anchor = Anchor::nearest(center, *area);
                    let corner = Anchor::default().convert(dropped, pill, anchor);
                    let open = anchor.fit(corner, panel, *area);
                    assert!(within(pill_box(anchor, open, panel), *area));
                    // Closing it returns to exactly where the pill was.
                    assert_eq!(anchor.fit(corner, pill, *area), corner);
                }
            }
        }
    }

    #[test]
    fn the_display_question_is_asked_inside_the_pill() {
        // Two displays meet at x = 0: a pill on either side must find its own display.
        let on_left = Anchor::default().inside([0.0, 500.0]);
        let on_right = Anchor {
            left: true,
            top: false,
        }
        .inside([0.0, 500.0]);
        assert!(on_left.0 < 0 && on_right.0 > 0);
    }

    #[test]
    fn canvas_and_corner_agree() {
        for anchor in ANCHORS {
            let corner = [-1700.0, 45.0];
            let (x, y) = anchor.canvas_origin(corner, (425, 575), INSET);
            assert_eq!(anchor.corner_of((x, y, x + 425, y + 575), INSET), corner);
        }
    }

    #[test]
    fn a_pill_on_a_missing_display_comes_back_into_view() {
        // Saved on the left display, which is then unplugged: Windows names the nearest one.
        let anchor = Anchor {
            left: true,
            top: true,
        };
        let main = AREAS[1];
        let corner = anchor.fit([-1900.0, 10.0], PILL, main);
        assert!(within(pill_box(anchor, corner, PILL), main));
    }

    #[test]
    fn full_view_header_is_always_reachable() {
        for area in AREAS {
            let (x, y) = centered((1250, 850), area);
            assert!(x >= area.0 && y >= area.1);
            assert_eq!(
                keep_window((-99_999, -99_999), (1250, 850), area),
                (area.0, area.1)
            );
        }
    }
}
