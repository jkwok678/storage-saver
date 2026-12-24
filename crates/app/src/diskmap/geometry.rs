//! Slice shapes in chart units: a 100 × 100 square with the chart centred at (50, 50).
//! Angles start at 12 o'clock and run clockwise.

use std::f32::consts::{PI, TAU};

use gpui_kit::{PathBuilder, Pixels, Point, point};

use super::layout::LayoutNode;

pub const VIEWBOX: f32 = 100.0;
pub const CENTER: f32 = 50.0;
pub const MAX_RINGS: usize = 4;
const OUTER_RADIUS: f32 = 48.0;
const HOLE_RADIUS: f32 = OUTER_RADIUS * 0.28;
const BAND: f32 = (OUTER_RADIUS - HOLE_RADIUS) / MAX_RINGS as f32;
/// Space left on each side of a ring.
const RING_GAP: f32 = 0.4;

/// Inner and outer radius of the ring at `depth`.
pub fn ring(depth: usize) -> (f32, f32) {
    let start = HOLE_RADIUS + depth as f32 * BAND;
    (start + RING_GAP, start + BAND - RING_GAP)
}

pub fn polar(radius: f32, angle: f32) -> (f32, f32) {
    (CENTER + radius * angle.sin(), CENTER - radius * angle.cos())
}

/// The slice under a point in chart units.
pub fn hit_test(nodes: &[LayoutNode], x: f32, y: f32) -> Option<&LayoutNode> {
    let (dx, dy) = (x - CENTER, y - CENTER);
    let radius = dx.hypot(dy);
    let angle = dx.atan2(-dy).rem_euclid(TAU);
    nodes.iter().find(|node| {
        let (inner, outer) = ring(node.depth);
        (inner..=outer).contains(&radius) && (node.start..node.end).contains(&angle)
    })
}

/// Outline a slice, with `scale` pixels to a chart unit. False when it has no width.
pub fn trace_slice(
    path: &mut PathBuilder,
    node: &LayoutNode,
    origin: Point<Pixels>,
    scale: Pixels,
) -> bool {
    let (inner, outer) = ring(node.depth);
    if node.end <= node.start {
        return false;
    }
    // An arc cannot end where it starts, so a full ring is two halves.
    if node.end - node.start >= TAU - 1e-4 {
        let middle = node.start + PI;
        trace_sector(path, inner, outer, node.start, middle, origin, scale);
        trace_sector(path, inner, outer, middle, node.end, origin, scale);
    } else {
        trace_sector(path, inner, outer, node.start, node.end, origin, scale);
    }
    true
}

fn trace_sector(
    path: &mut PathBuilder,
    inner: f32,
    outer: f32,
    start: f32,
    end: f32,
    origin: Point<Pixels>,
    scale: Pixels,
) {
    let at = |radius, angle| {
        let (x, y) = polar(radius, angle);
        origin + point(scale * x, scale * y)
    };
    let radii = |radius: f32| point(scale * radius, scale * radius);
    let large = end - start > PI;
    path.move_to(at(outer, start));
    path.arc_to(radii(outer), Pixels::ZERO, large, true, at(outer, end));
    path.line_to(at(inner, end));
    path.arc_to(radii(inner), Pixels::ZERO, large, false, at(inner, start));
    path.close();
}

#[cfg(test)]
mod tests {
    use std::f32::consts::FRAC_PI_2;

    use super::*;

    fn close(actual: (f32, f32), expected: (f32, f32)) {
        assert!(
            (actual.0 - expected.0).abs() < 1e-4 && (actual.1 - expected.1).abs() < 1e-4,
            "{actual:?} != {expected:?}"
        );
    }

    #[test]
    fn angles_run_clockwise_from_the_top() {
        close(polar(10.0, 0.0), (50.0, 40.0));
        close(polar(10.0, FRAC_PI_2), (60.0, 50.0));
        close(polar(10.0, PI), (50.0, 60.0));
    }

    #[test]
    fn rings_do_not_touch_and_stay_inside_the_chart() {
        for depth in 1..MAX_RINGS {
            assert!(ring(depth).0 > ring(depth - 1).1);
        }
        assert!(ring(MAX_RINGS - 1).1 < CENTER);
    }
}
