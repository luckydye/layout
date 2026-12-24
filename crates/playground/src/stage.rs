//! The canvas: camera, direct manipulation and overlays. Emits commands, never edits the document.

use crate::session::{Command, Landing, Session, Shown, Sizing, Snap, Spacing};
use crate::theme;
use eframe::egui::{self, Align2, Color32, FontId, Key, Pos2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};
use eframe::egui_wgpu::{self, CallbackResources, CallbackTrait, ScreenDescriptor};
use layout_engine::constraint::{Anchor, Axis, NodeId, Rule, Strength};
use layout_engine::document::{Element, Extent, Hold, Role, tab_sequence};
use layout_engine::problem::NONE;
use layout_gpu::renderer::{Camera, Canvas, RenderPipelines, Scene};
use std::sync::Arc;
use std::time::Duration;

pub const HANDLE: f32 = 9.0;
pub const CORNERS: [[f64; 2]; 4] = [[1.0, 1.0], [1.0, -1.0], [-1.0, 1.0], [-1.0, -1.0]];
/// Distance on screen at which a resize snaps.
pub const SNAP: f32 = 8.0;
/// Seconds without zooming after which texts are drawn sharply again.
pub const ZOOM_REST: f64 = 0.12;

/// By how much this frame zooms. egui spreads every notch of a mouse wheel over several frames, which makes
/// the canvas trail behind.
pub fn zoom_factor(ctx: &egui::Context) -> f32 {
    let options = ctx.options(|options| options.input_options.clone());
    ctx.input(|input| {
        if let Some(touch) = input.multi_touch() {
            return touch.zoom_delta;
        }
        let factor = |event: &egui::Event| match event {
            egui::Event::Zoom(factor) => *factor,
            egui::Event::MouseWheel { unit, delta, modifiers, .. } if modifiers.command => {
                let points = match unit {
                    egui::MouseWheelUnit::Point => 1.0,
                    egui::MouseWheelUnit::Line => options.line_scroll_speed,
                    egui::MouseWheelUnit::Page => input.viewport_rect().height(),
                };
                ((delta.x + delta.y) * points * options.scroll_zoom_speed).exp()
            }
            _ => 1.0,
        };
        input.events.iter().map(factor).product()
    })
}

/// What is being edited. One card is open at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Text,
    Design,
    Extras,
    Solver,
    Menu,
}

impl Mode {
    pub const ALL: [(Mode, Key, &'static str); 5] = [
        (Mode::Text, Key::T, "Text"),
        (Mode::Design, Key::D, "Design"),
        (Mode::Extras, Key::X, "Extras"),
        (Mode::Solver, Key::I, "Solver"),
        (Mode::Menu, Key::Space, "Menu"),
    ];

    /// Whether the mode is about the selection rather than the document.
    pub fn is_contextual(self) -> bool {
        !matches!(self, Mode::Solver | Mode::Menu)
    }

    pub fn is_available(self, session: &Session) -> bool {
        let selected = session.selected().map(|id| session.document.element(id));
        match self {
            Mode::Text => selected.is_some_and(|element| element.text.is_some()),
            Mode::Design => selected.is_some(),
            Mode::Extras | Mode::Solver | Mode::Menu => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Grip {
    Move,
    /// Changes the order within a row, column, wrap or grid.
    Reorder,
    /// The side that follows the pointer on each axis: -1 left or top, 1 right or bottom, 0 none.
    Resize([f64; 2]),
    /// Rounds the corners. Points from the centre to the dragged corner.
    Round([f64; 2]),
    Space { kind: Spacing, axis: usize, sign: f64 },
}

#[derive(Clone, Copy, Debug)]
pub struct Drag {
    pub id: NodeId,
    pub grip: Grip,
    pub pointer: [f64; 2],
    /// Position, size or spacing when the drag began.
    pub start: [f64; 2],
    /// Position when the drag began. On the canvas when moving, inside the parent when resizing.
    pub origin: [f64; 2],
    /// Sizes that a resize snaps to.
    pub snaps: [[Option<Snap>; 2]; 2],
    /// What held the element when the drag began.
    pub hold: [Hold; 2],
    pub padding: [f64; 4],
}

pub struct Stage {
    /// Offset of the world origin from the top left of the stage, in points.
    pub pan: Vec2,
    pub zoom: f32,
    /// When the zoom last changed under the pointer.
    pub last_zoom: f64,
    /// Pixels per world unit that glyphs are rasterised at.
    pub glyph_scale: f32,
    pub drag: Option<Drag>,
    /// Where the dragged element will land, if that differs from where it is.
    pub landing: Option<Landing>,
    pub needs_fit: bool,
    pub mode: Option<Mode>,
    pub shows_constraints: bool,
    pub shows_outliner: bool,
}

pub struct ScenePainter {
    pub scene: Arc<Scene>,
    pub pipelines: Arc<RenderPipelines>,
    /// In physical pixels.
    pub size: [u32; 2],
}

impl CallbackTrait for ScenePainter {
    fn prepare(
        &self,
        device: &wgpu::Device,
        _: &wgpu::Queue,
        _: &ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if resources.get::<Canvas>().is_none_or(|canvas| canvas.size != self.size) {
            resources.insert(Canvas::new(device, &self.pipelines, self.size));
        }
        self.scene.draw(&self.pipelines, encoder, resources.get().expect("just inserted"));
        vec![]
    }

    fn paint(&self, _: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &CallbackResources) {
        self.scene.show(&self.pipelines, pass, resources.get().expect("prepared before painting"));
    }
}

impl Stage {
    pub fn new() -> Stage {
        Stage { pan: Vec2::ZERO, zoom: 1.0, last_zoom: f64::NEG_INFINITY, glyph_scale: 1.0, drag: None, landing: None, needs_fit: true, mode: None, shows_constraints: true, shows_outliner: false }
    }

    /// The element that is being moved or resized.
    pub fn held(&self) -> Option<NodeId> {
        self.drag.filter(|drag| matches!(drag.grip, Grip::Move | Grip::Resize(_))).map(|drag| drag.id)
    }

    /// Fits the glyphs to the zoom once it rests, because rebuilding them can take longer than a frame.
    /// Until then they are scaled. They are rasterised at powers of the square root of two, so small changes
    /// of the zoom keep them.
    pub fn sharpen(&mut self, ctx: &egui::Context) {
        let scale = 2.0_f32.powf((self.zoom.log2() * 2.0).ceil() * 0.5).clamp(0.25, 8.0);
        if scale == self.glyph_scale {
            return;
        }
        let remaining = self.last_zoom + ZOOM_REST - ctx.input(|input| input.time);
        if remaining > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f64(remaining));
        } else {
            self.glyph_scale = scale;
        }
    }

    pub fn to_world(&self, area: Rect, point: Pos2) -> [f64; 2] {
        let local = (point - area.min - self.pan) / self.zoom;
        [local.x as f64, local.y as f64]
    }

    pub fn to_screen(&self, area: Rect, world: [f64; 2]) -> Pos2 {
        area.min + self.pan + vec2(world[0] as f32, world[1] as f32) * self.zoom
    }

    pub fn screen_rect(&self, area: Rect, [left, top, right, bottom]: [f64; 4]) -> Rect {
        Rect::from_min_max(self.to_screen(area, [left, top]), self.to_screen(area, [right, bottom]))
    }

    pub fn fit(&mut self, area: Rect, [left, top, right, bottom]: [f64; 4]) {
        let size = vec2((right - left).max(1.0) as f32, (bottom - top).max(1.0) as f32);
        let available = area.size() - Vec2::splat(120.0);
        self.zoom = (available.x / size.x).min(available.y / size.y).clamp(0.02, 1.0);
        let centre = vec2((left + right) as f32, (top + bottom) as f32) * 0.5;
        self.pan = area.size() * 0.5 - centre * self.zoom;
        self.needs_fit = false;
    }

    pub fn show(&mut self, ui: &mut Ui, session: &Session, commands: &mut Vec<Command>) {
        let area = ui.available_rect_before_wrap();
        // Not focusable: the canvas would take the keys that switch modes.
        let response = ui.allocate_rect(area, Sense::CLICK | Sense::DRAG);
        // A new scene is only a rough estimate until it is solved.
        if self.needs_fit && session.solving.is_none() {
            self.fit(area, session.bounds(&session.document.roots));
        }
        self.navigate(ui, area, &response);
        self.sharpen(ui.ctx());
        self.manipulate(ui, area, &response, session, commands);

        let painter = ui.painter_at(area);
        self.paint_grid(&painter, area);
        let scale = ui.ctx().pixels_per_point();
        session.scene.set_camera(
            &session.gpu.queue,
            Camera {
                pan: (self.pan * scale).into(),
                size: (area.size() * scale).into(),
                zoom: self.zoom * scale,
                shown_at: if session.is_animated { session.solver.shown_at() } else { NONE },
            },
        );
        let size = [area.width(), area.height()].map(|length| (length * scale).round().max(1.0) as u32);
        let scene = ScenePainter { scene: session.scene.clone(), pipelines: session.gpu.render.clone(), size };
        painter.add(egui_wgpu::Callback::new_paint_callback(area, scene));
        self.paint_constraints(&painter, area, session);
        self.paint_holds(&painter, area, session);
        self.paint_spacing(&painter, area, session);
        self.paint_selection(&painter, area, session);
        self.paint_landing(ui, &painter, area, session);
        self.expose_semantics(ui, area, session);
    }

    pub fn navigate(&mut self, ui: &Ui, area: Rect, response: &egui::Response) {
        if response.dragged_by(egui::PointerButton::Middle) || response.dragged_by(egui::PointerButton::Secondary) {
            self.pan += response.drag_delta();
        }
        if !response.contains_pointer() {
            return;
        }
        let zoom = zoom_factor(ui.ctx());
        let (scroll, pointer, time) =
            ui.input(|input| (input.smooth_scroll_delta(), input.pointer.hover_pos(), input.time));
        self.pan += scroll;
        if let Some(pointer) = pointer.filter(|_| zoom != 1.0) {
            let next = (self.zoom * zoom).clamp(0.02, 16.0);
            let local = pointer - area.min;
            self.pan = local - (local - self.pan) * (next / self.zoom);
            self.zoom = next;
            self.last_zoom = time;
        }
    }

    /// Handles on every side and corner of the selected element.
    pub fn grips(&self, area: Rect, session: &Session) -> Vec<(NodeId, Pos2, [f64; 2])> {
        let Some(id) = session.selected().filter(|_| self.mode != Some(Mode::Text)) else { return vec![] };
        let rect = self.screen_rect(area, session.rect(id));
        // Corners come first. Sides too short to tell apart from them have no handle.
        let sides = [[1.0, 0.0], [-1.0, 0.0], [0.0, 1.0], [0.0, -1.0]];
        let is_long = |side: &[f64; 2]| if side[0] == 0.0 { rect.width() > 40.0 } else { rect.height() > 40.0 };
        CORNERS
            .into_iter()
            .chain(sides.into_iter().filter(is_long))
            .map(|side| (id, rect.center() + rect.size() * 0.5 * vec2(side[0] as f32, side[1] as f32), side))
            .collect()
    }

    /// Handles inside the corners of the selected element, at the centre of each rounding.
    pub fn roundings(&self, area: Rect, session: &Session) -> Vec<(NodeId, Pos2, [f64; 2])> {
        let Some(id) = session.selected().filter(|_| self.mode != Some(Mode::Text)) else { return vec![] };
        let style = session.document.element(id).style;
        let rect = self.screen_rect(area, session.rect(id));
        let half = rect.width().min(rect.height()) / 2.0;
        let is_visible = style.fill[3] > 0.0 || style.blur > 0.0 || (style.border_width > 0.0 && style.border[3] > 0.0);
        // Smaller elements have no room between the resize handles.
        if !is_visible || half < 26.0 {
            return vec![];
        }
        // Fully round corners share a centre, but their handles must stay apart.
        let inset = (style.radius as f32 * self.zoom).clamp(16.0, half - HANDLE);
        let reach = rect.size() * 0.5 - Vec2::splat(inset);
        CORNERS.map(|[x, y]| (id, rect.center() + reach * vec2(x as f32, y as f32), [x, y])).to_vec()
    }

    /// Gaps and padding that can be dragged while the design is being edited.
    pub fn spaces(&self, area: Rect, session: &Session) -> Vec<(NodeId, Rect, Grip)> {
        let Some(id) = session.selected().filter(|_| self.mode == Some(Mode::Design)) else { return vec![] };
        let zones = session.spacing_zones(id).into_iter();
        zones
            .map(|zone| {
                let rect = self.screen_rect(area, zone.rect);
                // Thin or empty spaces still need something to grab.
                let missing = |size: f32| ((HANDLE - size) / 2.0).max(0.0);
                let extra = if zone.axis == 0 { vec2(missing(rect.width()), 0.0) } else { vec2(0.0, missing(rect.height())) };
                (id, rect.expand2(extra), Grip::Space { kind: zone.kind, axis: zone.axis, sign: zone.sign })
            })
            .collect()
    }

    pub fn paint_spacing(&self, painter: &egui::Painter, area: Rect, session: &Session) {
        let spaces = self.spaces(area, session);
        let kind_of = |grip: Grip| if let Grip::Space { kind, .. } = grip { Some(kind) } else { None };
        let pointer = painter.ctx().input(|input| input.pointer.latest_pos());
        let pointed = match self.drag {
            Some(drag) => kind_of(drag.grip),
            None => spaces.iter().find(|(_, rect, _)| pointer.is_some_and(|p| rect.contains(p))).and_then(|space| kind_of(space.2)),
        };
        for (_, rect, grip) in spaces {
            let Grip::Space { kind, axis, .. } = grip else { unreachable!("spaces have space grips") };
            let color = if kind == Spacing::Gap { theme::ACCENT } else { theme::SPRING };
            // Tinting everything would cover the colours of the element.
            if pointed == Some(kind) {
                painter.rect_filled(rect, 0.0, color.gamma_multiply(0.25));
            }
            let mark = if axis == 0 { vec2(2.0, 18.0) } else { vec2(18.0, 2.0) };
            painter.rect_filled(Rect::from_center_size(rect.center(), mark), 1.0, color);
        }
    }

    pub fn manipulate(
        &mut self,
        ui: &Ui,
        area: Rect,
        response: &egui::Response,
        session: &Session,
        commands: &mut Vec<Command>,
    ) {
        let grips = self.grips(area, session);
        let grip_at = |point: Pos2| grips.iter().find(|(_, centre, _)| centre.distance(point) < HANDLE);
        let roundings = self.roundings(area, session);
        let rounding_at = |point: Pos2| roundings.iter().find(|(_, centre, _)| centre.distance(point) < HANDLE);
        if response.hover_pos().and_then(rounding_at).is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        let spaces = self.spaces(area, session);
        let space_at = |point: Pos2| spaces.iter().find(|(_, zone, _)| zone.contains(point));
        if let Some((_, _, Grip::Space { axis, .. })) = response.hover_pos().and_then(space_at) {
            ui.ctx().set_cursor_icon([egui::CursorIcon::ResizeHorizontal, egui::CursorIcon::ResizeVertical][*axis]);
        }
        if let Some((_, _, [x, y])) = response.hover_pos().and_then(grip_at) {
            ui.ctx().set_cursor_icon(match x * y {
                1.0 => egui::CursorIcon::ResizeNwSe,
                -1.0 => egui::CursorIcon::ResizeNeSw,
                _ if *y == 0.0 => egui::CursorIcon::ResizeHorizontal,
                _ => egui::CursorIcon::ResizeVertical,
            });
        }
        let extend = ui.input(|input| input.modifiers.shift);
        if response.clicked_by(egui::PointerButton::Primary) {
            let point = response.interact_pointer_pos().expect("a click has a position");
            if grip_at(point).is_none() {
                let world = self.to_world(area, point);
                let text = session
                    .hit_test(world)
                    .filter(|id| response.double_clicked() && session.document.element(*id).text.is_some());
                if text.is_some() {
                    self.mode = Some(Mode::Text);
                }
                commands.push(Command::Select { id: text.or_else(|| session.pick(world)), extend });
            }
        }
        if response.drag_started_by(egui::PointerButton::Primary) {
            let point = ui.input(|input| input.pointer.press_origin()).expect("a drag has an origin");
            let pointer = self.to_world(area, point);
            if let Some((id, _, sides)) = grip_at(point) {
                let [left, top, right, bottom] = session.rect(*id);
                let start = [right - left, bottom - top];
                let Element { position: origin, hold, padding, .. } = *session.document.element(*id);
                let snaps = session.snaps(*id, sides.map(|side| side != 0.0));
                self.drag = Some(Drag { id: *id, grip: Grip::Resize(*sides), pointer, start, origin, snaps, hold, padding });
            } else if let Some((id, _, corner)) = rounding_at(point) {
                let [left, top, right, bottom] = session.rect(*id);
                let element = session.document.element(*id);
                let radius = (element.style.radius as f64).min((right - left).min(bottom - top) / 2.0);
                let (start, origin, hold, padding) = ([radius; 2], element.position, element.hold, element.padding);
                self.drag = Some(Drag { id: *id, grip: Grip::Round(*corner), pointer, start, origin, snaps: [[None; 2]; 2], hold, padding });
            } else if let Some((id, _, grip @ Grip::Space { kind, .. })) = space_at(point) {
                let mut element = session.document.element(*id).clone();
                let value = match kind {
                    Spacing::Padding(side) => element.padding[*side],
                    Spacing::Gap => *element.layout.gap_mut().expect("only containers with a gap have gap zones"),
                };
                let Element { hold, padding, .. } = element;
                self.drag = Some(Drag { id: *id, grip: *grip, pointer, start: [value; 2], origin: element.position, snaps: [[None; 2]; 2], hold, padding });
            } else if let Some(hit) = session.hit_test(pointer) {
                let corner = |id| [session.rect(id)[0], session.rect(id)[1]];
                if let Some(id) = session.reorderable(hit) {
                    let Element { hold, padding, .. } = *session.document.element(id);
                    self.drag = Some(Drag { id, grip: Grip::Reorder, pointer, start: pointer, origin: corner(id), snaps: [[None; 2]; 2], hold, padding });
                    return;
                }
                let id = session.movable(hit);
                commands.push(Command::Select { id: Some(id), extend: false });
                let Element { position: start, hold, padding, .. } = *session.document.element(id);
                self.drag = Some(Drag { id, grip: Grip::Move, pointer, start, origin: corner(id), snaps: [[None; 2]; 2], hold, padding });
            }
        }
        if let (Some(drag), Some(point)) = (self.drag, response.interact_pointer_pos()) {
            let pointer = self.to_world(area, point);
            if matches!(drag.grip, Grip::Reorder | Grip::Move) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                self.landing = session.landing(drag.id, pointer, ui.input(|input| input.modifiers.command));
                if let Some(Landing { slot, .. }) = self.landing.filter(|_| response.drag_stopped()) {
                    let corner = [0, 1].map(|axis| (drag.origin[axis] + pointer[axis] - drag.pointer[axis]).round());
                    commands.push(Command::DropAt(drag.id, slot, corner));
                    self.landing = None;
                    self.drag = None;
                    return;
                }
            }
            let mut element = session.document.element(drag.id).clone();
            if let Grip::Round(corner) = drag.grip {
                let [left, top, right, bottom] = session.rect(drag.id);
                let outward: f64 = (0..2).map(|axis| (pointer[axis] - drag.pointer[axis]) * corner[axis]).sum();
                let largest = (right - left).min(bottom - top) / 2.0;
                element.style.radius = (drag.start[0] - outward / 2.0).round().clamp(0.0, largest) as _;
            }
            let has_position = session.movable(drag.id) == drag.id;
            for axis in 0..2 {
                let delta = pointer[axis] - drag.pointer[axis];
                let value = drag.start[axis] + delta;
                match drag.grip {
                    Grip::Move => {
                        element.position[axis] = value.round();
                        element.hold[axis] = self.settle(drag.hold[axis].moved(delta));
                    }
                    Grip::Resize(sides) if sides[axis] != 0.0 => {
                        let Extent { min, max, .. } = element.size[axis];
                        let dragged = drag.start[axis] + delta * sides[axis];
                        let distance = |snap: &Snap| (snap.size - dragged).abs() * self.zoom as f64;
                        let nearest = drag.snaps[axis].into_iter().flatten().min_by(|a, b| distance(a).total_cmp(&distance(b)));
                        let fixed = dragged.round().clamp(min, max);
                        let resized = |size: f64| self.settle(drag.hold[axis].resized(sides[axis], size - drag.start[axis]));
                        // Its sides decide the size, so they are what moves.
                        if matches!(drag.hold[axis], Hold::Stretch(_)) {
                            element.hold[axis] = resized(fixed);
                            continue;
                        }
                        let Snap { size, sizing } = nearest
                            .filter(|snap| distance(snap) < SNAP as f64)
                            .unwrap_or(Snap { size: fixed, sizing: Sizing::Fixed(fixed) });
                        session.set_sizing(&mut element, Axis::BOTH[axis], sizing);
                        // The opposite side stays in place.
                        element.hold[axis] = resized(size);
                        if sides[axis] < 0.0 && has_position {
                            element.position[axis] = drag.origin[axis] + drag.start[axis] - size;
                        }
                    }
                    Grip::Space { kind, axis: along, sign } if along == axis => {
                        let space = (drag.start[axis] + delta * sign).round().clamp(0.0, 500.0);
                        match kind {
                            Spacing::Padding(dragged) => {
                                let modifiers = ui.input(|input| input.modifiers);
                                let follows = |side: usize| {
                                    side == dragged || modifiers.shift || (modifiers.alt && side % 2 == dragged % 2)
                                };
                                element.padding = [0, 1, 2, 3].map(|side| if follows(side) { space } else { drag.padding[side] });
                            }
                            Spacing::Gap => *element.layout.gap_mut().expect("the container has a gap") = space,
                        }
                    }
                    Grip::Resize(_) | Grip::Round(_) | Grip::Space { .. } | Grip::Reorder => {}
                }
            }
            commands.push(Command::Replace(drag.id, Box::new(element)));
        }
        if response.drag_stopped() {
            self.landing = None;
            self.drag = None;
        }
    }

    /// Rounds the distances, and snaps to the padding of the container.
    pub fn settle(&self, mut hold: Hold) -> Hold {
        for distance in hold.distances_mut() {
            let is_near = distance.abs() * (self.zoom as f64) < SNAP as f64;
            *distance = if is_near { 0.0 } else { distance.round() };
        }
        hold
    }

    /// Shows which edges of its container the selected element keeps its distance to.
    pub fn paint_holds(&self, painter: &egui::Painter, area: Rect, session: &Session) {
        let Some(id) = session.selected() else { return };
        for line in session.hold_lines(id) {
            let [from, to] = line.map(|point| self.to_screen(area, point));
            painter.line_segment([from, to], Stroke::new(1.5, theme::ACCENT));
            painter.circle_filled(to, 3.0, theme::ACCENT);
        }
    }

    /// Marks the sides that have snapped to the natural size.
    pub fn paint_snap(&self, painter: &egui::Painter, area: Rect, session: &Session) {
        let Some(Drag { id, grip: Grip::Resize(sides), .. }) = self.drag else { return };
        let rect = self.screen_rect(area, session.rect(id)).expand(1.0);
        let element = session.document.element(id);
        let is_snapped = |axis: usize| {
            let is_stretched = matches!(element.hold[axis], Hold::Stretch(_));
            sides[axis] != 0.0 && element.size[axis].preferred.is_content() && !is_stretched
        };
        let stroke = Stroke::new(4.0, theme::SPRING);
        if is_snapped(0) {
            painter.vline(if sides[0] > 0.0 { rect.right() } else { rect.left() }, rect.y_range(), stroke);
        }
        if is_snapped(1) {
            painter.hline(rect.x_range(), if sides[1] > 0.0 { rect.bottom() } else { rect.top() }, stroke);
        }
    }

    pub fn paint_landing(&self, ui: &Ui, painter: &egui::Painter, area: Rect, session: &Session) {
        let Some(Landing { slot, line }) = self.landing else { return };
        let drag = self.drag.expect("only dragged elements land");
        if slot.parent != session.document.element(drag.id).parent
            && let Some(parent) = slot.parent
        {
            let rect = self.screen_rect(area, session.rect(parent));
            painter.rect_stroke(rect, 4.0, Stroke::new(2.0, theme::SPRING), egui::StrokeKind::Outside);
        }
        if let Some([x0, y0, x1, y1]) = line {
            let ends = [self.to_screen(area, [x0, y0]), self.to_screen(area, [x1, y1])];
            painter.line_segment(ends, Stroke::new(3.0, theme::ACCENT));
        }
        // The element itself waits until it is let go, held by its container or by constraints.
        if let Some(point) = ui.input(|input| input.pointer.latest_pos()) {
            let corner = self.to_screen(area, drag.origin) + (point - self.to_screen(area, drag.pointer));
            let ghost = Rect::from_min_size(corner, self.screen_rect(area, session.rect(drag.id)).size());
            let stroke = Stroke::new(1.5, theme::ACCENT);
            painter.rect(ghost, 4.0, theme::ACCENT.gamma_multiply(0.12), stroke, egui::StrokeKind::Inside);
        }
    }

    pub fn paint_grid(&self, painter: &egui::Painter, area: Rect) {
        painter.rect_filled(area, 0.0, theme::DESK);
        let mut spacing = 24.0 * self.zoom;
        while spacing < 16.0 {
            spacing *= 4.0;
        }
        let first = vec2(self.pan.x.rem_euclid(spacing), self.pan.y.rem_euclid(spacing));
        let mut y = area.top() + first.y;
        while y < area.bottom() {
            let mut x = area.left() + first.x;
            while x < area.right() {
                painter.circle_filled(pos2(x, y), 1.0, theme::DESK_DOT);
                x += spacing;
            }
            y += spacing;
        }
    }

    /// Whether the label below the selection accepts input, instead of only showing what a drag does.
    pub fn has_editable_label(&self, session: &Session) -> bool {
        session.selected().is_some() && self.drag.is_none() && self.mode != Some(Mode::Text)
    }

    pub fn paint_selection(&self, painter: &egui::Painter, area: Rect, session: &Session) {
        for (i, id) in session.selection.iter().enumerate() {
            let rect = self.screen_rect(area, session.rect(*id));
            let stroke = Stroke::new(if i == 0 { 2.0 } else { 1.5 }, theme::ACCENT);
            painter.rect_stroke(rect, 2.0, stroke, egui::StrokeKind::Outside);
            if self.has_editable_label(session) {
                continue;
            }
            let name = session.name(*id);
            let [width, height] = Axis::BOTH
                .map(|axis| format!("{:.0}{}", session.extent(*id, axis), session.size_kind(*id, axis)));
            let label = match self.drag {
                Some(Drag { grip: Grip::Round(_), .. }) => {
                    format!("{name}   radius {:.0}", session.document.element(*id).style.radius)
                }
                Some(Drag { grip: Grip::Space { kind, .. }, .. }) => {
                    let element = session.document.element(*id);
                    match kind {
                        Spacing::Padding(side) => {
                            let place = ["left", "top", "right", "bottom"][side];
                            format!("{name}   {place} padding {:.0}", element.padding[side])
                        }
                        Spacing::Gap => {
                            let gap = *element.layout.clone().gap_mut().expect("the container has a gap");
                            format!("{name}   gap {gap:.0}")
                        }
                    }
                }
                _ => format!("{name}   {width} × {height}"),
            };
            let font = FontId::proportional(11.0);
            let galley = painter.layout_no_wrap(label, font, Color32::WHITE);
            let badge = Align2::CENTER_TOP
                .anchor_size(rect.center_bottom() + vec2(0.0, 10.0), galley.size() + vec2(12.0, 6.0));
            painter.rect_filled(badge, 4.0, theme::ACCENT);
            painter.galley(badge.min + vec2(6.0, 3.0), galley, Color32::WHITE);
        }
        self.paint_snap(painter, area, session);
        // Only while the pointer is over the element, to keep it unobstructed otherwise.
        let is_rounding = matches!(self.drag, Some(Drag { grip: Grip::Round(_), .. }));
        let pointer = painter.ctx().input(|input| input.pointer.latest_pos());
        for (id, centre, _) in self.roundings(area, session) {
            let rect = self.screen_rect(area, session.rect(id));
            if is_rounding || (self.drag.is_none() && pointer.is_some_and(|pointer| rect.contains(pointer))) {
                painter.circle(centre, HANDLE / 2.0, Color32::WHITE, Stroke::new(1.5, theme::ACCENT));
            }
        }
        for (_, centre, _) in self.grips(area, session) {
            let handle = Rect::from_center_size(centre, Vec2::splat(HANDLE));
            painter.rect(handle, 2.0, Color32::WHITE, Stroke::new(1.5, theme::ACCENT), egui::StrokeKind::Middle);
        }
    }

    /// The constraints of the selection, and those that cannot hold.
    /// Lines get thicker with force and turn red when the constraint is violated.
    pub fn paint_constraints(&self, painter: &egui::Painter, area: Rect, session: &Session) {
        let is_listed = self.mode == Some(Mode::Extras);
        if !self.shows_constraints && !is_listed {
            return;
        }
        for Shown { constraint, force, is_violated } in session.shown_constraints(is_listed) {
            if matches!(constraint.rule, Rule::Separate { .. }) && force == 0.0 {
                continue;
            }
            let Some((from, to)) = self.constraint_line(area, session, &constraint.rule) else { continue };
            let color = if is_violated {
                theme::DANGER
            } else if matches!(constraint.strength, Strength::Elastic { .. }) {
                theme::SPRING
            } else {
                theme::ACCENT
            };
            let width = 1.0 + (1.0 + force).log10().clamp(0.0, 4.0) as f32 * 0.6;
            painter.line_segment([from, to], Stroke::new(width, color.gamma_multiply(0.75)));
            painter.circle_filled(from, width + 1.5, color);
            painter.circle_filled(to, width + 1.5, color);
        }
    }

    pub fn constraint_line(&self, area: Rect, session: &Session, rule: &Rule) -> Option<(Pos2, Pos2)> {
        let point = |a: Anchor| {
            let rect = session.rect(a.node);
            let along = |axis: usize, at: f64| rect[axis] + (rect[axis + 2] - rect[axis]) * at;
            self.to_screen(area, match a.axis {
                Axis::X => [along(0, a.at), along(1, 0.5)],
                Axis::Y => [along(0, 0.5), along(1, a.at)],
            })
        };
        let centre = |id| self.screen_rect(area, session.rect(id)).center();
        match *rule {
            Rule::Place { a, b, .. } => Some((point(a), point(b))),
            Rule::EqualGap { a, c, .. } => Some((centre(a), centre(c))),
            Rule::Separate { a, b, .. } => Some((centre(a), centre(b))),
            Rule::Proportion { a, b, .. } if a.0 != b.0 => Some((centre(a.0), centre(b.0))),
            _ => None,
        }
    }

    /// Registers elements with egui in tab order, which is what a screen reader bridge consumes.
    pub fn expose_semantics(&self, ui: &Ui, area: Rect, session: &Session) {
        for id in tab_sequence(&session.document) {
            let semantics = &session.document.element(id).semantics;
            let rect = self.screen_rect(area, session.rect(id));
            let response = ui.interact(rect, ui.id().with(("element", id)), Sense::focusable_noninteractive());
            let kind = match semantics.role {
                Role::Button => egui::WidgetType::Button,
                Role::Image => egui::WidgetType::Image,
                _ => egui::WidgetType::Label,
            };
            response.widget_info(|| egui::WidgetInfo::labeled(kind, !semantics.disabled, &semantics.label));
            if response.has_focus() {
                let stroke = Stroke::new(2.0, theme::SPRING);
                ui.painter_at(area).rect_stroke(rect.expand(3.0), 6.0, stroke, egui::StrokeKind::Outside);
            }
        }
    }
}
