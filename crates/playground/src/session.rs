//! All state and logic of the playground. The UI reads a `Session` and sends it `Command`s.

use crate::text::{EguiShaper, glyphs};
use eframe::egui::Context;
use layout_engine::constraint::{Anchor, Axis, Constraint, NodeId, Relation, Rule, Strength, anchor};
use layout_engine::cpu::{Settings, State, solve};
use layout_engine::document::{Document, Element, Extent, Layout, Material, Preferred, Style};
use layout_engine::estimate::estimate;
use layout_engine::lower::{Lowered, check, check_element, is_filled, lower, main_axis, relower};
use layout_engine::plan::Plan;
use layout_engine::problem::NONE;
use layout_engine::render_graph::{DrawItem, render_graph};
use layout_engine::scenes::{SAND, scenes};
use layout_gpu::renderer::{Camera, RenderPipelines, Scene, instances};
use layout_gpu::solver::{GpuSolver, Pipelines, Report};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

pub const FRAME_TIME: f64 = 1.0 / 60.0;
/// Violations below this are invisible.
pub const VISIBLE: f64 = 0.25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Cpu,
    Gpu,
}

/// Constraints that can be added from the current selection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Connection {
    Align(Axis, f64),
    KeepDistance(Axis),
    SameSize(Axis),
    Separate,
    LockRatio,
    Contain,
}

/// A place in the element tree: in front of `before`, or at the end of `parent`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub parent: Option<NodeId>,
    pub before: Option<NodeId>,
}

/// How an element gets its size on one axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sizing {
    Fixed(f64),
    /// As large as the content.
    Fit,
    /// As large as the container allows. Neighbours in a row or column share the space by fraction.
    Fill(Option<f64>),
}

/// A size that a resize snaps to, and the rule it then follows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Snap {
    pub size: f64,
    pub sizing: Sizing,
}

/// Where a dragged element will go when it is let go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Landing {
    pub slot: Slot,
    /// Marks the slot between siblings.
    pub line: Option<[f64; 4]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spacing {
    Gap,
    Padding,
}

/// Empty space inside a container that can be dragged to change it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpacingZone {
    pub kind: Spacing,
    pub rect: [f64; 4],
    pub axis: usize,
    /// Which direction along the axis makes it larger.
    pub sign: f64,
}

#[derive(Clone, Debug)]
pub enum Command {
    LoadScene(usize),
    Select { id: Option<NodeId>, extend: bool },
    Replace(NodeId, Box<Element>),
    Add,
    Delete,
    MoveTo(NodeId, Slot),
    /// Like `MoveTo`, with the top left corner at this place on the canvas.
    DropAt(NodeId, Slot, [f64; 2]),
    Connect(Connection),
    SetConstraint(usize, Constraint),
    RemoveConstraint(usize),
    SetBackend(Backend),
    SetAnimated(bool),
    Undo,
    Redo,
}

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub solver: Pipelines,
    pub render: Arc<RenderPipelines>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    pub constraint: Constraint,
    pub error: f64,
}

pub struct Session {
    pub gpu: Gpu,
    pub scene_names: Vec<&'static str>,
    pub scene_index: usize,
    pub document: Document,
    pub undo: Vec<Document>,
    pub redo: Vec<Document>,
    /// Edits made during one pointer press are undone together.
    pub last_press: Option<f64>,
    pub selection: Vec<NodeId>,
    pub backend: Backend,
    pub is_animated: bool,
    pub is_moving: bool,
    /// Why the last command was refused.
    pub refusal: Option<String>,

    pub lowered: Lowered,
    pub plan: Plan,
    pub solver: GpuSolver,
    pub state: State,
    pub forces: Vec<f64>,
    pub report: Report,
    pub solve_ms: f64,
    pub conflicts: Vec<Conflict>,

    pub items: Vec<DrawItem>,
    pub owners: Vec<NodeId>,
    pub scene: Arc<Scene>,
    pub glyph_scale: f32,
}

impl Session {
    pub fn new(ctx: &Context, gpu: Gpu, glyph_scale: f32) -> Session {
        let mut scenes = scenes();
        let scene_names = scenes.iter().map(|(name, _)| *name).collect();
        let document = scenes.swap_remove(0).1;
        let lowered = lower(&document, &EguiShaper(ctx));
        let plan = Plan::new(&lowered.problem);
        let state = State::at(&lowered.problem, estimate(&document, &lowered));
        let solver = GpuSolver::new(&gpu.device, &gpu.solver, &lowered.problem, &plan, Settings::REST, &state.x);
        let items = render_graph(&document, &lowered);
        let (scene, owners) = make_scene(ctx, &gpu, &solver, &items, &lowered, glyph_scale);
        let mut session = Session {
            gpu,
            scene_names,
            scene_index: 0,
            document,
            undo: vec![],
            redo: vec![],
            last_press: None,
            selection: vec![],
            backend: Backend::Gpu,
            is_animated: false,
            is_moving: false,
            refusal: None,
            lowered,
            plan,
            solver,
            state,
            forces: vec![],
            report: Report::default(),
            solve_ms: 0.0,
            conflicts: vec![],
            items,
            owners,
            scene,
            glyph_scale,
        };
        session.solve();
        session
    }

    /// Applies commands and advances the layout. `press` identifies the current pointer press.
    pub fn update(&mut self, ctx: &Context, commands: Vec<Command>, press: Option<f64>, glyph_scale: f32) {
        let mut has_changed = false;
        let mut is_new_scene = false;
        let mut edited = vec![];
        for command in commands {
            // Dragging sends one of these per frame, so it avoids work on the whole document.
            if let Command::Replace(id, element) = command {
                if let Some(is_restyled) = self.replace(id, *element, press) {
                    edited.push((id, is_restyled));
                }
                continue;
            }
            let before = self.document.clone();
            let is_history = matches!(command, Command::Undo | Command::Redo);
            is_new_scene |= matches!(command, Command::LoadScene(_));
            self.apply(command);
            if self.document == before {
                continue;
            }
            if let Err(reason) = check(&self.document) {
                self.refusal = Some(reason);
                self.document = before;
                continue;
            }
            self.refusal = None;
            has_changed = true;
            if !is_history {
                if press.is_none() || press != self.last_press {
                    self.undo.push(before);
                }
                self.last_press = press;
                self.redo.clear();
            }
        }
        if has_changed {
            self.selection.retain(|id| self.document.elements.contains_key(id));
            if is_new_scene {
                // Its elements have nothing to do with the old ones that had the same ids.
                self.lowered = Lowered::default();
            }
            self.rebuild(ctx);
        } else {
            for (id, _) in &edited {
                if !self.patch(ctx, *id) {
                    self.rebuild(ctx);
                    break;
                }
            }
            let is_restyled = edited.iter().any(|(_, is_restyled)| *is_restyled);
            if is_restyled || self.glyph_scale != glyph_scale {
                self.glyph_scale = glyph_scale;
                self.items = render_graph(&self.document, &self.lowered);
                self.rebuild_scene(ctx);
            }
        }
        if has_changed || !edited.is_empty() || self.is_moving {
            self.solve();
        }
    }

    /// Edits one element in place. Returns whether it looks different, or `None` if nothing changed.
    pub fn replace(&mut self, id: NodeId, element: Element, press: Option<f64>) -> Option<bool> {
        if *self.document.element(id) == element {
            return None;
        }
        let is_new_edit = press.is_none() || press != self.last_press;
        let before = is_new_edit.then(|| self.document.clone());
        let old = std::mem::replace(self.document.element_mut(id), element);
        let new = self.document.element(id);
        // Grids check the cells of their children, so the parent can become invalid too.
        let around = new.parent.iter().chain(std::iter::once(&id)).chain(&new.children);
        let mut around = around.map(|id| self.document.element(*id));
        let checked = around.try_for_each(|element| check_element(&self.document, element));
        let is_restyled = old.style != new.style || old.text != new.text;
        if let Err(reason) = checked {
            self.refusal = Some(reason);
            *self.document.element_mut(id) = old;
            return None;
        }
        self.refusal = None;
        self.undo.extend(before);
        self.last_press = press;
        self.redo.clear();
        Some(is_restyled)
    }

    /// Updates the constraints around one edited element. Returns false if the structure changed.
    pub fn patch(&mut self, ctx: &Context, id: NodeId) -> bool {
        match relower(&self.document, &EguiShaper(ctx), &mut self.lowered, id) {
            Some(rows) => {
                self.solver.update(&self.gpu.queue, &self.lowered.problem, &rows);
                true
            }
            None => false,
        }
    }

    pub fn apply(&mut self, command: Command) {
        match command {
            Command::LoadScene(index) => {
                self.scene_index = index;
                self.document = scenes().swap_remove(index).1;
                self.selection.clear();
            }
            Command::Select { id: None, extend } => {
                if !extend {
                    self.selection.clear();
                }
            }
            Command::Select { id: Some(id), extend } => {
                let was_selected = self.selection.contains(&id);
                if extend {
                    self.selection.retain(|selected| *selected != id);
                } else {
                    self.selection.clear();
                }
                if !(extend && was_selected) {
                    self.selection.push(id);
                }
            }
            Command::Replace(..) => unreachable!("replaced without copying the document"),
            Command::Add => self.add_element(),
            Command::Delete => {
                for id in std::mem::take(&mut self.selection) {
                    // Deleting a parent already removed its selected children.
                    if self.document.elements.contains_key(&id) {
                        self.document.remove(id);
                    }
                }
            }
            Command::MoveTo(id, slot) => self.move_to(id, slot, [self.rect(id)[0], self.rect(id)[1]]),
            Command::DropAt(id, slot, corner) => {
                if slot.parent != self.document.element(id).parent {
                    self.release(id);
                }
                self.move_to(id, slot, corner);
            }
            Command::Connect(connection) => {
                let strength = Strength::Required;
                let added = self.connection_rules(connection).into_iter().map(|rule| Constraint { rule, strength });
                self.document.constraints.extend(added);
            }
            Command::SetConstraint(index, constraint) => self.document.constraints[index] = constraint,
            Command::RemoveConstraint(index) => {
                self.document.constraints.remove(index);
            }
            Command::SetBackend(backend) => {
                self.backend = backend;
                self.is_moving = true;
            }
            Command::SetAnimated(is_animated) => self.is_animated = is_animated,
            Command::Undo => {
                if let Some(document) = self.undo.pop() {
                    self.redo.push(std::mem::replace(&mut self.document, document));
                }
            }
            Command::Redo => {
                if let Some(document) = self.redo.pop() {
                    self.undo.push(std::mem::replace(&mut self.document, document));
                }
            }
        }
    }

    pub fn add_element(&mut self) {
        let parent = self.selection.last().map(|id| match self.document.element(*id).text {
            Some(_) => self.document.element(*id).parent,
            None => Some(*id),
        });
        let parent = parent.flatten();
        let mut element = Element::new(&format!("Box {}", self.document.next_id));
        element.size = [Extent::px(120.0), Extent::px(80.0)];
        element.position = [24.0; 2];
        element.style = Style { fill: SAND, radius: 8.0, ..Style::NONE };
        element.material = Material::RIGID;
        self.selection = vec![self.document.add(parent, element)];
    }

    /// Removes the constraints that hold `id` to its parent and to what is inside it, so that it can be
    /// put elsewhere. What they decided so far becomes its own size and position.
    pub fn release(&mut self, id: NodeId) {
        let Some(parent) = self.document.element(id).parent else { return };
        let own = self.document.subtree(id);
        let left_behind: Vec<NodeId> =
            self.document.subtree(parent).into_iter().filter(|node| !own.contains(node)).collect();
        let count = self.document.constraints.len();
        self.document.constraints.retain(|constraint| {
            let nodes = constraint.rule.nodes();
            !nodes.contains(&id) || !nodes.iter().any(|node| left_behind.contains(node))
        });
        if self.document.constraints.len() == count {
            return;
        }
        for axis in Axis::BOTH {
            let follows_ratio = self.document.constraints.iter().any(|constraint| {
                matches!(constraint.rule, Rule::Proportion { a, .. } if a == (id, axis))
            });
            let size = self.extent(id, axis).round();
            let extent = &mut self.document.element_mut(id).size[axis as usize];
            if extent.preferred == Preferred::Any && !follows_ratio {
                extent.preferred = Preferred::Px(size.clamp(extent.min, extent.max));
            }
        }
        let material = &mut self.document.element_mut(id).material;
        if material.stiffness == 0.0 {
            material.stiffness = Material::RIGID.stiffness;
        }
    }

    /// `corner` is the top left corner on the canvas, for places where elements sit freely.
    pub fn move_to(&mut self, id: NodeId, Slot { parent, before }: Slot, corner: [f64; 2]) {
        if before == Some(id) {
            return;
        }
        if parent.is_some_and(|parent| self.document.subtree(id).contains(&parent)) {
            self.refusal = Some("An element cannot move into itself".into());
            return;
        }
        if parent == self.document.element(id).parent {
            self.document.reparent(id, parent, before);
            return;
        }
        let origin = parent.map_or([0.0; 4], |parent| self.rect(parent));
        let rect = self.rect(id);
        let mut element = self.document.element(id).clone();
        element.position = [corner[0] - origin[0], corner[1] - origin[1]];
        element.cell = None;
        if parent.is_none_or(|parent| self.document.element(parent).layout == Layout::Free) {
            for axis in Axis::BOTH {
                // Nothing stretches the element there, so it keeps the size it was stretched to.
                let is_text_height = element.text.is_some() && axis == Axis::Y;
                let extent = &mut element.size[axis as usize];
                let is_stretched = extent.preferred == Preferred::Content
                    && !is_text_height
                    && is_filled(&self.document, self.document.element(id), axis);
                if is_stretched {
                    extent.preferred = Preferred::Px((rect[axis as usize + 2] - rect[axis as usize]).round());
                }
            }
        }
        *self.document.element_mut(id) = element;
        self.document.reparent(id, parent, before);
    }

    pub fn connection_rules(&self, connection: Connection) -> Vec<Rule> {
        let equal = Relation::Equal;
        match (connection, &self.selection[..]) {
            (Connection::LockRatio, [id, ..]) => {
                let [left, top, right, bottom] = self.rect(*id);
                assert!(right > left, "an element without a width has no ratio");
                let ratio = (bottom - top) / (right - left);
                vec![Rule::Proportion { a: (*id, Axis::Y), b: (*id, Axis::X), ratio, offset: 0.0, relation: equal }]
            }
            (_, [_] | []) => vec![],
            (Connection::Align(axis, at), [first, rest @ ..]) => rest
                .iter()
                .map(|id| Rule::Place { a: anchor(*id, axis, at), b: anchor(*first, axis, at), offset: 0.0, relation: equal })
                .collect(),
            (Connection::SameSize(axis), [first, rest @ ..]) => rest
                .iter()
                .map(|id| Rule::Proportion { a: (*id, axis), b: (*first, axis), ratio: 1.0, offset: 0.0, relation: equal })
                .collect(),
            (Connection::KeepDistance(axis), ids) => {
                let mut ids = ids.to_vec();
                ids.sort_by(|a, b| self.rect(*a)[axis as usize].total_cmp(&self.rect(*b)[axis as usize]));
                ids.windows(2)
                    .map(|pair| {
                        let offset = self.rect(pair[1])[axis as usize] - self.rect(pair[0])[axis as usize + 2];
                        Rule::Place { a: anchor(pair[1], axis, 0.0), b: anchor(pair[0], axis, 1.0), offset, relation: equal }
                    })
                    .collect()
            }
            (Connection::Separate, ids) => ids
                .iter()
                .enumerate()
                .flat_map(|(i, a)| ids[i + 1..].iter().map(|b| Rule::Separate { a: *a, b: *b, gap: 8.0 }))
                .collect(),
            (Connection::Contain, [inner @ .., outer]) => inner
                .iter()
                .flat_map(|id| Axis::BOTH.map(|axis| (*id, axis)))
                .flat_map(|(id, axis)| {
                    [(0.0, Relation::AtLeast), (1.0, Relation::AtMost)].map(|(at, relation)| Rule::Place {
                        a: anchor(id, axis, at),
                        b: anchor(*outer, axis, at),
                        offset: 0.0,
                        relation,
                    })
                })
                .collect(),
        }
    }

    pub fn rebuild(&mut self, ctx: &Context) {
        let lowered = lower(&self.document, &EguiShaper(ctx));
        if lowered.problem.has_structure_of(&self.lowered.problem) {
            let rows = 0..lowered.problem.rows.len();
            self.solver.update(&self.gpu.queue, &lowered.problem, &[rows]);
        } else {
            self.plan = Plan::new(&lowered.problem);
            let mut state = State::at(&lowered.problem, estimate(&self.document, &lowered));
            for (id, node) in &lowered.problem.index {
                // Elements stay where they are. Generated guides change meaning with the structure.
                let is_element = self.document.elements.contains_key(id);
                if let Some(old) = self.lowered.problem.index.get(id).filter(|_| is_element) {
                    let old = &self.state.x[old * 4..old * 4 + 4];
                    state.x[node * 4..node * 4 + 4].copy_from_slice(old);
                }
            }
            state.previous = state.x.clone();
            let (device, pipelines) = (&self.gpu.device, &self.gpu.solver);
            self.solver = GpuSolver::new(device, pipelines, &lowered.problem, &self.plan, Settings::REST, &state.x);
            self.state = state;
        }
        self.lowered = lowered;
        self.items = render_graph(&self.document, &self.lowered);
        self.rebuild_scene(ctx);
    }

    pub fn rebuild_scene(&mut self, ctx: &Context) {
        (self.scene, self.owners) =
            make_scene(ctx, &self.gpu, &self.solver, &self.items, &self.lowered, self.glyph_scale);
    }

    pub fn solve(&mut self) {
        let settings = Settings { time_step: self.is_animated.then_some(FRAME_TIME), ..Settings::REST };
        let problem = &self.lowered.problem;
        let (device, queue) = (&self.gpu.device, &self.gpu.queue);
        let before = self.state.x.clone();
        let start = Instant::now();
        match self.backend {
            Backend::Cpu => {
                let solution = solve(problem, &self.plan, &mut self.state, settings);
                self.solve_ms = start.elapsed().as_secs_f64() * 1e3;
                self.solver.write_geometry(queue, problem, &solution.x, &solution.flow_positions);
                self.report = Report { steps: solution.steps, converged: solution.converged };
                self.forces = solution.forces;
            }
            Backend::Gpu => {
                self.solver.set_time_step(queue, settings.time_step);
                self.report = self.solver.solve(device, queue, &self.gpu.solver);
                self.solve_ms = start.elapsed().as_secs_f64() * 1e3;
                // Only the overlays and the inspector need this copy, drawing does not.
                self.state.previous = before.clone();
                self.state.x = self.solver.read_geometry(device, queue);
                self.forces = self.solver.read_forces(device, queue);
            }
        }
        let movement = before.iter().zip(&self.state.x).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
        self.is_moving = self.is_animated && movement > 0.02;
        self.conflicts = self.find_conflicts();
    }

    /// Required constraints that cannot all hold.
    pub fn find_conflicts(&self) -> Vec<Conflict> {
        let problem = &self.lowered.problem;
        // Flow rows get their target while solving, so their error cannot be measured here.
        let heights = problem.flows.iter().map(|flow| flow.height_row);
        let placed = problem.flow_items.iter().map(|item| item.position_rows).filter(|row| *row != NONE);
        let flow_rows: HashSet<u32> = heights.chain(placed.flat_map(|row| [row, row + 1])).collect();
        let mut conflicts: Vec<Conflict> = vec![];
        for (i, row) in problem.rows.iter().enumerate() {
            let constraint = problem.constraints[problem.row_constraint[i]];
            if constraint.strength != Strength::Required || self.forces[i] == 0.0 || flow_rows.contains(&(i as u32)) {
                continue;
            }
            let error = (row.measure(&self.state.x) - row.target).abs();
            if error > VISIBLE {
                conflicts.push(Conflict { constraint, error });
            }
        }
        conflicts.sort_by(|a, b| b.error.total_cmp(&a.error));
        conflicts
    }

    /// Left, top, right, bottom in world units.
    pub fn rect(&self, id: NodeId) -> [f64; 4] {
        let base = self.lowered.problem.index[&id] * 4;
        self.state.x[base..base + 4].try_into().expect("four edges")
    }

    pub fn bounds(&self, ids: &[NodeId]) -> [f64; 4] {
        ids.iter().map(|id| self.rect(*id)).fold(
            [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY],
            |a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])],
        )
    }

    pub fn hit_test(&self, world: [f64; 2]) -> Option<NodeId> {
        let pointer = world.map(|v| v as f32);
        let camera = Camera { pan: [0.0; 2], size: [1.0; 2], pointer, zoom: 1.0, instances: 0 };
        let instance =
            self.scene.hit_test(&self.gpu.device, &self.gpu.queue, &self.gpu.render, camera)?;
        Some(self.owners[instance])
    }

    /// The only selected element.
    pub fn selected(&self) -> Option<NodeId> {
        match self.selection[..] {
            [id] => Some(id),
            _ => None,
        }
    }

    /// What a click selects. The first click on a text selects the element around it.
    pub fn pick(&self, world: [f64; 2]) -> Option<NodeId> {
        let hit = self.hit_test(world)?;
        let element = self.document.element(hit);
        let Some(parent) = element.parent.filter(|_| element.text.is_some()) else { return Some(hit) };
        let is_inside = |id: &NodeId| *id == parent || self.document.element(*id).parent == Some(parent);
        Some(if self.selection.iter().any(is_inside) { hit } else { parent })
    }

    pub fn sibling(&self, id: NodeId, step: isize) -> Option<NodeId> {
        let siblings = self.document.siblings(self.document.element(id).parent);
        let index = siblings.iter().position(|sibling| *sibling == id).expect("listed by its parent");
        siblings.get(index.checked_add_signed(step)?).copied()
    }

    /// The slot one step earlier or later among the siblings.
    pub fn slot_after_step(&self, id: NodeId, step: isize) -> Option<Slot> {
        let neighbour = self.sibling(id, step)?;
        let before = if step < 0 { Some(neighbour) } else { self.sibling(id, step + 1) };
        Some(Slot { parent: self.document.element(id).parent, before })
    }

    /// Gaps first, because they lie on top of the padding.
    pub fn spacing_zones(&self, id: NodeId) -> Vec<SpacingZone> {
        let element = self.document.element(id);
        let mut zones = vec![];
        for pair in element.children.windows(2) {
            let (a, b) = (self.rect(pair[0]), self.rect(pair[1]));
            let axis = match element.layout {
                Layout::Free => break,
                Layout::Column { .. } => 1,
                // The next child starts a new line.
                Layout::Wrap { .. } | Layout::Grid { .. } if b[1] >= a[3] => 1,
                Layout::Wrap { .. } | Layout::Grid { .. } if b[0] < a[2] => continue,
                _ => 0,
            };
            let across = 1 - axis;
            let mut rect = [0.0; 4];
            (rect[axis], rect[axis + 2]) = (a[axis + 2], b[axis]);
            (rect[across], rect[across + 2]) = (a[across].min(b[across]), a[across + 2].max(b[across + 2]));
            zones.push(SpacingZone { kind: Spacing::Gap, rect, axis, sign: 1.0 });
        }
        let ([left, top, right, bottom], padding) = (self.rect(id), element.padding);
        let sides = [
            ([left, top, left + padding, bottom], 0, 1.0),
            ([right - padding, top, right, bottom], 0, -1.0),
            ([left + padding, top, right - padding, top + padding], 1, 1.0),
            ([left + padding, bottom - padding, right - padding, bottom], 1, -1.0),
        ];
        zones.extend(sides.map(|(rect, axis, sign)| SpacingZone { kind: Spacing::Padding, rect, axis, sign }));
        zones
    }

    /// The element itself or its nearest ancestor that sits at an authored position.
    pub fn movable(&self, id: NodeId) -> NodeId {
        let mut id = id;
        while let Some(parent) = self.document.element(id).parent {
            if self.document.element(parent).layout == Layout::Free {
                break;
            }
            id = parent;
        }
        id
    }

    /// The selected element, if `hit` is part of it and its container places it.
    pub fn reorderable(&self, hit: NodeId) -> Option<NodeId> {
        let id = self.selected()?;
        let element = self.document.element(id);
        let is_placed = self.document.element(element.parent?).layout != Layout::Free;
        (is_placed && self.document.subtree(id).contains(&hit)).then_some(id)
    }

    /// Whether the elements around `element` divide the space on this axis by fractions.
    pub fn is_shared(&self, element: &Element, axis: Axis) -> bool {
        element.parent.is_some_and(|parent| main_axis(&self.document.element(parent).layout) == Some(axis))
    }

    /// `None` if the size follows no simple rule, for example because only constraints decide it.
    pub fn sizing(&self, element: &Element, axis: Axis) -> Option<Sizing> {
        let is_shared = self.is_shared(element, axis);
        let fraction = element.material.expansion;
        match element.size[axis as usize].preferred {
            Preferred::Px(_) if is_shared && fraction > 0.0 => None,
            Preferred::Px(size) => Some(Sizing::Fixed(size)),
            Preferred::Content if is_filled(&self.document, element, axis) => {
                Some(Sizing::Fill(is_shared.then_some(fraction)))
            }
            Preferred::Content => Some(Sizing::Fit),
            Preferred::Any => None,
        }
    }

    /// What `id` can choose from on this axis, given its container.
    pub fn sizings(&self, id: NodeId, axis: Axis) -> Vec<Sizing> {
        let element = self.document.element(id);
        let mut options = vec![Sizing::Fixed(self.extent(id, axis).round())];
        let mut free = element.clone();
        free.size[axis as usize].preferred = Preferred::Content;
        let is_shared = self.is_shared(element, axis);
        let is_stretched = !is_shared && is_filled(&self.document, &free, axis);
        // Wrapping containers need a width to wrap at.
        let is_wrapping = axis == Axis::X && matches!(element.layout, Layout::Wrap { .. });
        if !is_stretched && !is_wrapping {
            options.push(Sizing::Fit);
        }
        if is_shared {
            let fraction = element.material.expansion;
            options.push(Sizing::Fill(Some(if fraction > 0.0 { fraction } else { 1.0 })));
        } else if is_stretched {
            options.push(Sizing::Fill(None));
        }
        options
    }

    pub fn set_sizing(&self, element: &mut Element, axis: Axis, sizing: Sizing) {
        if self.is_shared(element, axis) {
            (element.material.compliance, element.material.expansion) = match sizing {
                Sizing::Fixed(_) => (0.0, 0.0),
                Sizing::Fit => (1.0, 0.0),
                Sizing::Fill(fraction) => (1.0, fraction.expect("shared space is divided by fractions")),
            };
        }
        let extent = &mut element.size[axis as usize];
        extent.preferred = match sizing {
            Sizing::Fixed(size) => Preferred::Px(size.clamp(extent.min, extent.max)),
            Sizing::Fit | Sizing::Fill(_) => Preferred::Content,
        };
    }

    /// The sizes `id` would have if it fitted its content or filled its container, for each of the
    /// given axes.
    pub fn snaps(&self, ctx: &Context, id: NodeId, axes: [bool; 2]) -> [[Option<Snap>; 2]; 2] {
        let options = Axis::BOTH.map(|axis| {
            let options = if axes[axis as usize] { self.sizings(id, axis) } else { vec![] };
            options.into_iter().filter(|sizing| !matches!(sizing, Sizing::Fixed(_))).collect::<Vec<_>>()
        });
        let mut snaps = [[None; 2]; 2];
        for i in 0..options[0].len().max(options[1].len()) {
            let mut document = self.document.clone();
            for axis in Axis::BOTH {
                if let Some(sizing) = options[axis as usize].get(i) {
                    self.set_sizing(document.element_mut(id), axis, *sizing);
                }
            }
            let problem = lower(&document, &EguiShaper(ctx)).problem;
            let solution = solve(&problem, &Plan::new(&problem), &mut State::new(&problem), Settings::REST);
            let base = problem.index[&id] * 4;
            for axis in 0..2 {
                let size = solution.x[base + axis + 2] - solution.x[base + axis];
                let is_usable = solution.converged && size >= 1.0;
                snaps[axis][i] = options[axis].get(i).filter(|_| is_usable).map(|sizing| Snap { size, sizing: *sizing });
            }
        }
        snaps
    }

    pub fn extent(&self, id: NodeId, axis: Axis) -> f64 {
        let rect = self.rect(id);
        rect[axis as usize + 2] - rect[axis as usize]
    }

    /// How the size comes about, as shown behind the number. Empty if it is fixed.
    pub fn size_kind(&self, id: NodeId, axis: Axis) -> String {
        match self.sizing(self.document.element(id), axis) {
            Some(Sizing::Fill(Some(fraction))) => format!(" · {}fr", (fraction * 100.0).round() / 100.0),
            Some(Sizing::Fill(None)) => " fill".into(),
            Some(Sizing::Fit) => " fit".into(),
            Some(Sizing::Fixed(_)) | None => String::new(),
        }
    }

    /// Where `id` goes when dropped at `pointer`, or `None` if nothing changes. Within its own row,
    /// column or grid it is only reordered, unless `goes_inside` asks for the innermost element.
    pub fn landing(&self, id: NodeId, pointer: [f64; 2], goes_inside: bool) -> Option<Landing> {
        let element = self.document.element(id);
        let is_placing = |parent: &NodeId| self.document.element(*parent).layout != Layout::Free;
        let home = element.parent.filter(is_placing).filter(|parent| contains(self.rect(*parent), pointer));
        let target = home.filter(|_| !goes_inside).or_else(|| self.container_at(None, id, pointer, goes_inside));
        let is_same = target == element.parent;
        if let Some(parent) = target.filter(is_placing) {
            return (!is_same || element.cell.is_none()).then(|| self.slot_at(id, parent, pointer));
        }
        (!is_same).then_some(Landing { slot: Slot { parent: target, before: None }, line: None })
    }

    /// The container inside `parent` that takes `id` when dropped at `pointer`.
    pub fn container_at(
        &self,
        parent: Option<NodeId>,
        id: NodeId,
        pointer: [f64; 2],
        goes_inside: bool,
    ) -> Option<NodeId> {
        let size = |id: NodeId| {
            let [left, top, right, bottom] = self.rect(id);
            [right - left, bottom - top]
        };
        let is_placed = parent.is_some_and(|parent| self.document.element(parent).layout != Layout::Free);
        let takes = |target: &NodeId| {
            let element = self.document.element(*target);
            if *target == id || element.text.is_some() || !contains(self.rect(*target), pointer) {
                return false;
            }
            // Next to elements of its own size it becomes a sibling, not a child.
            let is_roomy = (0..2).all(|axis| size(*target)[axis] > size(id)[axis] + 1.0);
            let is_container = element.layout != Layout::Free || !element.children.is_empty();
            goes_inside || (is_container && (is_roomy || !is_placed))
        };
        // Later siblings are painted on top of earlier ones on the same layer.
        let siblings = self.document.siblings(parent).iter().copied().filter(takes);
        let top = siblings.max_by_key(|sibling| self.document.element(*sibling).style.z)?;
        self.container_at(Some(top), id, pointer, goes_inside).or(Some(top))
    }

    /// The place among the children of `parent` that is closest to `pointer`.
    pub fn slot_at(&self, id: NodeId, parent: NodeId, [x, y]: [f64; 2]) -> Landing {
        let layout = &self.document.element(parent).layout;
        let is_other = |sibling: &NodeId| *sibling != id && self.document.element(*sibling).cell.is_none();
        let siblings: Vec<NodeId> = self.document.siblings(Some(parent)).iter().copied().filter(is_other).collect();
        let before = siblings.iter().copied().find(|sibling| {
            let [left, top, right, bottom] = self.rect(*sibling);
            let is_left = x < (left + right) / 2.0;
            match layout {
                Layout::Row { .. } => is_left,
                Layout::Column { .. } => y < (top + bottom) / 2.0,
                _ => y < top || (y < bottom && is_left),
            }
        });
        let slot = Slot { parent: Some(parent), before };
        let Some(marked) = before.or(siblings.last().copied()) else { return Landing { slot, line: None } };
        let gap = *layout.clone().gap_mut().expect("only containers that place their children have slots");
        let [left, top, right, bottom] = self.rect(marked);
        let line = match (matches!(layout, Layout::Column { .. }), before) {
            (true, Some(_)) => [left, top - gap / 2.0, right, top - gap / 2.0],
            (true, None) => [left, bottom + gap / 2.0, right, bottom + gap / 2.0],
            (false, Some(_)) => [left - gap / 2.0, top, left - gap / 2.0, bottom],
            (false, None) => [right + gap / 2.0, top, right + gap / 2.0, bottom],
        };
        Landing { slot, line: Some(line) }
    }

    /// The slot directly above or below a line of the element list.
    pub fn slot_beside(&self, id: NodeId, is_above: bool) -> Slot {
        let element = self.document.element(id);
        if is_above {
            return Slot { parent: element.parent, before: Some(id) };
        }
        // The line below a parent is its first child.
        if let Some(first) = element.children.first() {
            return Slot { parent: Some(id), before: Some(*first) };
        }
        let next = self.document.siblings(element.parent).iter().skip_while(|sibling| **sibling != id).nth(1);
        Slot { parent: element.parent, before: next.copied() }
    }

    /// Largest force any row of a constraint applies.
    pub fn force_of(&self, constraint: usize) -> f64 {
        let first = self.lowered.problem.row_constraint.partition_point(|source| *source < constraint);
        self.lowered.problem.row_constraint[first..]
            .iter()
            .take_while(|source| **source == constraint)
            .enumerate()
            .map(|(i, _)| self.forces[first + i].abs())
            .fold(0.0, f64::max)
    }

    pub fn name(&self, id: NodeId) -> String {
        match self.document.elements.get(&id) {
            Some(element) => element.name.clone(),
            None => "guide".into(),
        }
    }

    pub fn describe(&self, rule: &Rule) -> String {
        let axis_name = |axis| if axis == Axis::X { "width" } else { "height" };
        let edge = |a: Anchor| {
            let edge = match (a.axis, a.at) {
                (Axis::X, 0.0) => "left",
                (Axis::X, 1.0) => "right",
                (Axis::Y, 0.0) => "top",
                (Axis::Y, 1.0) => "bottom",
                _ => "centre",
            };
            format!("{} {edge}", self.name(a.node))
        };
        let sign = |relation| match relation {
            Relation::Equal => "=",
            Relation::AtLeast => "≥",
            Relation::AtMost => "≤",
        };
        let offset = |value: f64| if value == 0.0 { String::new() } else { format!(" {value:+.0}") };
        match *rule {
            Rule::Place { a, b, offset: by, relation } => format!("{} {} {}{}", edge(a), sign(relation), edge(b), offset(by)),
            Rule::Pin { a, value, relation } => format!("{} {} {value:.0}", edge(a), sign(relation)),
            Rule::Extent { node, axis, value, relation } => {
                format!("{} {} {} {value:.0}", self.name(node), axis_name(axis), sign(relation))
            }
            Rule::Proportion { a, b, ratio, offset: by, relation } => format!(
                "{} {} {} {ratio:.2} × {} {}{}",
                self.name(a.0), axis_name(a.1), sign(relation), self.name(b.0), axis_name(b.1), offset(by)
            ),
            Rule::EqualGap { a, b, c, .. } => {
                format!("{}, {}, {} evenly spaced", self.name(a), self.name(b), self.name(c))
            }
            Rule::Center { first, container, .. } => {
                format!("{} onwards centred in {}", self.name(first), self.name(container))
            }
            Rule::Separate { a, b, gap } => format!("{} apart from {} by {gap:.0}", self.name(a), self.name(b)),
        }
    }
}

pub fn contains([left, top, right, bottom]: [f64; 4], [x, y]: [f64; 2]) -> bool {
    (left..=right).contains(&x) && (top..=bottom).contains(&y)
}

pub fn make_scene(
    ctx: &Context,
    gpu: &Gpu,
    solver: &GpuSolver,
    items: &[DrawItem],
    lowered: &Lowered,
    glyph_scale: f32,
) -> (Arc<Scene>, Vec<NodeId>) {
    let (words, atlas) = glyphs(ctx, items, lowered, glyph_scale);
    let (instances, owners) = instances(items, lowered, &words);
    let scene = Scene::new(&gpu.device, &gpu.queue, &gpu.render, solver, &instances, &atlas);
    (Arc::new(scene), owners)
}
