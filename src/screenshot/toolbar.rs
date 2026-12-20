//! LumaShot-style toolbar icons and layout constants.
//!
//! The icon paths are a 1:1 translation of LumaShot's `Renderer::Icon`
//! (src/ui/render.cpp) into GPUI PathBuilder, so the toolbar looks like the
//! original. Coordinates use a 32-unit icon grid scaled by `unit`.

use gpui::{PathBuilder, Point, Pixels, Window, point, px};

/// A point on the 32-unit icon grid.
fn g(cx: f32, cy: f32, unit: f32, x: f32, y: f32) -> Point<Pixels> {
    point(px(cx + x * unit), px(cy + y * unit))
}

/// Draw one LumaShot toolbar icon. `rect` is (left, top, right, bottom) in
/// logical pixels; `color` is 0xAARRGGBB.
pub fn draw_icon(window: &mut Window, id: i32, rect: (f32, f32, f32, f32), color: u32) {
    let (l, t, r, b) = rect;
    let unit = ((r - l).min(b - t)) / 32.0;
    if unit <= 0.0 { return; }
    let cx = (l + r) / 2.0;
    let cy = (t + b) / 2.0;
    let c = gpui::rgba(color);
    let w = px(1.65 * unit);

    let line = |p: &mut PathBuilder, x1: f32, y1: f32, x2: f32, y2: f32| {
        p.move_to(g(cx, cy, unit, x1, y1));
        p.line_to(g(cx, cy, unit, x2, y2));
    };

    match id {
        19 => { // More: three dots
            for x in [-7.0, 0.0, 7.0] {
                window.paint_quad(gpui::fill(gpui::Bounds {
                    origin: point(px(cx + x * unit - 1.9 * unit), px(cy - 1.9 * unit)),
                    size: gpui::size(px(3.8 * unit), px(3.8 * unit)),
                }, c));
            }
        }
        18 => { // Translate: Han-like glyph + Latin A
            let mut p = PathBuilder::stroke(w);
            line(&mut p, -10.0, -7.0, -1.0, -7.0);
            line(&mut p, -5.5, -10.0, -5.5, -7.0);
            line(&mut p, -9.0, -4.0, -2.0, 3.0);
            line(&mut p, -2.0, -4.0, -9.0, 3.0);
            line(&mut p, 1.0, 9.0, 5.0, -2.0);
            line(&mut p, 5.0, -2.0, 9.0, 9.0);
            line(&mut p, 2.6, 5.0, 7.4, 5.0);
            paint_path(window, p, c);
        }
        17 => { // Long capture: page + down arrow
            let mut p = PathBuilder::stroke(w);
            line(&mut p, -7.0, -9.0, 7.0, -9.0);
            line(&mut p, -7.0, -9.0, -7.0, 1.0);
            line(&mut p, 7.0, -9.0, 7.0, 1.0);
            line(&mut p, -7.0, 4.0, -7.0, 6.0);
            line(&mut p, 7.0, 4.0, 7.0, 6.0);
            line(&mut p, 0.0, -5.0, 0.0, 9.0);
            line(&mut p, -4.0, 5.0, 0.0, 9.0);
            line(&mut p, 4.0, 5.0, 0.0, 9.0);
            paint_path(window, p, c);
        }
        14 => { // Number: circle outline with "1"
            let mut p = PathBuilder::stroke(w);
            for i in 0..=24 {
                let th = std::f32::consts::TAU * i as f32 / 24.0;
                let pt = g(cx, cy, unit, 9.0 * th.cos(), 9.0 * th.sin());
                if i == 0 { p.move_to(pt); } else { p.line_to(pt); }
            }
            paint_path(window, p, c);
            let mut p2 = PathBuilder::stroke(w);
            line(&mut p2, -2.0, -4.0, 1.0, -6.0);
            line(&mut p2, 1.0, -6.0, 1.0, 5.0);
            paint_path(window, p2, c);
        }
        0 => { // Select: cursor arrow
            let mut p = PathBuilder::stroke(w);
            line(&mut p, -5.0, -8.0, -5.0, 7.0);
            line(&mut p, -5.0, -8.0, 7.0, 2.0);
            line(&mut p, -5.0, 7.0, 0.0, 3.0);
            line(&mut p, 0.0, 3.0, 4.0, 9.0);
            line(&mut p, 7.0, 2.0, 0.0, 3.0);
            paint_path(window, p, c);
        }
        1 => { // Rectangle
            window.paint_path(outline_rect(cx, cy, unit, -7.0, -6.0, 7.0, 6.0, w), c);
        }
        2 => { // Ellipse
            let mut p = PathBuilder::stroke(w);
            for i in 0..=32 {
                let th = std::f32::consts::TAU * i as f32 / 32.0;
                let pt = g(cx, cy, unit, 7.0 * th.cos(), 7.0 * th.sin());
                if i == 0 { p.move_to(pt); } else { p.line_to(pt); }
            }
            paint_path(window, p, c);
        }
        3 => { // Arrow
            let mut p = PathBuilder::stroke(w);
            line(&mut p, -7.0, 7.0, 7.0, -7.0);
            line(&mut p, -1.0, -7.0, 7.0, -7.0);
            line(&mut p, 7.0, -7.0, 7.0, 1.0);
            paint_path(window, p, c);
        }
        4 => { // Pencil (simplified bezier)
            let mut p = PathBuilder::stroke(w);
            p.move_to(g(cx, cy, unit, 0.0, 0.0));
            p.line_to(g(cx, cy, unit, 7.0, -8.0));
            p.cubic_bezier_to(g(cx, cy, unit, 9.0, -6.0), g(cx, cy, unit, 11.0, -8.0), g(cx, cy, unit, 9.0, -6.0));
            p.line_to(g(cx, cy, unit, 3.0, 2.0));
            paint_path(window, p, c);
            let mut p2 = PathBuilder::stroke(w);
            p2.move_to(g(cx, cy, unit, -1.0, 2.0));
            p2.cubic_bezier_to(g(cx, cy, unit, -7.0, 2.0), g(cx, cy, unit, -3.0, 8.0), g(cx, cy, unit, -9.0, 9.0));
            paint_path(window, p2, c);
            let mut p3 = PathBuilder::stroke(w);
            line(&mut p3, -1.0, 0.0, 4.0, 4.0);
            paint_path(window, p3, c);
        }
        5 => { // Text: T
            let mut p = PathBuilder::stroke(w);
            line(&mut p, -7.0, -7.0, 7.0, -7.0);
            line(&mut p, 0.0, -7.0, 0.0, 8.0);
            paint_path(window, p, c);
        }
        6 => { // Mosaic: checkerboard
            for y in 0..4 {
                for x in 0..4 {
                    if (x + y) % 2 == 0 {
                        window.paint_quad(gpui::fill(gpui::Bounds {
                            origin: g(cx, cy, unit, x as f32 * 4.0 - 8.0, y as f32 * 4.0 - 8.0),
                            size: gpui::size(px(4.0 * unit), px(4.0 * unit)),
                        }, c));
                    }
                }
            }
        }
        7 | 8 => { // Undo / Redo
            let flip = if id == 7 { 1.0 } else { -1.0 };
            let mut p = PathBuilder::stroke(w);
            p.move_to(g(cx, cy, unit, -7.0 * flip, -3.0));
            p.line_to(g(cx, cy, unit, 1.0 * flip, -3.0));
            p.cubic_bezier_to(g(cx, cy, unit, 10.0 * flip, -3.0), g(cx, cy, unit, 10.0 * flip, 8.0), g(cx, cy, unit, 1.0 * flip, 8.0));
            paint_path(window, p, c);
            let mut p2 = PathBuilder::stroke(w);
            line(&mut p2, -7.0 * flip, -3.0, -2.0 * flip, -8.0);
            line(&mut p2, -7.0 * flip, -3.0, -2.0 * flip, 2.0);
            paint_path(window, p2, c);
        }
        9 => { // Save: floppy
            window.paint_path(outline_rect(cx, cy, unit, -7.0, -8.0, 7.0, 8.0, w), c);
            let mut p = PathBuilder::stroke(w);
            line(&mut p, -3.0, -8.0, -3.0, -2.0);
            line(&mut p, -3.0, -2.0, 4.0, -2.0);
            line(&mut p, 4.0, -2.0, 4.0, -8.0);
            line(&mut p, -3.0, 8.0, -3.0, 3.0);
            line(&mut p, -3.0, 3.0, 4.0, 3.0);
            line(&mut p, 4.0, 3.0, 4.0, 8.0);
            paint_path(window, p, c);
        }
        10 => { // Copy: two sheets
            window.paint_path(outline_rect(cx, cy, unit, -7.0, -4.0, 3.0, 8.0, w), c);
            let mut p = PathBuilder::stroke(w);
            line(&mut p, -3.0, -8.0, 7.0, -8.0);
            line(&mut p, 7.0, -8.0, 7.0, 4.0);
            paint_path(window, p, c);
        }
        11 => { // Cancel: X
            let mut p = PathBuilder::stroke(w);
            line(&mut p, -6.0, -6.0, 6.0, 6.0);
            line(&mut p, 6.0, -6.0, -6.0, 6.0);
            paint_path(window, p, c);
        }
        12 => { // Done: check
            let mut p = PathBuilder::stroke(w);
            line(&mut p, -7.0, 0.0, -1.0, 6.0);
            line(&mut p, -1.0, 6.0, 8.0, -6.0);
            paint_path(window, p, c);
        }
        13 => { // Pin
            let mut p = PathBuilder::stroke(w);
            line(&mut p, -5.0, -7.0, 5.0, -7.0);
            line(&mut p, -3.0, -7.0, -3.0, 0.0);
            line(&mut p, 3.0, -7.0, 3.0, 0.0);
            line(&mut p, -6.0, 2.0, 6.0, 2.0);
            line(&mut p, -3.0, 0.0, -6.0, 2.0);
            line(&mut p, 3.0, 0.0, 6.0, 2.0);
            line(&mut p, 0.0, 2.0, 0.0, 9.0);
            paint_path(window, p, c);
        }
        _ => {}
    }
}

fn paint_path(window: &mut Window, p: PathBuilder, c: gpui::Rgba) {
    if let Ok(path) = p.build() { window.paint_path(path, c); }
}

fn outline_rect(cx: f32, cy: f32, unit: f32, l: f32, t: f32, r: f32, b: f32, w: Pixels) -> gpui::Path<Pixels> {
    let mut p = PathBuilder::stroke(w);
    p.move_to(g(cx, cy, unit, l, t));
    p.line_to(g(cx, cy, unit, r, t));
    p.line_to(g(cx, cy, unit, r, b));
    p.line_to(g(cx, cy, unit, l, b));
    p.close();
    p.build().unwrap_or_else(|_| PathBuilder::stroke(w).build().unwrap())
}
