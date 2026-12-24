//! Controls that show what they do instead of naming it. They change the value they are given.

use crate::session::Sizing;
use crate::theme;
use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::ecolor::{hsv_from_rgb, rgb_from_hsv};
use eframe::egui::{
    Align2, Color32, CornerRadius, CursorIcon, DragValue, FontId, Mesh, Painter, Popup, PopupCloseBehavior, Pos2, Rect, Response, RichText, Sense, Shadow, Shape, Stroke,
    StrokeKind, Ui, Vec2, WidgetInfo, WidgetType, pos2, vec2,
};
use layout_engine::constraint::Axis;
use layout_engine::document::{Align, Extent, Hold, Justify, Layout};
use layout_engine::variables::{Value, Variable};

/// The size at the right end of a range. Beyond it there is no limit.
pub const LARGEST: f64 = 2000.0;
pub const UNLIMITED: f64 = 1e5;
pub const MOST_COLUMNS: usize = 12;

/// Width of the button that tells the sides of the padding apart.
pub const SIDES: f32 = 22.0;
/// Every row is a label, a control and a value, in the same columns.
pub const LABEL: f32 = 64.0;
pub const VALUE: f32 = 54.0;
pub const HEIGHT: f32 = 24.0;
/// The field of the colour picker.
pub const PICKER: Vec2 = vec2(216.0, 150.0);
/// Height of the sliders of the colour picker.
pub const SLIDER: f32 = 14.0;

pub fn title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(13.0).color(theme::INK));
}

/// The label of a row whose value can come from a variable. The mark behind it is filled if it does,
/// and then the name of the variable takes the place of the control. Returns what opens the list of
/// variables.
pub fn linkable_label(ui: &mut Ui, label: &str, linked: Option<&Variable>, width: f32) -> Response {
    let rect = self::label(ui, label);
    let area = Rect::from_center_size(rect.right_center() - vec2(5.0, 0.0), vec2(16.0, HEIGHT));
    let mark = ui.interact(area, ui.id().with(("variable", label)), Sense::click());
    let name = format!("Variable for {}", label.to_lowercase());
    mark.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, linked.is_some(), &name));
    let color = match linked {
        Some(_) => theme::ACCENT,
        None if mark.hovered() || mark.has_focus() => theme::INK,
        None => theme::DISABLED,
    };
    draw_mark(ui.painter(), area.center(), color, linked.is_some());
    let Some(variable) = linked else { return mark.on_hover_text("Use a variable") };
    let (rect, chip) = ui.allocate_exact_size(vec2(width, HEIGHT), Sense::click());
    let fill = if chip.hovered() { theme::HOVER } else { ui.style().visuals.selection.bg_fill };
    ui.painter().rect_filled(rect, 6.0, fill);
    draw_variable(ui, rect.shrink2(vec2(7.0, 0.0)), variable, theme::ACCENT);
    mark.union(chip).on_hover_text(format!("Follows {}. Click to change it", variable.name))
}

/// A diamond.
pub fn draw_mark(painter: &Painter, centre: Pos2, color: Color32, is_filled: bool) {
    let points = [vec2(0.0, -4.0), vec2(4.0, 0.0), vec2(0.0, 4.0), vec2(-4.0, 0.0)].map(|corner| centre + corner);
    let fill = if is_filled { color } else { Color32::TRANSPARENT };
    painter.add(Shape::convex_polygon(points.to_vec(), fill, Stroke::new(1.2, color)));
}

/// The name of a variable, with a sample if it is a colour.
pub fn draw_variable(ui: &Ui, rect: Rect, variable: &Variable, ink: Color32) {
    let painter = ui.painter();
    let mut start = rect.left_center();
    if let Value::Color(color) = variable.value {
        let centre = start + vec2(6.0, 0.0);
        painter.circle(centre, 5.5, Color32::WHITE.blend(to_color32(color)), Stroke::new(1.0, theme::LINE));
        start.x += 18.0;
    }
    let mut job = LayoutJob::simple_singleline(variable.name.clone(), FontId::proportional(12.0), ink);
    job.wrap = TextWrapping::truncate_at_width(rect.right() - start.x);
    let galley = painter.layout_job(job);
    painter.galley(start - vec2(0.0, galley.size().y / 2.0), galley, ink);
}

pub fn to_color32(color: [f32; 4]) -> Color32 {
    let [r, g, b, a] = color.map(|channel| (channel * 255.0).round() as u8);
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// One line of a list of variables.
pub fn variable_option(ui: &mut Ui, variable: &Variable, is_active: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(170.0, HEIGHT), Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, is_active, &variable.name));
    if is_active || response.hovered() || response.has_focus() {
        let fill = if is_active { ui.style().visuals.selection.bg_fill } else { theme::HOVER };
        ui.painter().rect_filled(rect, 6.0, fill);
    }
    let ink = if is_active { theme::ACCENT } else { theme::INK };
    let inner = rect.shrink2(vec2(8.0, 0.0));
    draw_variable(ui, inner.with_max_x(inner.right() - 30.0), variable, ink);
    if let Value::Distance(distance) = variable.value {
        let text = format!("{}", (distance * 10.0).round() / 10.0);
        ui.painter().text(inner.right_center(), Align2::RIGHT_CENTER, text, FontId::proportional(12.0), theme::MUTED);
    }
    response.clicked()
}

pub fn label(ui: &mut Ui, label: &str) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(LABEL, HEIGHT), Sense::hover());
    ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, label, FontId::proportional(12.0), theme::MUTED);
    rect
}

pub fn row(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        label(ui, name);
        add(ui);
    });
}

/// Tells the sides of the padding apart. Returns whether it was clicked.
pub fn sides(ui: &mut Ui, is_split: bool) -> bool {
    let (area, response) = ui.allocate_exact_size(vec2(SIDES, HEIGHT), Sense::click());
    let rect = area.with_min_x(area.left() + 2.0);
    let name = "Different padding on each side";
    response.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, is_split, name));
    if is_split || response.hovered() || response.has_focus() {
        let fill = if is_split { ui.style().visuals.selection.bg_fill } else { theme::HOVER };
        ui.painter().rect_filled(rect, 6.0, fill);
    }
    let ink = if is_split { theme::ACCENT } else { theme::MUTED };
    // The four sides of a box, without its corners.
    for side in [vec2(-1.0, 0.0), vec2(0.0, -1.0), vec2(1.0, 0.0), vec2(0.0, 1.0)] {
        let along = side.rot90() * 3.0;
        let middle = rect.center() + side * 5.5;
        ui.painter().line_segment([middle - along, middle + along], Stroke::new(1.5, ink));
    }
    response.on_hover_text(if is_split { "Use the left padding on every side" } else { name }).clicked()
}

/// Space for the control of a row that has a value behind it.
pub fn control_width(ui: &Ui) -> f32 {
    ui.available_width() - VALUE - ui.spacing().item_spacing.x
}

/// Width of the values when a row holds two of them, each with a label.
pub fn half_width(ui: &Ui) -> f32 {
    (ui.available_width() - 3.0 * ui.spacing().item_spacing.x) / 2.0 - LABEL
}

/// A value that cannot be changed here.
pub fn readout(ui: &mut Ui, text: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(VALUE, HEIGHT), Sense::hover());
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(12.0), theme::MUTED);
}

pub struct Segment<'a> {
    pub name: &'a str,
    pub hint: &'a str,
    pub is_active: bool,
    pub is_enabled: bool,
}

/// Exclusive choices side by side on a common track. `draw` paints the content of one. Returns the
/// index of a new choice.
pub fn segmented(
    ui: &mut Ui,
    id: &str,
    size: Vec2,
    segments: &[Segment],
    draw: impl Fn(&Painter, usize, Rect, Color32),
) -> Option<usize> {
    let (track, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(track, 8.0, theme::FIELD);
    let width = track.width() / segments.len() as f32;
    let mut picked = None;
    for (i, segment) in segments.iter().enumerate() {
        let cell = Rect::from_min_size(track.min + vec2(i as f32 * width, 0.0), vec2(width, track.height())).shrink(2.0);
        let sense = if segment.is_enabled { Sense::click() } else { Sense::hover() };
        let response = ui.interact(cell, ui.id().with((id, i)), sense);
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::RadioButton, segment.is_enabled, segment.is_active, segment.name)
        });
        let ink = match (segment.is_active, segment.is_enabled) {
            (true, _) => theme::ACCENT,
            (false, false) => theme::DISABLED,
            (false, true) if response.hovered() || response.has_focus() => theme::INK,
            (false, true) => theme::MUTED,
        };
        if segment.is_active {
            let shadow = Shadow { offset: [0, 1], blur: 3, spread: 0, color: Color32::from_black_alpha(40) };
            ui.painter().add(shadow.as_shape(cell, 6));
            ui.painter().rect_filled(cell, 6.0, Color32::WHITE);
        }
        draw(ui.painter(), i, cell, ink);
        if response.on_hover_text(segment.hint).clicked() && !segment.is_active {
            picked = Some(i);
        }
    }
    picked
}

/// Fixed, fit or fill, with the size or fraction behind it. Returns a new choice.
pub fn sizing(ui: &mut Ui, axis: Axis, options: &[Sizing], current: Option<Sizing>, resolved: f64) -> Option<Sizing> {
    let mut picked = None;
    let kind = std::mem::discriminant::<Sizing>;
    let find = |wanted: Sizing| options.iter().copied().find(|option| kind(option) == kind(&wanted));
    let choices = [
        (find(Sizing::Fixed(0.0)), "Fixed", "Always this size", ""),
        (find(Sizing::Fit), "Fit", "As large as its content", "It needs a width to wrap at"),
        (find(Sizing::Fill(None)), "Fill", "As large as the container allows", "Its container does not hand out space here"),
    ];
    let segments = choices.map(|(option, name, hint, reason)| Segment {
        name,
        hint: if option.is_some() { hint } else { reason },
        is_active: option.is_some() && current.map(|now| kind(&now)) == option.map(|option| kind(&option)),
        is_enabled: option.is_some(),
    });
    row(ui, if axis == Axis::X { "Width" } else { "Height" }, |ui| {
        let size = vec2(control_width(ui), HEIGHT);
        let id = if axis == Axis::X { "width" } else { "height" };
        let index = segmented(ui, id, size, &segments, |painter, i, cell, ink| {
            painter.text(cell.center(), Align2::CENTER_CENTER, choices[i].1, FontId::proportional(12.0), ink);
        });
        picked = index.and_then(|index| choices[index].0);
        match current {
            Some(Sizing::Fixed(size)) => {
                let mut value = size.round();
                let field = DragValue::new(&mut value).range(0.0..=UNLIMITED).max_decimals(0).update_while_editing(false);
                ui.add_sized(vec2(VALUE, HEIGHT), field);
                if value != size.round() {
                    picked = Some(Sizing::Fixed(value));
                }
            }
            Some(Sizing::Fill(Some(fraction))) => {
                let mut value = fraction;
                let field = DragValue::new(&mut value).range(0.1..=20.0).speed(0.02).max_decimals(2).suffix("fr");
                let field = field.custom_formatter(|value, _| format!("{}", (value * 100.0).round() / 100.0));
                let hint = "Share of the free space. 2fr is twice as much as 1fr";
                ui.add_sized(vec2(VALUE, HEIGHT), field).on_hover_text(hint);
                if value != fraction {
                    picked = Some(Sizing::Fill(Some(value)));
                }
            }
            _ => readout(ui, &format!("{resolved:.0}")),
        }
    });
    picked
}

/// Which side of its container an element sticks to. Returns a new choice.
pub fn hold(ui: &mut Ui, axis: Axis, width: f32, current: Hold) -> Option<Hold> {
    let is_across = axis == Axis::X;
    let choices = [
        (Hold::Position, "Free", "Stays where you put it"),
        (Hold::Start(0.0), if is_across { "Left" } else { "Top" }, "Sticks to this side of the container"),
        (Hold::Center(0.0), if is_across { "Centre" } else { "Middle" }, "Stays in the middle of the container"),
        (Hold::End(0.0), if is_across { "Right" } else { "Bottom" }, "Sticks to this side of the container"),
        (Hold::Stretch([0.0; 2]), "Stretch", "Sticks to both sides and grows with the container"),
    ];
    let hints = choices.map(|(_, name, hint)| format!("{name}: {}", hint.to_lowercase()));
    let kind = std::mem::discriminant::<Hold>;
    let segments: [Segment; 5] = std::array::from_fn(|i| Segment {
        name: choices[i].1,
        hint: &hints[i],
        is_active: kind(&choices[i].0) == kind(&current),
        is_enabled: true,
    });
    let id = if is_across { "hold across" } else { "hold down" };
    let index = segmented(ui, id, vec2(width, HEIGHT), &segments, |painter, i, cell, ink| {
        draw_hold(painter, Rect::from_center_size(cell.center(), Vec2::splat(12.0)), ink, axis, choices[i].0);
    });
    index.map(|index| choices[index].0)
}

/// An element next to the line it holds on to.
pub fn draw_hold(painter: &Painter, area: Rect, color: Color32, axis: Axis, hold: Hold) {
    let turn = |v: Vec2| if axis == Axis::X { v } else { vec2(v.y, v.x) };
    let part = |[along, across, length, thickness]: [f32; 4], rounding: f32| {
        let corner = area.min + turn(vec2(along, across)) * area.width();
        painter.rect_filled(Rect::from_min_size(corner, turn(vec2(length, thickness)) * area.width()), rounding, color);
    };
    let line = |along: f32| part([along, 0.0, 0.1, 1.0], 0.0);
    match hold {
        Hold::Position => {
            for sign in [-1.0, 1.0] {
                painter.arrow(area.center(), turn(vec2(6.0 * sign, 0.0)), Stroke::new(1.3, color));
            }
        }
        Hold::Start(_) => {
            line(0.0);
            part([0.2, 0.25, 0.55, 0.5], 1.5);
        }
        Hold::Center(_) => {
            line(0.45);
            part([0.15, 0.25, 0.7, 0.5], 1.5);
        }
        Hold::End(_) => {
            line(0.9);
            part([0.25, 0.25, 0.55, 0.5], 1.5);
        }
        Hold::Stretch(_) => {
            line(0.0);
            line(0.9);
            part([0.2, 0.25, 0.6, 0.5], 1.5);
        }
    }
}

/// Returns the index of a new layout.
pub fn layouts(ui: &mut Ui, options: &[(Layout, &str)], current: &Layout) -> Option<usize> {
    let segments: Vec<Segment> = options
        .iter()
        .map(|(layout, hint)| Segment {
            name: hint,
            hint,
            is_active: std::mem::discriminant(layout) == std::mem::discriminant(current),
            is_enabled: true,
        })
        .collect();
    let mut picked = None;
    row(ui, "Layout", |ui| {
        let size = vec2(ui.available_width(), HEIGHT);
        picked = segmented(ui, "layout", size, &segments, |painter, i, cell, ink| {
            draw_layout(painter, Rect::from_center_size(cell.center(), vec2(18.0, 13.0)), ink, &options[i].0);
        });
    });
    picked
}

/// A wide button that is on or off, with a drawing in front of its name.
pub fn toggle(ui: &mut Ui, size: Vec2, name: &str, hint: &str, is_on: bool, draw: impl FnOnce(&Painter, Rect, Color32)) -> bool {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, is_on, name));
    let (fill, ink) = match (is_on, response.hovered() || response.has_focus()) {
        (true, _) => (ui.style().visuals.selection.bg_fill, theme::ACCENT),
        (false, true) => (theme::HOVER, theme::INK),
        (false, false) => (theme::FIELD, theme::MUTED),
    };
    ui.painter().rect_filled(rect, 8.0, fill);
    draw(ui.painter(), Rect::from_center_size(rect.left_center() + vec2(20.0, 0.0), vec2(20.0, 14.0)), ink);
    ui.painter().text(rect.left_center() + vec2(40.0, 0.0), Align2::LEFT_CENTER, name, FontId::proportional(12.0), ink);
    response.on_hover_text(hint).clicked()
}

/// A title with a switch at the right end of the line.
pub fn title_with_switch(ui: &mut Ui, text: &str, label: &str, hint: &str, is_on: &mut bool) {
    ui.horizontal(|ui| {
        title(ui, text);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
        let track = Rect::from_center_size(rect.right_center() - vec2(14.0, 0.0), vec2(28.0, 16.0));
        let area = Rect::from_min_max(pos2(track.left() - 34.0, rect.top()), rect.max);
        let response = ui.interact(area, ui.id().with(label), Sense::click());
        response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, *is_on, label));
        if response.clicked() {
            *is_on = !*is_on;
        }
        let painter = ui.painter();
        let ink = if response.hovered() || response.has_focus() { theme::INK } else { theme::MUTED };
        painter.text(track.left_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, label, FontId::proportional(12.0), ink);
        let along = ui.ctx().animate_bool(response.id, *is_on);
        painter.rect_filled(track, 8.0, theme::HOVER.lerp_to_gamma(theme::ACCENT, along));
        painter.circle_filled(pos2(track.left() + 8.0 + along * 12.0, track.center().y), 6.0, Color32::WHITE);
        response.on_hover_text(hint);
    });
}

/// Light and dark squares behind something see-through.
pub fn checkerboard(painter: &Painter, rect: Rect, side: f32) {
    painter.rect_filled(rect, 0.0, Color32::WHITE);
    let [columns, rows] = [rect.width(), rect.height()].map(|length| (length / side).ceil() as usize);
    for (column, row) in (0..columns).flat_map(|column| (0..rows).map(move |row| (column, row))) {
        if (column + row) % 2 == 0 {
            let square = Rect::from_min_size(rect.min + vec2(column as f32, row as f32) * side, Vec2::splat(side));
            painter.rect_filled(square.intersect(rect), 0.0, Color32::from_gray(210));
        }
    }
}

/// Blends between colours that are evenly spaced from left to right, or from top to bottom.
pub fn gradient(painter: &Painter, rect: Rect, axis: Axis, stops: &[Color32]) {
    let mut mesh = Mesh::default();
    for (i, color) in stops.iter().enumerate() {
        let along = i as f32 / (stops.len() - 1) as f32;
        let ends = match axis {
            Axis::X => [vec2(along, 0.0), vec2(along, 1.0)],
            Axis::Y => [vec2(0.0, along), vec2(1.0, along)],
        };
        for end in ends {
            mesh.colored_vertex(rect.min + rect.size() * end, *color);
        }
        if i > 0 {
            let next = i as u32 * 2;
            mesh.add_triangle(next - 2, next - 1, next);
            mesh.add_triangle(next - 1, next, next + 1);
        }
    }
    painter.add(mesh);
}

/// Covers the corners of what was painted in `rect` with the colour of the panel.
pub fn round_off(painter: &Painter, rect: Rect, radius: f32) {
    painter.rect_stroke(rect, radius, Stroke::new(4.0, theme::PANEL), StrokeKind::Outside);
    painter.rect_stroke(rect, radius, Stroke::new(1.0, Color32::from_black_alpha(24)), StrokeKind::Inside);
}

pub fn color_handle(painter: &Painter, centre: Pos2, radius: f32, color: Color32) {
    painter.circle_filled(centre + vec2(0.0, 0.5), radius + 1.0, Color32::from_black_alpha(60));
    painter.circle_filled(centre, radius, Color32::WHITE);
    painter.circle_filled(centre, radius - 2.5, color);
}

/// A slider from 0 to 1 on a bar that shows what it does. Returns whether it moved.
pub fn color_slider(ui: &mut Ui, name: &str, value: &mut f32, stops: &[Color32], handle: Color32) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), SLIDER), Sense::CLICK | Sense::DRAG);
    // The handle stays inside the round ends.
    let inner = rect.shrink2(vec2(SLIDER / 2.0, 0.0));
    let pointed = response.interact_pointer_pos().map(|point| ((point.x - inner.left()) / inner.width()).clamp(0.0, 1.0));
    let is_moved = pointed.is_some_and(|pointed| pointed != *value);
    *value = pointed.unwrap_or(*value);
    response.widget_info(|| WidgetInfo::slider(true, *value as f64, name));
    let painter = ui.painter();
    checkerboard(painter, rect, SLIDER / 2.0);
    let (first, last) = (stops[0], stops[stops.len() - 1]);
    gradient(painter, rect.with_max_x(inner.left()), Axis::X, &[first; 2]);
    gradient(painter, inner, Axis::X, stops);
    gradient(painter, rect.with_min_x(inner.right()), Axis::X, &[last; 2]);
    round_off(painter, rect, SLIDER / 2.0);
    color_handle(painter, pos2(inner.left() + *value * inner.width(), rect.center().y), SLIDER / 2.0, handle);
    is_moved
}

/// Saturation to the right, brightness to the top. Hue and opacity below, and both as text.
pub fn color_picker(ui: &mut Ui, color: &mut [f32; 4]) {
    ui.set_width(PICKER.x);
    ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
    ui.spacing_mut().interact_size.y = HEIGHT;
    let [r, g, b, _] = *color;
    // Greys have no hue and black has no saturation, so the last choice is kept beside the colour.
    let id = ui.id().with("hue");
    let kept: Option<([f32; 3], [f32; 3])> = ui.data(|data| data.get_temp(id));
    let [mut hue, mut saturation, mut brightness] = match kept {
        Some((rgb, hsv)) if rgb == [r, g, b] => hsv,
        _ => hsv_from_rgb([r, g, b]).into(),
    };
    let opaque = |rgb: [f32; 3]| to_color32([rgb[0], rgb[1], rgb[2], 1.0]);
    let pure = |hue: f32| opaque(rgb_from_hsv((hue, 1.0, 1.0)));

    let (rect, response) = ui.allocate_exact_size(PICKER, Sense::CLICK | Sense::DRAG);
    let pointed = response.interact_pointer_pos();
    if let Some(point) = pointed {
        let at = ((point - rect.min) / rect.size()).clamp(Vec2::ZERO, Vec2::splat(1.0));
        (saturation, brightness) = (at.x, 1.0 - at.y);
    }
    gradient(ui.painter(), rect, Axis::X, &[Color32::WHITE, pure(hue)]);
    gradient(ui.painter(), rect, Axis::Y, &[Color32::TRANSPARENT, Color32::BLACK]);
    round_off(ui.painter(), rect, 8.0);
    let centre = rect.min + rect.size() * vec2(saturation, 1.0 - brightness);
    let shown = opaque(rgb_from_hsv((hue, saturation, brightness)));
    color_handle(ui.painter(), rect.shrink(8.0).clamp(centre), 8.0, shown);

    let hues = [0, 1, 2, 3, 4, 5, 6].map(|i| pure(i as f32 / 6.0));
    let handle = pure(hue);
    let is_turned = color_slider(ui, "Hue", &mut hue, &hues, handle);
    if is_turned || pointed.is_some() {
        // As precise as the code below shows it.
        let rgb = rgb_from_hsv((hue, saturation, brightness)).map(|channel| (channel * 255.0).round() / 255.0);
        color[..3].copy_from_slice(&rgb);
        ui.data_mut(|data| data.insert_temp(id, (rgb, [hue, saturation, brightness])));
    }

    let whole = opaque([color[0], color[1], color[2]]);
    let handle = Color32::WHITE.blend(to_color32(*color));
    if color_slider(ui, "Opacity", &mut color[3], &[Color32::TRANSPARENT, whole], handle) {
        color[3] = (color[3] * 100.0).round() / 100.0;
    }
    ui.horizontal(|ui| {
        let mut code = whole.to_array()[..3].iter().fold(0, |code, channel| code << 8 | *channel as u32);
        let field = DragValue::new(&mut code)
            .range(0..=0xFFFFFF)
            .speed(0.0)
            .update_while_editing(false)
            .custom_formatter(|code, _| format!("#{:06X}", code as u32))
            .custom_parser(parse_color);
        let width = ui.available_width() - VALUE - ui.spacing().item_spacing.x;
        if ui.add_sized(vec2(width, HEIGHT), field).on_hover_cursor(CursorIcon::Text).changed() {
            let channels = [16, 8, 0].map(|shift| (code >> shift & 0xFF) as f32 / 255.0);
            color[..3].copy_from_slice(&channels);
        }
        percent(ui, &mut color[3], "Opacity");
    });
}

/// Three or six hexadecimal digits, with or without a `#`. `None` if it is something else.
pub fn parse_color(text: &str) -> Option<f64> {
    let digits = text.trim().trim_start_matches('#');
    let digits = match digits.len() {
        3 => digits.chars().flat_map(|digit| [digit; 2]).collect(),
        6 => digits.to_owned(),
        _ => return None,
    };
    u32::from_str_radix(&digits, 16).ok().map(f64::from)
}

/// A wide sample of the color that opens a picker, with a checkerboard behind the right end if it is
/// see-through. An invisible color becomes `initial` when clicked.
pub fn swatch(ui: &mut Ui, width: f32, name: &str, value: &mut [f32; 4], initial: Color32) {
    let (rect, response) = ui.allocate_exact_size(vec2(width, HEIGHT), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::ColorButton, true, name));
    let painter = ui.painter();
    let border = if response.hovered() || response.has_focus() { theme::MUTED } else { theme::LINE };
    let color = to_color32(*value);
    let is_visible = color.a() > 0;
    let (fill, ink, text) = if is_visible {
        let behind = Color32::WHITE.blend(color);
        let ink = if behind.intensity() > 0.6 { theme::INK } else { Color32::WHITE };
        let [r, g, b] = [0, 1, 2].map(|channel| (value[channel] * 255.0).round() as u8);
        (behind, ink, format!("#{r:02X}{g:02X}{b:02X}"))
    } else {
        (theme::PANEL, theme::MUTED, "None".into())
    };
    painter.rect_filled(rect, 6.0, fill);
    if is_visible && !color.is_opaque() {
        let side = HEIGHT / 4.0;
        for (column, row) in (0..8).flat_map(|column| (0..4).map(move |row| (column, row))).filter(|(column, row)| (column + row) % 2 == 0) {
            let corner = rect.right_top() + vec2(-(column + 1) as f32, row as f32) * side;
            let rounding = CornerRadius { ne: if (column, row) == (0, 0) { 6 } else { 0 }, ..CornerRadius::ZERO };
            painter.rect_filled(Rect::from_min_size(corner, Vec2::splat(side)), rounding, Color32::from_gray(190).blend(color));
        }
    }
    painter.rect_stroke(rect, 6.0, Stroke::new(1.0, border), StrokeKind::Inside);
    painter.text(rect.left_center() + vec2(9.0, 0.0), Align2::LEFT_CENTER, text, FontId::proportional(12.0), ink);
    if !is_visible && response.clicked() && !Popup::is_id_open(ui.ctx(), Popup::default_response_id(&response)) {
        *value = initial.to_normalized_gamma_f32();
    }
    Popup::from_toggle_button_response(&response)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .frame(theme::card(12))
        .gap(6.0)
        .show(|ui| color_picker(ui, value));
    if !is_visible {
        response.on_hover_text("Click to add");
    }
}

pub fn amount(ui: &mut Ui, width: f32, value: &mut f32, highest: f32, hint: &str) {
    let field = DragValue::new(value)
        .range(0.0..=highest)
        .speed(0.25)
        .max_decimals(1)
        .custom_formatter(|value, _| ((value * 10.0).round() / 10.0).to_string());
    ui.add_sized(vec2(width, HEIGHT), field).on_hover_text(hint);
}

/// A fraction shown as a percentage.
pub fn percent(ui: &mut Ui, value: &mut f32, hint: &str) {
    let mut shown = (*value * 100.0).round();
    let field = DragValue::new(&mut shown).range(0.0..=100.0).speed(0.5).max_decimals(0).suffix("%");
    if ui.add_sized(vec2(VALUE, HEIGHT), field).on_hover_text(hint).changed() {
        *value = shown / 100.0;
    }
}

pub fn axis_icon(painter: &Painter, area: Rect, axis: Axis) {
    let arm = if axis == Axis::X { vec2(7.0, 0.0) } else { vec2(0.0, 7.0) };
    for arm in [arm, -arm] {
        painter.arrow(area.center(), arm, Stroke::new(1.3, theme::MUTED));
    }
}

/// Draws boxes given as fractions of `area`: left, top, width, height.
pub fn boxes(painter: &Painter, area: Rect, color: Color32, boxes: &[[f32; 4]]) {
    for [left, top, width, height] in boxes {
        let corner = area.min + area.size() * vec2(*left, *top);
        painter.rect_filled(Rect::from_min_size(corner, area.size() * vec2(*width, *height)), 1.5, color);
    }
}

pub fn draw_layout(painter: &Painter, area: Rect, color: Color32, layout: &Layout) {
    let drawing: &[[f32; 4]] = match layout {
        Layout::Free => &[[0.0, 0.05, 0.4, 0.45], [0.5, 0.35, 0.5, 0.3], [0.15, 0.7, 0.3, 0.3]],
        Layout::Row { .. } => &[[0.0, 0.0, 0.28, 1.0], [0.36, 0.0, 0.28, 1.0], [0.72, 0.0, 0.28, 1.0]],
        Layout::Column { .. } => &[[0.0, 0.0, 1.0, 0.26], [0.0, 0.37, 1.0, 0.26], [0.0, 0.74, 1.0, 0.26]],
        Layout::Wrap { .. } => {
            &[[0.0, 0.0, 0.35, 0.42], [0.43, 0.0, 0.57, 0.42], [0.0, 0.56, 0.5, 0.42], [0.58, 0.56, 0.25, 0.42]]
        }
        Layout::Grid { .. } => {
            &[[0.0, 0.0, 0.46, 0.44], [0.54, 0.0, 0.46, 0.44], [0.0, 0.56, 0.46, 0.44], [0.54, 0.56, 0.46, 0.44]]
        }
    };
    boxes(painter, area, color, drawing);
}

/// Three children of different length, placed the way a row or column would.
pub fn arrange(area: Rect, is_row: bool, justify: Justify, align: Align) -> [Rect; 3] {
    let turn = |v: Vec2| if is_row { v } else { vec2(v.y, v.x) };
    let size = turn(area.size());
    let thickness = size.x * 0.14;
    let content = thickness * 4.0;
    let free = size.x - content;
    let (start, gap) = match justify {
        Justify::Start => (0.0, thickness / 2.0),
        Justify::Center => (free / 2.0, thickness / 2.0),
        Justify::End => (free, thickness / 2.0),
        Justify::SpaceBetween => (0.0, (size.x - thickness * 3.0) / 2.0),
    };
    let mut along = start;
    [0.5, 0.75, 0.4].map(|length| {
        let length = if align == Align::Stretch { size.y } else { size.y * length };
        let across = match align {
            Align::Start | Align::Stretch => 0.0,
            Align::Center => (size.y - length) / 2.0,
            Align::End => size.y - length,
        };
        let rect = Rect::from_min_size(area.min + turn(vec2(along, across)), turn(vec2(thickness, length)));
        along += thickness + gap;
        rect
    })
}

pub fn draw_children(painter: &Painter, children: [Rect; 3], color: Color32) {
    for child in children {
        painter.rect_filled(child, 2.0, color);
    }
}

/// A picture of the container. Clicking places the children there. Directions in which they are
/// spread or stretched have no place to choose.
pub fn alignment(ui: &mut Ui, is_row: bool, justify: &mut Justify, align: &mut Align) {
    row(ui, "Align", |ui| {
        let half = HEIGHT;
        let gap = vec2(ui.spacing().item_spacing.x, 4.0);
        let width = (ui.available_width() - gap.x) / 2.0;
        let (pad, response) = ui.allocate_exact_size(vec2(width, half * 2.0 + gap.y), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, "Alignment"));
        let painter = ui.painter();
        painter.rect(pad, 8.0, Color32::WHITE, Stroke::new(1.0, theme::LINE), StrokeKind::Inside);
        let inner = pad.shrink2(vec2(9.0, 8.0));

        let is_fixed = (*justify == Justify::SpaceBetween, *align == Align::Stretch);
        let place = |x: usize, y: usize| {
            let (along, across) = if is_row { (x, y) } else { (y, x) };
            let justify = if is_fixed.0 { *justify } else { [Justify::Start, Justify::Center, Justify::End][along] };
            let align = if is_fixed.1 { *align } else { [Align::Start, Align::Center, Align::End][across] };
            (justify, align)
        };
        let third = |value: f32, low: f32, size: f32| (((value - low) / size * 3.0) as usize).min(2);
        let pointed = response
            .hover_pos()
            .map(|p| place(third(p.x, pad.left(), pad.width()), third(p.y, pad.top(), pad.height())))
            .filter(|_| is_fixed != (true, true));
        for x in 0..3 {
            for y in 0..3 {
                let dot = inner.min + inner.size() * vec2(x as f32, y as f32) / 2.0;
                painter.circle_filled(dot, 1.5, theme::DESK_DOT);
            }
        }
        if let Some((justify, align)) = pointed.filter(|pointed| *pointed != (*justify, *align)) {
            draw_children(painter, arrange(inner, is_row, justify, align), theme::ACCENT.gamma_multiply(0.25));
        }
        draw_children(painter, arrange(inner, is_row, *justify, *align), theme::ACCENT);
        if let Some(place) = pointed.filter(|_| response.clicked()) {
            (*justify, *align) = place;
        }

        let draw = |justify, align| {
            move |painter: &Painter, area: Rect, color| draw_children(painter, arrange(area, is_row, justify, align), color)
        };
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = gap.y;
            let size = vec2(width, half);
            let spread = draw(Justify::SpaceBetween, Align::Center);
            if toggle(ui, size, "Spread", "Distribute the free space between them", is_fixed.0, spread) {
                *justify = if is_fixed.0 { Justify::Start } else { Justify::SpaceBetween };
            }
            let hint = if is_row { "Make them as tall as the container" } else { "Make them as wide as the container" };
            if toggle(ui, size, "Stretch", hint, is_fixed.1, draw(Justify::Center, Align::Stretch)) {
                *align = if is_fixed.1 { Align::Start } else { Align::Stretch };
            }
        });
    });
}

/// One cell per possible column. Clicking a cell makes it the last one.
pub fn columns(ui: &mut Ui, count: usize) -> usize {
    let (area, response) = ui.allocate_exact_size(vec2(control_width(ui), HEIGHT), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, format!("{count} columns")));
    let step = area.width() / MOST_COLUMNS as f32;
    let pointed = response.hover_pos().map(|p| (((p.x - area.left()) / step) as usize + 1).min(MOST_COLUMNS));
    for i in 0..MOST_COLUMNS {
        let cell = Rect::from_min_size(area.min + vec2(i as f32 * step, 0.0), vec2(step - 2.0, area.height()));
        let color = match pointed {
            _ if i < count => theme::ACCENT,
            Some(pointed) if i < pointed => theme::ACCENT.gamma_multiply(0.25),
            _ => theme::FIELD,
        };
        ui.painter().rect_filled(cell, 3.0, color);
    }
    let picked = pointed.filter(|_| response.clicked());
    response.on_hover_text(match pointed.unwrap_or(count) {
        1 => "1 column".into(),
        columns => format!("{columns} columns"),
    });
    picked.unwrap_or(count)
}

/// Lowest and highest size on a track, with a mark at the current one.
pub fn range(ui: &mut Ui, name: &str, is_width: bool, resolved: f64, extent: &mut Extent) {
    // Fields need a finite number, so the highest one stands for no limit.
    let (mut min, mut max) = (extent.min, extent.max.min(UNLIMITED));
    ui.horizontal(|ui| {
        let (icon, response) = ui.allocate_exact_size(vec2(16.0, 26.0), Sense::hover());
        response.on_hover_text(name);
        axis_icon(ui.painter(), icon, if is_width { Axis::X } else { Axis::Y });

        let field = |ui: &mut Ui, value: &mut f64, lowest: f64, highest: f64, hint: &str| {
            let text = |value: f64, _| if value >= UNLIMITED { "∞".into() } else { format!("{value:.0}") };
            let field = DragValue::new(value).range(lowest..=highest).custom_formatter(text);
            ui.add_sized(vec2(42.0, 22.0), field).on_hover_text(hint);
        };
        field(ui, &mut min, 0.0, max, "Never smaller than this");

        // Small sizes get more room.
        let fraction = |size: f64| (size.min(LARGEST) / LARGEST).sqrt() as f32;
        let width = ui.available_width() - 42.0 - ui.spacing().item_spacing.x;
        let (area, _) = ui.allocate_exact_size(vec2(width, 26.0), Sense::hover());
        let track = area.shrink2(vec2(6.0, 0.0));
        let at = |size: f64| pos2(track.left() + track.width() * fraction(size), track.center().y);
        let size_at = |x: f32| {
            let along = ((x - track.left()) / track.width()).clamp(0.0, 1.0) as f64;
            (along * along * LARGEST).round()
        };
        for (is_max, value) in [(false, min), (true, max)] {
            let handle = Rect::from_center_size(at(value), vec2(12.0, 26.0));
            let response = ui.interact(handle, ui.id().with((name, is_max)), Sense::drag());
            let response = response.on_hover_cursor(CursorIcon::ResizeHorizontal);
            if let Some(pointer) = response.interact_pointer_pos().filter(|_| response.dragged()) {
                let size = size_at(pointer.x);
                match is_max {
                    true if size >= LARGEST => max = UNLIMITED,
                    true => max = size.max(min),
                    false => min = size.min(max),
                }
            }
        }

        let painter = ui.painter();
        let line = |from: f64, to: f64| Rect::from_two_pos(at(from), at(to)).expand2(vec2(0.0, 2.0));
        painter.rect_filled(line(0.0, LARGEST), 2.0, theme::LINE);
        painter.rect_filled(line(min, max), 2.0, theme::ACCENT.gamma_multiply(0.45));
        painter.vline(at(resolved).x, track.center().y - 6.0..=track.center().y + 6.0, Stroke::new(2.0, theme::INK));
        for limit in [min, max] {
            painter.circle(at(limit), 5.0, Color32::WHITE, Stroke::new(1.5, theme::ACCENT));
        }
        field(ui, &mut max, min, UNLIMITED, "Never larger than this. Drag to the end for no limit");
    });
    extent.min = min;
    extent.max = if max >= UNLIMITED { f64::INFINITY } else { max };
}
