//! Cards that float above the canvas. They read the session and emit commands.

use crate::controls;
use crate::session::{Backend, Command, Connection, Session, Sizing, Slot};
use crate::stage::{Mode, Stage};
use crate::theme;
use eframe::egui::{
    self, Align2, Color32, ComboBox, DragValue, FontId, Frame, Pos2, Rect, RichText, ScrollArea, Sense, Shadow, Stroke, Ui, pos2,
    vec2,
};
use layout_engine::constraint::{Axis, NodeId, Strength};
use layout_engine::document::*;

pub fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).size(14.0).strong());
}

/// Width of the cards that edit the selection.
pub const CARD: f32 = 270.0;

/// Cards and controls that float above the canvas.
pub struct Overlay {
    pub tab: TreeTab,
    /// The element that is being renamed in the outliner, and its new name.
    pub renaming: Option<(NodeId, String)>,
    /// The open card stays where it appeared while its element is being edited.
    pub placed: Option<((Mode, Vec<NodeId>), Pos2, Align2)>,
}

pub fn floating(ui: &Ui, id: &str, area: Rect, (position, pivot): (Pos2, Align2), add: impl FnOnce(&mut Ui)) {
    let shadow = Shadow { offset: [0, 4], blur: 18, spread: 0, color: Color32::from_black_alpha(36) };
    let frame = Frame::new().fill(theme::PANEL).corner_radius(10).inner_margin(6).shadow(shadow);
    egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Middle)
        .fixed_pos(position)
        .pivot(pivot)
        .constrain_to(area.shrink(12.0))
        .show(ui.ctx(), |ui| frame.show(ui, add));
}

impl Overlay {
    pub fn show(&mut self, ui: &Ui, area: Rect, session: &Session, stage: &mut Stage, commands: &mut Vec<Command>) {
        stage.mode = stage.mode.filter(|mode| mode.is_available(session));
        let corner = area.left_bottom() + vec2(16.0, -16.0);
        floating(ui, "scene", area, (corner, Align2::LEFT_BOTTOM), |ui| {
            mode_button(ui, stage, Mode::Menu, session.scene_names[session.scene_index].into());
        });
        let (status, color) = status(session);
        let text = RichText::new(format!("{status}   {:.1} ms", session.solve_ms)).color(color);
        let corner = area.right_bottom() + vec2(-16.0, -16.0);
        floating(ui, "status", area, (corner, Align2::RIGHT_BOTTOM), |ui| mode_button(ui, stage, Mode::Solver, text));
        if let Some(problem) = problem(session) {
            let position = area.center_bottom() + vec2(0.0, -16.0);
            floating(ui, "problem", area, (position, Align2::CENTER_BOTTOM), |ui| {
                ui.colored_label(theme::DANGER, problem);
            });
        }
        if !session.selection.is_empty() && stage.drag.is_none() && stage.mode != Some(Mode::Text) {
            let bounds = stage.screen_rect(area, session.bounds(&session.selection));
            let position = bounds.center_top() + vec2(0.0, -14.0);
            floating(ui, "modes", area, (position, Align2::CENTER_BOTTOM), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (mode, _, name) in Mode::ALL {
                        if mode.is_contextual() && mode.is_available(session) {
                            // Connecting is all there is to do with several elements.
                            let name = if session.selection.len() > 1 { "Connect" } else { name };
                            mode_button(ui, stage, mode, name.into());
                        }
                    }
                });
            });
        }
        if let Some(id) = session.selected().filter(|_| stage.has_editable_label(session)) {
            label(ui, area, id, session, stage, commands);
        }
        if stage.shows_outliner {
            let corner = area.left_top() + vec2(16.0, 16.0);
            floating(ui, "outliner", area, (corner, Align2::LEFT_TOP), |ui| {
                Frame::new().inner_margin(8).show(ui, |ui| {
                    ui.set_width(230.0);
                    ui.set_max_height(area.height() - 140.0);
                    self.outliner(ui, session, commands);
                });
            });
        }
        match stage.mode {
            Some(Mode::Text) => text_editor(ui, area, session, stage, commands),
            Some(mode) => self.card(ui, area, mode, session, stage, commands),
            None => self.placed = None,
        }
    }

    pub fn outliner(&mut self, ui: &mut Ui, session: &Session, commands: &mut Vec<Command>) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, TreeTab::Elements, "Elements");
            ui.selectable_value(&mut self.tab, TreeTab::Accessibility, "Accessibility");
        });
        ui.separator();
        match self.tab {
            TreeTab::Elements => elements(ui, session, &mut self.renaming, commands),
            TreeTab::Accessibility => {
                let height = (ui.available_height() - 180.0).max(60.0);
                ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                    access_nodes(ui, &accessibility_tree(&session.document), session, commands);
                });
                if let Some(id) = session.selected() {
                    ui.separator();
                    let mut element = session.document.element(id).clone();
                    semantics(ui, &mut element.semantics);
                    if element != *session.document.element(id) {
                        commands.push(Command::Replace(id, Box::new(element)));
                    }
                }
            }
        }
    }

    pub fn card(
        &mut self,
        ui: &Ui,
        area: Rect,
        mode: Mode,
        session: &Session,
        stage: &mut Stage,
        commands: &mut Vec<Command>,
    ) {
        let subject = if mode.is_contextual() { session.selection.clone() } else { vec![] };
        let key = (mode, subject);
        if self.placed.as_ref().is_none_or(|(placed, ..)| *placed != key) {
            let (position, pivot) = place(area, mode, session, stage);
            self.placed = Some((key, position, pivot));
        }
        let (_, position, pivot) = self.placed.as_ref().expect("just placed");
        let height = area.height() - 140.0;
        floating(ui, "card", area, (*position, *pivot), |ui| {
            Frame::new().inner_margin(8).show(ui, |ui| {
                ui.set_width(if mode.is_contextual() { CARD } else { 230.0 });
                // Otherwise the card is limited to the height of the previous one.
                ui.set_max_height(height);
                ScrollArea::vertical().max_height(height).show(ui, |ui| match mode {
                    Mode::Menu => menu(ui, session, stage, commands),
                    Mode::Solver => solver(ui, session),
                    Mode::Extras if session.selected().is_none() => {
                        if !session.selection.is_empty() {
                            connect(ui, session, commands);
                        }
                        constraints(ui, session, commands);
                    }
                    _ => element(ui, session, mode, commands),
                });
            });
        });
    }
}

/// Beside the scene if there is room, so nothing is covered. Otherwise beside the selection, or above the button that opened the card.
pub fn place(area: Rect, mode: Mode, session: &Session, stage: &Stage) -> (Pos2, Align2) {
    match mode {
        Mode::Menu => (area.left_bottom() + vec2(16.0, -64.0), Align2::LEFT_BOTTOM),
        Mode::Solver => (area.right_bottom() + vec2(-16.0, -64.0), Align2::RIGHT_BOTTOM),
        _ if session.selection.is_empty() => (area.right_top() + vec2(-16.0, 16.0), Align2::RIGHT_TOP),
        _ => {
            let bounds = stage.screen_rect(area, session.bounds(&session.selection));
            let scene = stage.screen_rect(area, session.bounds(&session.document.roots));
            let room = |around: Rect| [around.left() - area.left(), area.right() - around.right()];
            let around = if room(scene).iter().any(|room| *room > CARD + 60.0) { scene } else { bounds };
            let [left, right] = room(around);
            if right >= left {
                (pos2(around.right() + 16.0, bounds.top()), Align2::LEFT_TOP)
            } else {
                (pos2(around.left() - 16.0, bounds.top()), Align2::RIGHT_TOP)
            }
        }
    }
}

pub fn mode_button(ui: &mut Ui, stage: &mut Stage, mode: Mode, text: RichText) {
    let (_, key, name) = Mode::ALL.into_iter().find(|(listed, ..)| *listed == mode).expect("every mode is listed");
    let is_open = stage.mode == Some(mode);
    if ui.selectable_label(is_open, text).on_hover_text(format!("{name} ({})", key.name())).clicked() {
        stage.mode = (!is_open).then_some(mode);
    }
}

/// Edits text where it is.
pub fn text_editor(ui: &Ui, area: Rect, session: &Session, stage: &Stage, commands: &mut Vec<Command>) {
    let id = session.selected().expect("text mode needs a selection");
    let mut element = session.document.element(id).clone();
    let text = element.text.as_mut().expect("text mode needs a text");
    let rect = stage.screen_rect(area, session.rect(id));
    let editor = egui::TextEdit::multiline(&mut text.content)
        .font(FontId::proportional(text.size as f32 * stage.zoom))
        .desired_width(rect.width().max(60.0))
        .desired_rows(1)
        .margin(egui::Margin::ZERO);
    let position = rect.min;
    egui::Area::new(egui::Id::new("text")).order(egui::Order::Middle).fixed_pos(position).show(ui.ctx(), |ui| {
        let response = ui.add(editor);
        if ui.memory(|memory| memory.focused().is_none()) {
            response.request_focus();
        }
    });
    if element != *session.document.element(id) {
        commands.push(Command::Replace(id, Box::new(element)));
    }
}

pub fn menu(ui: &mut Ui, session: &Session, stage: &mut Stage, commands: &mut Vec<Command>) {
    for (i, name) in session.scene_names.iter().enumerate() {
        if ui.selectable_label(i == session.scene_index, *name).clicked() {
            commands.push(Command::LoadScene(i));
        }
    }
    ui.separator();
    ui.horizontal(|ui| {
        for (backend, name) in [(Backend::Gpu, "GPU"), (Backend::Cpu, "CPU reference")] {
            if ui.selectable_label(session.backend == backend, name).clicked() {
                commands.push(Command::SetBackend(backend));
            }
        }
    });
    let mut is_animated = session.is_animated;
    if ui.checkbox(&mut is_animated, "Animate").on_hover_text("Move with mass and damping").changed() {
        commands.push(Command::SetAnimated(is_animated));
    }
    ui.checkbox(&mut stage.shows_constraints, "Show constraints (V)");
    ui.checkbox(&mut stage.shows_outliner, "Show outliner (E)");
    ui.separator();
    let action = |ui: &mut Ui, is_enabled: bool, name: &str, key: &str| {
        let button = egui::Button::new(name).shortcut_text(key).min_size(vec2(ui.available_width(), 0.0));
        ui.add_enabled(is_enabled, button).clicked()
    };
    if action(ui, session.selection.is_empty(), "Constraints", "X") {
        stage.mode = Some(Mode::Extras);
    }
    if action(ui, true, "Add box", "A") {
        commands.push(Command::Add);
    }
    if action(ui, true, &format!("Fit ({:.0}%)", stage.zoom * 100.0), "0") {
        stage.needs_fit = true;
    }
    if action(ui, !session.undo.is_empty(), "Undo", "Cmd Z") {
        commands.push(Command::Undo);
    }
    if action(ui, !session.redo.is_empty(), "Redo", "Cmd Shift Z") {
        commands.push(Command::Redo);
    }
    ui.separator();
    for hint in [
        "Esc: close, then select the parent",
        "Enter: edit text or go inside",
        "Arrows: next element",
        "Alt + arrows: reorder",
        "Drag out of or into a container",
        "Cmd while dragging: innermost element",
        "Shift-click: select several",
        "Delete: remove the selection",
        "Click the size to type one",
    ] {
        ui.label(RichText::new(hint).size(11.0).color(theme::MUTED));
    }
}

pub fn flatten(document: &Document, ids: &[NodeId], depth: usize, rows: &mut Vec<(NodeId, usize)>) {
    for id in ids {
        rows.push((*id, depth));
        flatten(document, &document.element(*id).children, depth + 1, rows);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeTab {
    Elements,
    Accessibility,
}

pub fn elements(
    ui: &mut Ui,
    session: &Session,
    renaming: &mut Option<(NodeId, String)>,
    commands: &mut Vec<Command>,
) {
    let mut rows = vec![];
    flatten(&session.document, &session.document.roots, 0, &mut rows);
    let height = ui.spacing().interact_size.y;
    ScrollArea::vertical().auto_shrink([false, true]).show_rows(ui, height, rows.len(), |ui, range| {
        for (id, depth) in &rows[range] {
            let line = ui.horizontal(|ui| {
                ui.add_space(*depth as f32 * 12.0);
                let name = &session.document.element(*id).name;
                if renaming.as_ref().is_some_and(|(renamed, _)| renamed == id) {
                    rename(ui, session, renaming, commands);
                    return;
                }
                let label = egui::Button::selectable(session.selection.contains(id), name);
                let response = ui.add(label.sense(Sense::click_and_drag()));
                response.dnd_set_drag_payload(*id);
                if response.double_clicked() {
                    *renaming = Some((*id, name.clone()));
                }
                if response.clicked() {
                    let extend = ui.input(|input| input.modifiers.shift);
                    commands.push(Command::Select { id: Some(*id), extend });
                }
            });
            drop_target(ui, session, *id, *depth, line.response.rect, commands);
        }
    });
}

/// Takes the place of a name until it is confirmed, or dropped with Escape.
pub fn rename(ui: &mut Ui, session: &Session, renaming: &mut Option<(NodeId, String)>, commands: &mut Vec<Command>) {
    let (id, name) = renaming.as_mut().expect("an element is being renamed");
    let response = ui.add(egui::TextEdit::singleline(name).desired_width(ui.available_width() - 8.0));
    if !response.lost_focus() {
        if !response.has_focus() {
            response.request_focus();
        }
        return;
    }
    if !ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        let element = Element { name: name.clone(), ..session.document.element(*id).clone() };
        commands.push(Command::Replace(*id, Box::new(element)));
    }
    *renaming = None;
}

/// Lets elements be dropped above or below a line of the element list.
pub fn drop_target(ui: &Ui, session: &Session, id: NodeId, depth: usize, line: egui::Rect, commands: &mut Vec<Command>) {
    let area = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), line.y_range())
        .expand2(vec2(0.0, ui.spacing().item_spacing.y / 2.0));
    let response = ui.interact(area, ui.id().with(("drop", id)), Sense::hover());
    let Some(dragged) = response.dnd_hover_payload::<NodeId>().filter(|dragged| **dragged != id) else { return };
    let Some(pointer) = ui.input(|input| input.pointer.latest_pos()) else { return };
    let is_above = pointer.y < area.center().y;
    let slot = session.slot_beside(id, is_above);
    let indent = if slot.parent == Some(id) { depth + 1 } else { depth };
    let y = if is_above { area.top() } else { area.bottom() };
    ui.painter().hline(area.left() + indent as f32 * 12.0..=area.right(), y, Stroke::new(2.0, theme::ACCENT));
    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    if response.dnd_release_payload::<NodeId>().is_some() {
        commands.push(Command::MoveTo(*dragged, slot));
    }
}

pub fn access_nodes(ui: &mut Ui, nodes: &[AccessNode], session: &Session, commands: &mut Vec<Command>) {
    for node in nodes {
        let role = format!("{:?}", node.semantics.role).to_lowercase();
        let text = RichText::new(format!("{role}  {}", node.semantics.label));
        let text = if node.semantics.disabled { text.color(theme::MUTED) } else { text };
        if ui.selectable_label(session.selection.contains(&node.id), text).clicked() {
            commands.push(Command::Select { id: Some(node.id), extend: false });
        }
        if !node.children.is_empty() {
            ui.indent(node.id, |ui| access_nodes(ui, &node.children, session, commands));
        }
    }
}

pub fn choice<T: PartialEq + Clone>(ui: &mut Ui, id: &str, value: &mut T, options: &[(T, &str)], current: &str) {
    ComboBox::from_id_salt(id).selected_text(current).width(110.0).show_ui(ui, |ui| {
        for (option, name) in options {
            if ui.selectable_label(*name == current, *name).clicked() {
                *value = option.clone();
            }
        }
    });
}

pub fn element(ui: &mut Ui, session: &Session, mode: Mode, commands: &mut Vec<Command>) {
    let id = session.selected().expect("the mode needs a selection");
    let original = session.document.element(id);
    let mut element = original.clone();
    let [left, top, right, bottom] = session.rect(id);
    let resolved = [right - left, bottom - top];
    match mode {
        Mode::Design => {
            ui.spacing_mut().item_spacing.y = 8.0;
            controls::title(ui, "Size");
            for axis in Axis::BOTH {
                let (options, current) = (session.sizings(id, axis), session.sizing(original, axis));
                if let Some(sizing) = controls::sizing(ui, axis, &options, current, resolved[axis as usize]) {
                    session.set_sizing(&mut element, axis, sizing);
                }
            }
            if session.is_free(original) {
                ui.add_space(8.0);
                controls::title(ui, "Position");
                for axis in Axis::BOTH {
                    if let Some(hold) = controls::hold(ui, axis, original.hold[axis as usize]) {
                        session.set_hold(&mut element, id, axis, hold);
                    }
                }
            }
            if original.text.is_none() {
                ui.add_space(8.0);
                controls::title(ui, "Children");
                layout(ui, &mut element, resolved);
                controls::switch(ui, "Clip what sticks out", "Hide children beyond the edges", &mut element.style.clip);
            }
            ui.add_space(8.0);
            controls::title(ui, "Style");
            if let Some(text) = &mut element.text {
                controls::row(ui, "Text", |ui| {
                    color(ui, controls::control_width(ui), "Text", &mut text.color, theme::INK);
                    let field = DragValue::new(&mut text.size).range(8.0..=72.0).speed(0.25).max_decimals(0);
                    ui.add_sized(vec2(controls::VALUE, controls::HEIGHT), field).on_hover_text("Text size");
                });
            }
            appearance(ui, &mut element.style);
        }
        Mode::Extras => {
            // Sections are open if the element uses them.
            let section = |name: &str, is_used: bool| egui::CollapsingHeader::new(name).id_salt((id, name)).default_open(is_used);
            let is_limited = element.size.iter().any(|extent| extent.min > 0.0 || extent.max.is_finite());
            section("Size limits", is_limited).show_unindented(ui, |ui| {
                controls::range(ui, "Width", true, resolved[0], &mut element.size[0]);
                controls::range(ui, "Height", false, resolved[1], &mut element.size[1]);
            });
            let is_free = element.size.iter().any(|extent| extent.preferred == Preferred::Any);
            let is_constrained = session.document.constraints.iter().any(|c| c.rule.nodes().contains(&id));
            section("Constraints", is_free || is_constrained).show_unindented(ui, |ui| {
                for (axis, name) in ["Width", "Height"].into_iter().enumerate() {
                    only_constraints(ui, name, resolved[axis], &mut element.size[axis]);
                }
                if ui.add_enabled(right > left, egui::Button::new("Lock aspect ratio")).clicked() {
                    commands.push(Command::Connect(Connection::LockRatio));
                }
                constraints(ui, session, commands);
            });
            section("Material", false).show_unindented(ui, |ui| material(ui, &mut element.material));
        }
        _ => unreachable!("{mode:?} does not edit an element"),
    }
    if element != *original {
        commands.push(Command::Replace(id, Box::new(element)));
    }
}

pub fn only_constraints(ui: &mut Ui, name: &str, resolved: f64, extent: &mut Extent) {
    let mut is_free = extent.preferred == Preferred::Any;
    let hint = "Has no size of its own, only what constraints give it";
    if ui.checkbox(&mut is_free, format!("{name} only from constraints")).on_hover_text(hint).changed() {
        extent.preferred = if is_free { Preferred::Any } else { Preferred::Px(resolved.round()) };
    }
}

/// Name and size below the selected element. Click a size to type one.
pub fn label(ui: &Ui, area: Rect, id: NodeId, session: &Session, stage: &Stage, commands: &mut Vec<Command>) {
    let mut element = session.document.element(id).clone();
    let bounds = stage.screen_rect(area, session.rect(id));
    let frame = Frame::new().fill(theme::ACCENT).corner_radius(4).inner_margin(egui::Margin::symmetric(6, 3));
    egui::Area::new(egui::Id::new("label"))
        .order(egui::Order::Middle)
        .fixed_pos(bounds.center_bottom() + vec2(0.0, 10.0))
        .pivot(Align2::CENTER_TOP)
        .constrain_to(area.shrink(12.0))
        .show(ui.ctx(), |ui| {
            let style = ui.style_mut();
            style.override_font_id = Some(FontId::proportional(11.0));
            style.drag_value_text_style = egui::TextStyle::Small;
            style.visuals.override_text_color = Some(Color32::WHITE);
            style.visuals.extreme_bg_color = theme::ACCENT;
            style.visuals.selection.bg_fill = Color32::from_white_alpha(70);
            style.visuals.text_cursor.stroke.color = Color32::WHITE;
            for widget in [&mut style.visuals.widgets.inactive, &mut style.visuals.widgets.hovered, &mut style.visuals.widgets.active] {
                widget.weak_bg_fill = Color32::TRANSPARENT;
                widget.bg_stroke = Stroke::NONE;
            }
            style.visuals.widgets.hovered.weak_bg_fill = Color32::from_white_alpha(40);
            style.spacing.button_padding = vec2(3.0, 0.0);
            style.spacing.interact_size = vec2(0.0, 14.0);
            style.spacing.item_spacing.x = 2.0;
            frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(&element.name).selectable(false));
                    ui.add_space(6.0);
                    size(ui, id, Axis::X, session, &mut element);
                    ui.label("×");
                    size(ui, id, Axis::Y, session, &mut element);
                });
            });
        });
    if element != *session.document.element(id) {
        commands.push(Command::Replace(id, Box::new(element)));
    }
}

/// Typing a size fixes it. Dragging does nothing here, that is what the handles are for.
pub fn size(ui: &mut Ui, id: NodeId, axis: Axis, session: &Session, element: &mut Element) {
    let shown = session.extent(id, axis).round();
    let mut value = shown;
    let field = DragValue::new(&mut value)
        .speed(0.0)
        .max_decimals(0)
        .suffix(session.size_kind(id, axis))
        .update_while_editing(false);
    ui.add(field).on_hover_cursor(egui::CursorIcon::Text);
    if value != shown {
        session.set_sizing(element, axis, Sizing::Fixed(value));
    }
}

pub fn layout(ui: &mut Ui, element: &mut Element, resolved: [f64; 2]) {
    // Switching keeps the spacing and alignment.
    let gap = element.layout.gap_mut().map_or(12.0, |gap| *gap);
    let (justify, align) = match element.layout {
        Layout::Row { justify, align, .. } | Layout::Column { justify, align, .. } => (justify, align),
        _ => (Justify::Start, Align::Stretch),
    };
    let options = [
        (Layout::Free, "Free", "Anywhere you put them"),
        (Layout::Row { gap, justify, align }, "Row", "Next to each other"),
        (Layout::Column { gap, justify, align }, "Column", "Below each other"),
        (Layout::Wrap { gap }, "Wrap", "Next to each other, continuing on the next line"),
        (Layout::Grid { columns: vec![Track::Fr(1.0); 2], rows: vec![], gap }, "Grid", "In equal columns"),
    ];
    let was_wrap = matches!(element.layout, Layout::Wrap { .. });
    if let Some(index) = controls::layouts(ui, &options, &element.layout) {
        element.layout = options[index].0.clone();
    }
    // Wrapping needs a width to wrap at.
    if matches!(element.layout, Layout::Wrap { .. }) && !was_wrap && element.size[0].preferred == Preferred::Content {
        element.size[0].preferred = Preferred::Px(resolved[0].round());
    }
    match &mut element.layout {
        Layout::Free | Layout::Wrap { .. } => {}
        Layout::Grid { columns, .. } => {
            controls::row(ui, "Columns", |ui| {
                let count = controls::columns(ui, columns.len());
                controls::readout(ui, &count.to_string());
                columns.resize(count, Track::Fr(1.0));
            });
        }
        Layout::Row { justify, align, .. } => controls::alignment(ui, true, justify, align),
        Layout::Column { justify, align, .. } => controls::alignment(ui, false, justify, align),
    }
}

pub fn material(ui: &mut Ui, material: &mut Material) {
    for (value, limit, name, hint) in [
        (&mut material.compliance, 5.0, "Shrinks", "How readily it gets smaller than preferred"),
        (&mut material.expansion, 5.0, "Grows", "How readily it takes up free space"),
        (&mut material.stiffness, 20.0, "Holds position", "Resistance to leaving its authored position"),
        (&mut material.damping, 60.0, "Damping", "How quickly motion fades while animating"),
        (&mut material.mass, 0.05, "Mass", "Inertia while animating"),
    ] {
        let lowest = if name == "Mass" { 0.0001 } else { 0.0 };
        ui.add(egui::Slider::new(value, lowest..=limit).text(name)).on_hover_text(hint);
    }
}

pub fn appearance(ui: &mut Ui, style: &mut Style) {
    controls::row(ui, "Fill", |ui| {
        let [r, g, b] = [0, 1, 2].map(|channel| (style.fill[channel] * 255.0).round() as u8);
        color(ui, controls::control_width(ui), "Fill", &mut style.fill, Color32::from_rgb(r, g, b));
        controls::percent(ui, &mut style.fill[3], "Opacity. 0% removes the fill");
    });
    let is_see_through = style.fill[3] < 1.0;
    let blur = ui.add_enabled_ui(is_see_through, |ui| {
        controls::row(ui, "Blur", |ui| {
            controls::slider(ui, controls::control_width(ui), "Backdrop blur", &mut style.blur, 40.0);
            controls::amount(ui, &mut style.blur, 100.0, "Blurs what is behind this element");
        });
    });
    if !is_see_through {
        blur.response.on_hover_text("Lower the opacity of the fill to see what is behind it");
    }
    controls::row(ui, "Border", |ui| {
        // Without a width there is nothing to see, whatever the color.
        let mut shown = if style.border_width > 0.0 { style.border } else { [0.0; 4] };
        let was_visible = shown[3] > 0.0;
        color(ui, controls::control_width(ui), "Border", &mut shown, theme::INK);
        if shown[3] > 0.0 {
            style.border = shown;
            style.border_width = if was_visible { style.border_width } else { 1.0 };
            controls::amount(ui, &mut style.border_width, 40.0, "Width. 0 removes the border");
        } else if was_visible {
            style.border = shown;
        }
    });
    controls::row(ui, "Shadow", |ui| {
        controls::slider(ui, controls::control_width(ui), "Shadow", &mut style.shadow, 60.0);
        controls::amount(ui, &mut style.shadow, 100.0, "Softness of the shadow");
    });
}

pub fn color(ui: &mut Ui, width: f32, name: &str, value: &mut [f32; 4], initial: Color32) {
    let [r, g, b, a] = value.map(|channel| (channel * 255.0).round() as u8);
    let shown = (a > 0).then(|| Color32::from_rgba_unmultiplied(r, g, b, a));
    if let Some(picked) = controls::swatch(ui, width, name, shown, &format!("#{r:02X}{g:02X}{b:02X}"), initial) {
        *value = picked.to_srgba_unmultiplied().map(|channel| channel as f32 / 255.0);
    }
}

pub fn semantics(ui: &mut Ui, semantics: &mut Semantics) {
    ui.horizontal(|ui| {
        let options = [
            (Role::Group, "Group"),
            (Role::Heading, "Heading"),
            (Role::Paragraph, "Paragraph"),
            (Role::Button, "Button"),
            (Role::Image, "Image"),
            (Role::List, "List"),
            (Role::ListItem, "List item"),
            (Role::Navigation, "Navigation"),
        ];
        let current = options.iter().find(|(role, _)| *role == semantics.role).expect("listed").1;
        choice(ui, "role", &mut semantics.role, &options, current);
        ui.add(egui::TextEdit::singleline(&mut semantics.label).hint_text("Label"));
    });
    ui.add(egui::TextEdit::singleline(&mut semantics.description).hint_text("Description"));
    ui.horizontal(|ui| {
        ui.checkbox(&mut semantics.focusable, "Focusable");
        ui.checkbox(&mut semantics.visible, "Visible");
        ui.checkbox(&mut semantics.disabled, "Disabled");
    });
}

pub fn connect(ui: &mut Ui, session: &Session, commands: &mut Vec<Command>) {
    heading(ui, &format!("{} elements", session.selection.len()));
    let names: Vec<String> = session.selection.iter().map(|id| session.name(*id)).collect();
    ui.label(RichText::new(names.join(", ")).color(theme::MUTED));
    let groups: [(&str, &[(&str, Connection)]); 3] = [
        ("Align across", &[
            ("Left", Connection::Align(Axis::X, 0.0)),
            ("Centre", Connection::Align(Axis::X, 0.5)),
            ("Right", Connection::Align(Axis::X, 1.0)),
        ]),
        ("Align down", &[
            ("Top", Connection::Align(Axis::Y, 0.0)),
            ("Middle", Connection::Align(Axis::Y, 0.5)),
            ("Bottom", Connection::Align(Axis::Y, 1.0)),
        ]),
        ("Relate", &[
            ("Keep horizontal gap", Connection::KeepDistance(Axis::X)),
            ("Keep vertical gap", Connection::KeepDistance(Axis::Y)),
            ("Same width", Connection::SameSize(Axis::X)),
            ("Same height", Connection::SameSize(Axis::Y)),
            ("Never overlap", Connection::Separate),
            ("Keep inside last selected", Connection::Contain),
        ]),
    ];
    for (title, connections) in groups {
        ui.label(RichText::new(title).color(theme::MUTED));
        ui.horizontal_wrapped(|ui| {
            for (name, connection) in connections {
                if ui.button(*name).clicked() {
                    commands.push(Command::Connect(*connection));
                }
            }
        });
    }
    if let [first, second] = session.selection[..] {
        ui.add_space(4.0);
        if ui.button(format!("Move {} into {}", session.name(first), session.name(second))).clicked() {
            commands.push(Command::MoveTo(first, Slot { parent: Some(second), before: None }));
        }
    }
}

/// Authored constraints, limited to the selection if there is one.
pub fn constraints(ui: &mut Ui, session: &Session, commands: &mut Vec<Command>) {
    let mut is_empty = true;
    for (i, constraint) in session.document.constraints.iter().enumerate() {
        let nodes = constraint.rule.nodes();
        if !session.selection.is_empty() && !nodes.iter().any(|node| session.selection.contains(node)) {
            continue;
        }
        is_empty = false;
        ui.push_id(i, |ui| {
            ui.label(session.describe(&constraint.rule));
            ui.horizontal(|ui| {
                let mut edited = *constraint;
                let options = [
                    (Strength::Required, "Required"),
                    (Strength::Yielding { force: 100.0 }, "Yields at"),
                    (Strength::Elastic { compliance: 1.0 }, "Elastic"),
                ];
                let current = match edited.strength {
                    Strength::Required => "Required",
                    Strength::Yielding { .. } => "Yields at",
                    Strength::Elastic { .. } => "Elastic",
                };
                choice(ui, "strength", &mut edited.strength, &options, current);
                match &mut edited.strength {
                    Strength::Required => {}
                    Strength::Yielding { force } => {
                        ui.add(DragValue::new(force).speed(1.0).range(0.1..=1e5));
                    }
                    Strength::Elastic { compliance } => {
                        ui.add(DragValue::new(compliance).speed(0.02).range(0.001..=1e3));
                    }
                }
                ui.label(RichText::new(format!("force {:.1}", session.authored_force(i))).color(theme::MUTED));
                if ui.button("Remove").clicked() {
                    commands.push(Command::RemoveConstraint(i));
                } else if edited != *constraint {
                    commands.push(Command::SetConstraint(i, edited));
                }
            });
        });
        ui.separator();
    }
    if is_empty {
        ui.label(RichText::new("None added by hand.").color(theme::MUTED));
    }
}

pub fn status(session: &Session) -> (&'static str, Color32) {
    if !session.report.converged {
        ("Not converged", theme::DANGER)
    } else if !session.conflicts.is_empty() {
        ("Conflicting", theme::DANGER)
    } else if session.is_moving {
        ("Moving", theme::SPRING)
    } else {
        ("At rest", theme::SPRING)
    }
}

/// What went wrong, in words.
pub fn problem(session: &Session) -> Option<String> {
    if session.refusal.is_some() {
        return session.refusal.clone();
    }
    let worst = session.conflicts.first()?;
    let more = session.conflicts.len() - 1;
    let more = if more == 0 { String::new() } else { format!(" and {more} more") };
    Some(format!("{} is off by {:.1} px{more}", session.describe(&worst.constraint.rule), worst.error))
}

pub fn solver(ui: &mut Ui, session: &Session) {
    convergence(ui, session);
    let parts = || session.parts.parts.values();
    let constraints: usize = parts().map(|part| part.lowered.problem.constraints.len()).sum();
    let depth = parts().map(|part| part.plan.depth()).max().unwrap_or(0);
    let violation = session.report.steps.last().map_or(0.0, |step| step.violation);
    egui::Grid::new("facts").num_columns(2).show(ui, |ui| {
        for (label, value) in [
            ("Steps", session.report.steps.len().to_string()),
            ("Solve time", format!("{:.1} ms", session.solve_ms)),
            ("Worst violation", format!("{violation:.3} px")),
            ("Constraints", constraints.to_string()),
            ("Parallel levels", depth.to_string()),
        ] {
            ui.label(RichText::new(label).color(theme::MUTED));
            ui.label(value);
            ui.end_row();
        }
    });
}

/// Movement per solver step on a logarithmic scale.
pub fn convergence(ui: &mut Ui, session: &Session) {
    let (response, painter) = ui.allocate_painter(vec2(220.0, 52.0), Sense::hover());
    let rect = response.rect;
    painter.rect_filled(rect, 6.0, theme::FIELD);
    let steps = &session.report.steps;
    let (highest, lowest) = (4.0, -7.0);
    let point = |i: usize, value: f64| {
        let across = i as f32 / (steps.len().max(2) - 1) as f32;
        let up = (value.max(1e-12).log10().clamp(lowest, highest) - lowest) / (highest - lowest);
        let inner = rect.shrink(7.0);
        pos2(inner.left() + across * inner.width(), inner.bottom() - up as f32 * inner.height())
    };
    let line = |values: Vec<f64>| values.into_iter().enumerate().map(|(i, value)| point(i, value)).collect::<Vec<_>>();
    painter.line(line(steps.iter().map(|s| s.violation).collect()), Stroke::new(1.0, theme::DANGER));
    painter.line(line(steps.iter().map(|s| s.movement).collect()), Stroke::new(1.8, theme::ACCENT));
    response.on_hover_text("Per solver step, logarithmic. Blue: movement. Red: worst violation.");
}
