//! The arch: a lowercase n as a sound wave over its source, a dot that is only there when on.
//! Measures are on an 18 by 18 grid, the size of the menu bar icon.
use eframe::egui::{Color32, Painter, Pos2, Shape, Stroke, vec2};
use std::f32::consts::PI;

pub const SIZE: f32 = 18.0;
/// The arch does not touch the sides of the grid.
pub const SIDE: f32 = MIDDLE - RADIUS - WIDTH / 2.0;
const MIDDLE: f32 = 9.0;
const SHOULDER: f32 = 8.8;
const FOOT: f32 = 15.0;
const RADIUS: f32 = 5.8;
const WIDTH: f32 = 2.4;
const DOT: (f32, f32) = (12.7, 2.3);

/// Whether a point on the grid is part of the icon.
pub fn covers(x: f32, y: f32, on: bool) -> bool {
    let x = (x - MIDDLE).abs();
    let arch = if y < SHOULDER {
        x.hypot(y - SHOULDER) - RADIUS
    } else {
        (x - RADIUS).hypot((y - FOOT).max(0.0))
    };
    arch.abs() <= WIDTH / 2.0 || (on && x.hypot(y - DOT.0) <= DOT.1)
}

/// Draws the icon with its grid's top left corner at `at`.
pub fn draw(painter: &Painter, at: Pos2, on: bool, color: Color32) {
    let place = |x: f32, y: f32| at + vec2(x, y);
    let mut line = vec![place(MIDDLE - RADIUS, FOOT)];
    line.extend((0..=32).map(|i| {
        let (sin, cos) = (PI * i as f32 / 32.0).sin_cos();
        place(MIDDLE - RADIUS * cos, SHOULDER - RADIUS * sin)
    }));
    line.push(place(MIDDLE + RADIUS, FOOT));
    painter.add(Shape::line(line, Stroke::new(WIDTH, color)));
    for x in [MIDDLE - RADIUS, MIDDLE + RADIUS] {
        painter.circle_filled(place(x, FOOT), WIDTH / 2.0, color);
    }
    if on {
        painter.circle_filled(place(MIDDLE, DOT.0), DOT.1, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dot_is_only_there_when_on() {
        assert!(covers(MIDDLE, DOT.0, true) && !covers(MIDDLE, DOT.0, false));
        for on in [true, false] {
            assert!(covers(MIDDLE, SHOULDER - RADIUS, on), "top of the arch");
            assert!(covers(MIDDLE - RADIUS, FOOT, on) && covers(MIDDLE + RADIUS, FOOT, on));
            assert!(!covers(MIDDLE, SHOULDER, on) && !covers(0.5, 0.5, on));
        }
    }
}
