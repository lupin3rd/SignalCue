//! The SignalCue mark.
//!
//! One stylized signal, used three times: as the icon next to the wordmark in
//! the top bar, as the window icon the window manager asks for, and as the
//! packaged application icon.
//!
//! The geometry is defined once, in normalized coordinates (0..1 of a square),
//! and consumed by [`paint`] (vectors, crisp at any size) and by
//! [`icon_data`] (RGBA bytes, because the window manager cannot render shapes).
//! `packaging/make-icon.py` mirrors the same numbers to regenerate the PNG the
//! desktop file points at; keep the two in sync.

use eframe::egui;

use crate::theme;

/// The pulse, in normalized tile coordinates: a flat line, one spike up, one
/// spike down through the baseline, then flat again.
const PULSE: [(f32, f32); 6] = [
    (0.16, 0.54),
    (0.40, 0.54),
    (0.50, 0.26),
    (0.60, 0.74),
    (0.70, 0.54),
    (0.84, 0.54),
];

/// Corner radius of the tile, as a fraction of its size.
const TILE_RADIUS: f32 = 0.22;
/// Stroke width of the pulse, as a fraction of the tile size.
const STROKE: f32 = 0.095;
/// Radius of the amber terminal dot, as a fraction of the tile size.
const DOT_RADIUS: f32 = 0.075;
/// Tile fill: the window background, so the mark reads as a window in the bar.
const TILE: egui::Color32 = theme::BG;
/// Square size of the mark in the top bar, in points.
const MARK_SIZE: f32 = 24.0;

/// Draw the application name and its subtitle on a shared baseline.
///
/// Two labels in a horizontal layout would be centred by their boxes, which
/// leaves the subtitle floating: the name has a descender, the subtitle does
/// not. A single [`egui::text::LayoutJob`] with two sections puts them on one
/// baseline, which is what "aligned" means typographically.
pub fn wordmark(ui: &mut egui::Ui, name: &str, tagline: &str) -> egui::Response {
    let name_font = egui::FontId::proportional(18.0);
    let tagline_font = egui::FontId::proportional(11.5);

    let mut job = egui::text::LayoutJob::default();
    job.append(
        name,
        0.0,
        egui::TextFormat {
            font_id: name_font,
            color: theme::OSC,
            ..Default::default()
        },
    );
    if !tagline.is_empty() {
        job.append(
            tagline,
            // Gap between the name and the subtitle.
            10.0,
            egui::TextFormat {
                font_id: tagline_font,
                color: theme::TEXT_DIM,
                ..Default::default()
            },
        );
    }

    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let size = egui::vec2(
        MARK_SIZE + 8.0 + galley.size().x,
        galley.size().y.max(MARK_SIZE),
    );
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());

    let mark = egui::Rect::from_center_size(
        egui::pos2(rect.left() + MARK_SIZE * 0.5, rect.center().y),
        egui::vec2(MARK_SIZE, MARK_SIZE),
    );
    paint(ui.painter(), mark);

    let text = egui::pos2(
        rect.left() + MARK_SIZE + 8.0,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(text, galley, theme::TEXT);

    response
}

/// Paint the mark (tile + pulse + terminal dot) into `rect`.
pub fn paint(painter: &egui::Painter, rect: egui::Rect) {
    let side = rect.width().min(rect.height());
    let tile = egui::Rect::from_center_size(rect.center(), egui::vec2(side, side));
    let radius = egui::CornerRadius::from(side * TILE_RADIUS);

    painter.rect_filled(tile, radius, TILE);
    painter.rect_stroke(
        tile,
        radius,
        egui::Stroke::new(1.0_f32, theme::BORDER),
        egui::StrokeKind::Inside,
    );

    let at = |(x, y): (f32, f32)| egui::pos2(tile.left() + x * side, tile.top() + y * side);
    let width = (side * STROKE).max(1.2);
    let stroke = egui::Stroke::new(width, theme::OSC);

    for pair in PULSE.windows(2) {
        painter.line_segment([at(pair[0]), at(pair[1])], stroke);
    }
    // `line_segment` has no caps: the joints would show a notch at small sizes.
    for point in PULSE {
        painter.circle_filled(at(point), width * 0.5, theme::OSC);
    }

    // Where the signal goes: the amber terminal, the MIDI side of the hub.
    painter.circle_filled(
        at(PULSE[PULSE.len() - 1]),
        (side * DOT_RADIUS).max(width * 0.6),
        theme::MIDI,
    );
}

/// Rasterize the mark for the window manager.
///
/// `size` is in pixels; it should be a multiple of 4 (eframe's requirement for
/// icons). The corners are transparent, so the tile keeps its rounded shape on
/// any panel background.
pub fn icon_data(size: u32) -> egui::IconData {
    let size = size.max(8);
    let mut rgba = vec![0u8; (size * size * 4) as usize];

    // 3×3 subsamples per pixel: the mark is made of diagonals, which alias
    // badly without it.
    const SS: u32 = 3;
    const WEIGHT: f32 = 1.0 / (SS * SS) as f32;

    let side = size as f32;
    let mark = Raster {
        half: side * 0.5,
        radius: side * TILE_RADIUS,
        stroke: side * STROKE * 0.5,
        dot: side * DOT_RADIUS,
        // `sample` works in coordinates relative to the centre of the tile.
        points: PULSE
            .iter()
            .map(|(x, y)| ((x - 0.5) * side, (y - 0.5) * side))
            .collect(),
    };

    for py in 0..size {
        for px in 0..size {
            let mut accum = [0.0f32; 4]; // premultiplied RGBA
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = px as f32 + (sx as f32 + 0.5) / SS as f32 - side * 0.5;
                    let y = py as f32 + (sy as f32 + 0.5) / SS as f32 - side * 0.5;
                    let Some(color) = mark.sample(x, y) else {
                        continue;
                    };
                    let alpha = color.3;
                    accum[0] += color.0 * alpha;
                    accum[1] += color.1 * alpha;
                    accum[2] += color.2 * alpha;
                    accum[3] += alpha;
                }
            }
            let index = ((py * size + px) * 4) as usize;
            let alpha = accum[3] * WEIGHT;
            if alpha > 0.0 {
                // Un-premultiply: IconData wants separate alpha.
                rgba[index] = (accum[0] * WEIGHT / alpha * 255.0)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                rgba[index + 1] = (accum[1] * WEIGHT / alpha * 255.0)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                rgba[index + 2] = (accum[2] * WEIGHT / alpha * 255.0)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                rgba[index + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    egui::IconData {
        rgba,
        width: size,
        height: size,
    }
}

/// Geometry of the mark in pixel units, ready to be sampled.
struct Raster {
    half: f32,
    radius: f32,
    stroke: f32,
    dot: f32,
    points: Vec<(f32, f32)>,
}

impl Raster {
    /// Colour of one sample, as `(r, g, b, a)` in `0..=1`, or `None` outside
    /// the rounded tile.
    fn sample(&self, x: f32, y: f32) -> Option<(f32, f32, f32, f32)> {
        let tile = round_box_distance(x, y, self.half, self.radius);
        if tile > 0.0 {
            return None;
        }

        let rgb = |color: egui::Color32| {
            (
                color.r() as f32 / 255.0,
                color.g() as f32 / 255.0,
                color.b() as f32 / 255.0,
            )
        };

        let (dx, dy) = *self.points.last()?;
        if (x - dx).hypot(y - dy) <= self.dot {
            let (r, g, b) = rgb(theme::MIDI);
            return Some((r, g, b, 1.0));
        }

        for pair in self.points.windows(2) {
            if segment_distance(x, y, pair[0], pair[1]) <= self.stroke {
                let (r, g, b) = rgb(theme::OSC);
                return Some((r, g, b, 1.0));
            }
        }

        // A one-pixel border so the tile does not dissolve into a dark panel.
        let (r, g, b) = rgb(if tile >= -1.0 { theme::BORDER } else { TILE });
        Some((r, g, b, 1.0))
    }
}

/// Signed distance to a rounded box centred on the origin.
fn round_box_distance(x: f32, y: f32, half: f32, radius: f32) -> f32 {
    let qx = x.abs() - half + radius;
    let qy = y.abs() - half + radius;
    let outside = qx.max(0.0).hypot(qy.max(0.0));
    outside + qx.max(qy).min(0.0) - radius
}

/// Distance from a point to a segment.
fn segment_distance(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (ax, ay) = a;
    let (bx, by) = b;
    let vx = bx - ax;
    let vy = by - ay;
    let len2 = vx * vx + vy * vy;
    let t = if len2 <= f32::EPSILON {
        0.0
    } else {
        (((px - ax) * vx + (py - ay) * vy) / len2).clamp(0.0, 1.0)
    };
    (px - (ax + t * vx)).hypot(py - (ay + t * vy))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_at(icon: &egui::IconData, x: u32, y: u32) -> u8 {
        icon.rgba[((y * icon.width + x) * 4 + 3) as usize]
    }

    #[test]
    fn the_pulse_moves_left_to_right() {
        // A signal glyph must read as travelling outwards; a zig-zag that goes
        // back would look like noise.
        for pair in PULSE.windows(2) {
            assert!(pair[1].0 > pair[0].0, "{pair:?}");
        }
        assert!(
            PULSE
                .iter()
                .all(|(x, y)| (0.0..=1.0).contains(x) && (0.0..=1.0).contains(y))
        );
    }

    #[test]
    fn icon_has_the_requested_size_and_is_opaque_in_the_middle() {
        let icon = icon_data(64);
        assert_eq!(icon.width, 64);
        assert_eq!(icon.height, 64);
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);
        assert_eq!(alpha_at(&icon, 32, 32), 255);
    }

    #[test]
    fn icon_corners_are_transparent() {
        let icon = icon_data(64);
        assert_eq!(alpha_at(&icon, 0, 0), 0, "angolo in alto a sinistra");
        assert_eq!(alpha_at(&icon, 63, 63), 0, "angolo in basso a destra");
    }

    #[test]
    fn icon_uses_the_two_accent_hues() {
        let icon = icon_data(64);
        let green = icon
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[1] > p[0] + 40 && p[1] > p[2] + 20 && p[3] > 128);
        let amber = icon
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[0] > p[2] + 60 && p[1] > p[2] + 20 && p[3] > 128);
        assert!(green, "manca il segnale OSC");
        assert!(amber, "manca il terminale MIDI");
    }

    #[test]
    fn icon_rendering_is_stable_across_sizes() {
        for size in [8, 16, 32, 256] {
            let icon = icon_data(size);
            assert_eq!(icon.rgba.len(), (size * size * 4) as usize);
            assert_eq!(icon.width, size);
        }
    }

    #[test]
    fn distance_helpers_are_sane() {
        assert!(round_box_distance(0.0, 0.0, 10.0, 4.0) < 0.0);
        assert!(round_box_distance(10.0, 10.0, 10.0, 4.0) > 0.0);
        assert!((segment_distance(0.0, 5.0, (-5.0, 0.0), (5.0, 0.0)) - 5.0).abs() < 1e-6);
        assert!(segment_distance(0.0, 0.0, (-5.0, 0.0), (5.0, 0.0)) < 1e-6);
    }
}
