//! Dark theme for SignalCue.
//!
//! egui defaults look like a debug tool. The goal here is a calm, high-contrast
//! surface where the *data* stands out: dark background, muted chrome, two
//! accent hues reserved for the two protocols.

use egui::{Color32, FontFamily, FontId, Style, TextStyle, Visuals, vec2};

pub const BG: Color32 = Color32::from_rgb(0x12, 0x14, 0x18);
pub const PANEL: Color32 = Color32::from_rgb(0x19, 0x1c, 0x22);
pub const WIDGET: Color32 = Color32::from_rgb(0x24, 0x28, 0x31);
pub const WIDGET_HOVER: Color32 = Color32::from_rgb(0x2e, 0x33, 0x3e);
pub const TEXT: Color32 = Color32::from_rgb(0xdd, 0xe2, 0xea);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x8b, 0x93, 0xa1);
pub const BORDER: Color32 = Color32::from_rgb(0x2a, 0x2f, 0x38);

/// OSC accent.
pub const OSC: Color32 = Color32::from_rgb(0x5c, 0xe0, 0xb0);
/// MIDI accent.
pub const MIDI: Color32 = Color32::from_rgb(0xf5, 0xa6, 0x4a);
/// UMP accent (reserved).
pub const UMP: Color32 = Color32::from_rgb(0x8b, 0x9c, 0xf7);
pub const OK: Color32 = Color32::from_rgb(0x4f, 0xcb, 0x77);
pub const WARN: Color32 = Color32::from_rgb(0xe8, 0xc0, 0x4a);
pub const ERROR: Color32 = Color32::from_rgb(0xef, 0x62, 0x62);

pub fn install(ctx: &egui::Context) {
    let mut style = Style::default();

    let mut visuals = Visuals::dark();
    visuals.panel_fill = PANEL;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = BG;
    visuals.faint_bg_color = Color32::from_rgb(0x1e, 0x22, 0x29);
    visuals.override_text_color = Some(TEXT);
    visuals.hyperlink_color = OSC;
    visuals.selection.bg_fill = Color32::from_rgb(0x2c, 0x4a, 0x42);
    visuals.selection.stroke.color = OSC;

    visuals.widgets.noninteractive.bg_fill = PANEL;
    visuals.widgets.noninteractive.bg_stroke.color = BORDER;
    visuals.widgets.noninteractive.fg_stroke.color = TEXT_DIM;

    visuals.widgets.inactive.bg_fill = WIDGET;
    visuals.widgets.inactive.weak_bg_fill = WIDGET;
    visuals.widgets.inactive.fg_stroke.color = TEXT;

    visuals.widgets.hovered.bg_fill = WIDGET_HOVER;
    visuals.widgets.hovered.weak_bg_fill = WIDGET_HOVER;
    visuals.widgets.hovered.bg_stroke.color = Color32::from_rgb(0x3c, 0x44, 0x52);

    visuals.widgets.active.bg_fill = Color32::from_rgb(0x33, 0x3a, 0x46);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(0x33, 0x3a, 0x46);

    visuals.window_stroke.color = BORDER;
    style.visuals = visuals;

    style.spacing.item_spacing = vec2(8.0, 6.0);
    style.spacing.button_padding = vec2(10.0, 5.0);
    style.spacing.interact_size.y = 22.0;

    // The splitter between panels is drawn a single pixel wide: at the default
    // 5 px reach it is nearly impossible to grab without hitting the widget
    // under it. 8 px is still invisible but catches the pointer.
    style.interaction.resize_grab_radius_side = 8.0;

    style.text_styles = [
        (
            TextStyle::Heading,
            FontId::new(17.0, FontFamily::Proportional),
        ),
        (TextStyle::Body, FontId::new(13.5, FontFamily::Proportional)),
        (
            TextStyle::Button,
            FontId::new(13.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Small,
            FontId::new(11.5, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(12.5, FontFamily::Monospace),
        ),
    ]
    .into();

    ctx.set_style(style);
}

pub fn protocol_color(protocol: signalcue_core::Protocol) -> Color32 {
    match protocol {
        signalcue_core::Protocol::Osc => OSC,
        signalcue_core::Protocol::Midi => MIDI,
        signalcue_core::Protocol::Ump => UMP,
    }
}

/// Status dot drawn with the painter.
///
/// Glyphs like U+25CF are missing from egui's bundled fonts and render as
/// tofu boxes, so we draw the shape instead of trusting the font.
pub fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
}

/// Section header for the side panels: a block marker, not a caption.
///
/// The first version was 11 px, uppercase and in `TEXT_DIM`, which read as
/// disabled text: the three titles of the window (sources, destinations,
/// routing) were the least visible labels on screen. Now the title is full
/// brightness at 13 px, sits behind an accent bar and is closed by a hairline,
/// so it separates the blocks instead of blending into them.
pub fn section_title(ui: &mut egui::Ui, text: &str, accent: Color32) {
    ui.add_space(8.0);
    let width = ui.available_width();
    ui.horizontal(|ui| {
        let (bar, _) = ui.allocate_exact_size(vec2(3.0, 15.0), egui::Sense::hover());
        ui.painter().rect_filled(bar, 1.0, accent);
        ui.label(
            egui::RichText::new(text.to_uppercase())
                .size(13.0)
                .strong()
                .color(TEXT),
        );
    });

    let (rule, _) = ui.allocate_exact_size(vec2(width, 1.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rule, 0.0, Color32::from_rgb(0x30, 0x36, 0x41));
    ui.add_space(6.0);
}
