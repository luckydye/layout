use eframe::egui::{Color32, Context, CornerRadius, Frame, Margin, Shadow, Stroke, Theme, Visuals, vec2};

pub const DESK: Color32 = Color32::from_rgb(0xE9, 0xE5, 0xDC);
pub const DESK_DOT: Color32 = Color32::from_rgb(0xD3, 0xCD, 0xC0);
pub const PANEL: Color32 = Color32::from_rgb(0xF8, 0xF6, 0xF1);
pub const FIELD: Color32 = Color32::from_rgb(0xEE, 0xEA, 0xE1);
pub const HOVER: Color32 = Color32::from_rgb(0xE4, 0xDE, 0xD2);
pub const LINE: Color32 = Color32::from_rgb(0xDD, 0xD7, 0xCB);
pub const INK: Color32 = Color32::from_rgb(0x26, 0x23, 0x1F);
pub const MUTED: Color32 = Color32::from_rgb(0x7A, 0x73, 0x69);
/// Choices that are not available.
pub const DISABLED: Color32 = Color32::from_rgb(0xC4, 0xBE, 0xB2);
pub const ACCENT: Color32 = Color32::from_rgb(0x2F, 0x62, 0xC9);
pub const SPRING: Color32 = Color32::from_rgb(0x2E, 0x8B, 0x74);
pub const DANGER: Color32 = Color32::from_rgb(0xC8, 0x3A, 0x2B);

/// Floats above the canvas.
pub fn card(margin: i8) -> Frame {
    let shadow = Shadow { offset: [0, 4], blur: 18, spread: 0, color: Color32::from_black_alpha(36) };
    Frame::new().fill(PANEL).corner_radius(10).inner_margin(margin).shadow(shadow)
}

pub fn apply(ctx: &Context) {
    ctx.set_theme(Theme::Light);
    ctx.all_styles_mut(|style| {
        let mut visuals = Visuals::light();
        visuals.panel_fill = PANEL;
        visuals.window_fill = PANEL;
        visuals.window_stroke = Stroke::new(1.0, LINE);
        visuals.extreme_bg_color = Color32::WHITE;
        visuals.selection.bg_fill = Color32::from_rgb(0xD5, 0xE0, 0xF6);
        visuals.selection.stroke = Stroke::new(1.0, ACCENT);
        let widgets = &mut visuals.widgets;
        for (widget, fill) in [
            (&mut widgets.noninteractive, PANEL),
            (&mut widgets.inactive, FIELD),
            (&mut widgets.hovered, HOVER),
            (&mut widgets.active, HOVER),
            (&mut widgets.open, HOVER),
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = fill;
            widget.fg_stroke = Stroke::new(1.0, INK);
            widget.corner_radius = CornerRadius::same(6);
            widget.expansion = 0.0;
        }
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        style.visuals = visuals;
        style.spacing.item_spacing = vec2(8.0, 7.0);
        style.spacing.button_padding = vec2(9.0, 4.0);
        style.spacing.window_margin = Margin::same(12);
        style.spacing.slider_width = 110.0;
        // As tall as a button, so labels line up with the fields beside them.
        style.spacing.interact_size.y = 26.0;
    });
}
