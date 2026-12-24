//! All state and logic of the playground. The UI reads a `Session` and sends it `Command`s.

use crate::text::{EguiShaper, Glyphs, app_fonts};
use eframe::egui::Context;
use layout_engine::constraint::{Anchor, Axis, Constraint, ConstraintId, NodeId, Relation, Rule, Strength, anchor};
use layout_engine::cpu::{Settings, State, solve};
use layout_engine::document::{Document, Element, Extent, Hold, Layout, Material, Preferred, Style};
use layout_engine::lower::{check, check_element, is_filled, lower_part, main_axis, relower};
use layout_engine::parts::{Changes, Part, Parts};
use layout_engine::plan::Plan;
use layout_engine::problem::NONE;
use layout_engine::render_graph::{hit_test, paint_order, render_graph};
use layout_engine::scenes::{SAND, scenes};
use layout_engine::variables::{Property, Value, Variable, VariableId};
use layout_gpu::renderer::{Picture, RenderPipelines, Scene};
use layout_gpu::solver::{GpuSolver, Pipelines, Report, Solved};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

pub const FRAME_TIME: f64 = 1.0 / 60.0;
/// Violations below this are invisible.
pub const VISIBLE: f64 = 0.25;
/// Distance of a copy from its original, or from the corner of its new container.
pub const COPY_OFFSET: f64 = 24.0;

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
    /// Of one side: left, top, right or bottom.
    Padding(usize),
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

/// Copied elements, as they were at that moment.
#[derive(Clone, Debug)]
pub struct Clipping {
    /// Nothing in it binds the copied elements to others.
    pub document: Document,
    /// The outermost copied elements in tree order, and where they were on the canvas.
    pub rects: Vec<(NodeId, [f64; 4])>,
    /// Around all of them.
    pub bounds: [f64; 4],
    /// Whether another scene was opened since, where the same ids are other elements.
    pub is_foreign: bool,
}

#[derive(Clone, Debug)]
pub struct Clipboard {
    pub clipping: Clipping,
    pub paste_count: usize,
    /// The originals and what was pasted so far. Pasting goes beside these instead of inside.
    pub instances: Vec<NodeId>,
}

#[derive(Clone, Debug)]
pub enum Command {
    LoadScene(usize),
    Select { id: Option<NodeId>, extend: bool },
    Replace(NodeId, Box<Element>),
    Add,
    Delete,
    Copy,
    /// Into the selected element, or beside it if it is a text or one of the copies.
    Paste,
    Duplicate,
    MoveTo(NodeId, Slot),
    /// Like `MoveTo`, with the top left corner at this place on the canvas.
    DropAt(NodeId, Slot, [f64; 2]),
    Connect(Connection),
    SetConstraint(ConstraintId, Constraint),
    RemoveConstraint(ConstraintId),
    AddVariable(Value),
    /// Makes a variable from the value of a property, and links the property to it.
    ExtractVariable(NodeId, Vec<Property>),
    SetVariable(VariableId, Variable),
    RemoveVariable(VariableId),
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
    /// The part of the document it is in.
    pub part: NodeId,
    pub constraint: Constraint,
    pub error: f64,
}

/// A constraint to draw on the canvas.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub constraint: Constraint,
    pub force: f64,
    pub is_violated: bool,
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
    pub clipboard: Option<Clipboard>,
    pub backend: Backend,
    pub is_animated: bool,
    pub is_moving: bool,
    /// Why the last command was refused.
    pub refusal: Option<String>,

    /// The document as the solver sees it.
    pub parts: Parts,
    pub solver: GpuSolver,
    /// What the solver has not been given yet, because it is working.
    pub waiting: Changes,
    /// Whether the document or its parts are ahead of the solver.
    pub needs_solve: bool,
    /// Whether trees were added, removed or put in another order since the last `redraw`.
    pub needs_redraw: bool,
    /// Start of the solve the GPU is working on.
    pub solving: Option<Instant>,
    pub report: Report,
    /// Until the result was back, which on the GPU takes at least until the next frame.
    pub solve_ms: f64,
    pub conflicts: Vec<Conflict>,

    /// By root. Trees that change lose theirs until the next `redraw`.
    pub pictures: HashMap<NodeId, Picture>,
    pub glyphs: Glyphs,
    pub shaper: EguiShaper,
    pub scene: Arc<Scene>,
}

impl Session {
    pub fn new(ctx: &Context, gpu: Gpu, glyph_scale: f32) -> Session {
        let mut scenes = scenes();
        let scene_names = scenes.iter().map(|(name, _)| *name).collect();
        let document = scenes.swap_remove(0).1;
        let solver = GpuSolver::new(&gpu.device, &gpu.solver, Settings::REST);
        let glyphs = Glyphs::new(ctx, &gpu, glyph_scale);
        let scene = Arc::new(Scene::new(&gpu.device, &gpu.render, &solver, &[], &glyphs.atlas));
        let mut session = Session {
            gpu,
            scene_names,
            scene_index: 0,
            document,
            undo: vec![],
            redo: vec![],
            last_press: None,
            selection: vec![],
            clipboard: None,
            backend: Backend::Gpu,
            is_animated: true,
            is_moving: false,
            refusal: None,
            parts: Parts::default(),
            solver,
            waiting: Changes::default(),
            needs_solve: true,
            needs_redraw: true,
            solving: None,
            report: Report::default(),
            solve_ms: 0.0,
            conflicts: vec![],
            pictures: HashMap::new(),
            glyphs,
            shaper: EguiShaper(RefCell::new(app_fonts(ctx))),
            scene,
        };
        session.compile(&BTreeSet::new());
        session.send(ctx, None, glyph_scale);
        session
    }

    /// Applies commands and advances the layout. `press` identifies the current pointer press.
    pub fn update(&mut self, ctx: &Context, commands: Vec<Command>, press: Option<f64>, glyph_scale: f32) {
        self.shaper.begin_pass();
        // The layout is compiled after every command, because the next one may look at it.
        for command in commands {
            // Dragging sends one of these per frame, so it avoids work on the whole document.
            if let Command::Replace(id, element) = command {
                self.needs_solve |= self.replace(id, *element, press);
                continue;
            }
            let before = self.document.clone();
            let selection = self.selection.clone();
            let is_history = matches!(command, Command::Undo | Command::Redo);
            let is_new_scene = matches!(command, Command::LoadScene(_));
            self.apply(command);
            let edited = self.document.changed_roots(&before);
            let is_same = self.document.roots == before.roots
                && self.document.constraints == before.constraints
                && self.document.variables == before.variables;
            if edited.is_empty() && is_same {
                continue;
            }
            if let Err(reason) = check(&self.document) {
                self.refusal = Some(reason);
                self.document = before;
                self.selection = selection;
                continue;
            }
            self.refusal = None;
            (self.needs_solve, self.needs_redraw) = (true, true);
            if !is_history {
                if press.is_none() || press != self.last_press {
                    self.undo.push(before);
                }
                self.last_press = press;
                self.redo.clear();
            }
            if is_new_scene {
                // Its elements have nothing to do with the old ones that had the same ids.
                self.parts = Parts::default();
                self.solver = GpuSolver::new(&self.gpu.device, &self.gpu.solver, Settings::REST);
                self.solving = None;
                self.waiting = Changes::default();
                self.pictures.clear();
            }
            self.selection.retain(|id| self.document.elements.contains_key(id));
            self.compile(&edited);
        }
        if self.solving.is_none() {
            self.send(ctx, press, glyph_scale);
        }
    }

    /// Gives the solver everything that has changed, and lets it start. It must have finished before.
    pub fn send(&mut self, ctx: &Context, press: Option<f64>, glyph_scale: f32) {
        // Between edits the layout must not depend on how it came about.
        let is_settling = press.is_none() && self.parts.is_warm();
        if is_settling {
            let restarted = self.parts.restart(&self.document);
            self.waiting.extend(restarted);
        }
        let changes = std::mem::take(&mut self.waiting);
        self.solver.apply(&self.gpu.device, &self.gpu.queue, &self.gpu.solver, &self.parts, &changes);
        if self.is_animated {
            self.show(changes.added.iter().copied());
        }
        // They may be somewhere else in the solver, or have other words.
        for key in changes.added.iter().chain(&changes.revalued) {
            for root in &self.parts.parts[key].lowered.roots {
                self.pictures.remove(root);
            }
        }
        self.pictures.retain(|root, _| self.parts.keys.contains_key(root));
        let is_missing = self.pictures.len() != self.document.roots.len();
        if self.needs_redraw || is_missing || !self.glyphs.is_sharp(ctx, glyph_scale) {
            self.redraw(ctx, glyph_scale);
        }
        if self.needs_solve || is_settling {
            self.needs_solve = false;
            self.solve();
        }
    }

    /// Edits one element in place. Returns whether anything changed.
    pub fn replace(&mut self, id: NodeId, mut element: Element, press: Option<f64>) -> bool {
        element.unlink_changed(&self.document.variables);
        if *self.document.element(id) == element {
            return false;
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
            return false;
        }
        self.refusal = None;
        self.undo.extend(before);
        self.last_press = press;
        self.redo.clear();

        let root = self.document.root_of(id);
        let key = self.parts.keys[&root];
        let part = self.parts.parts.get_mut(&key).expect("every key has a part");
        part.is_warm = true;
        match relower(&self.document, &self.shaper, &mut part.lowered, id) {
            Some(rows) if self.solving.is_none() && self.waiting == Changes::default() => {
                self.solver.update(&self.gpu.queue, key, &part.lowered.problem, &rows);
            }
            Some(_) => {
                let revalued = BTreeSet::from([key]);
                self.waiting.extend(Changes { revalued, ..Changes::default() });
            }
            None => self.compile(&BTreeSet::from([root])),
        }
        if is_restyled {
            self.pictures.remove(&root);
        }
        true
    }

    pub fn apply(&mut self, command: Command) {
        match command {
            Command::LoadScene(index) => {
                self.scene_index = index;
                self.document = scenes().swap_remove(index).1;
                self.selection.clear();
                if let Some(clipboard) = &mut self.clipboard {
                    clipboard.clipping.is_foreign = true;
                    clipboard.instances.clear();
                }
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
            Command::Copy => {
                let clipping = self.clip();
                self.clipboard = Some(Clipboard { clipping, paste_count: 0, instances: self.selection.clone() });
            }
            Command::Paste => {
                let Some(mut clipboard) = self.clipboard.take() else { return };
                clipboard.paste_count += 1;
                let slot = self.paste_slot(&clipboard);
                let slots = vec![slot; clipboard.clipping.rects.len()];
                self.insert(&clipboard.clipping, &slots, COPY_OFFSET * clipboard.paste_count as f64);
                clipboard.instances.extend(&self.selection);
                self.clipboard = Some(clipboard);
            }
            Command::Duplicate => {
                let clipping = self.clip();
                let slots: Vec<Slot> = clipping.rects.iter().map(|(id, _)| self.slot_after_selected(*id)).collect();
                self.insert(&clipping, &slots, COPY_OFFSET);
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
                let mut rules = self.connection_rules(connection);
                if let Connection::Align(axis, at) = connection {
                    // Children hold on to their own container, which respects its padding.
                    rules.retain(|rule| {
                        let nodes = rule.nodes();
                        let is_child = |id: &NodeId| {
                            let element = self.document.element(*id);
                            self.is_free(element) && element.parent.is_some_and(|parent| nodes.contains(&parent))
                        };
                        let Some(child) = nodes.iter().copied().find(is_child) else { return true };
                        let hold = [Hold::Start(0.0), Hold::Center(0.0), Hold::End(0.0)][(at * 2.0) as usize];
                        let mut element = self.document.element(child).clone();
                        self.set_hold(&mut element, child, axis, hold);
                        *self.document.element_mut(child) = element;
                        false
                    });
                }
                for rule in rules {
                    self.document.constrain(Constraint { rule, strength });
                }
            }
            Command::SetConstraint(id, constraint) => {
                self.document.constraints.insert(id, constraint);
            }
            Command::RemoveConstraint(id) => {
                self.document.constraints.remove(&id);
            }
            Command::AddVariable(value) => {
                self.add_variable(value);
            }
            Command::ExtractVariable(id, properties) => {
                let value = self.document.element(id).property(properties[0]).expect("the element has this property");
                let variable = self.add_variable(value);
                self.document.element_mut(id).links.extend(properties.into_iter().map(|property| (property, variable)));
            }
            Command::SetVariable(id, variable) => self.document.set_variable(id, variable),
            Command::RemoveVariable(id) => self.document.remove_variable(id),
            Command::SetBackend(backend) => {
                self.backend = backend;
                self.needs_solve = true;
            }
            Command::SetAnimated(is_animated) => {
                self.is_animated = is_animated;
                self.is_moving = false;
                self.parts.parts.values_mut().for_each(Part::arrive);
                self.show(self.parts.parts.keys().copied());
            }
            Command::Undo => {
                if let Some(document) = self.undo.pop() {
                    let undone = self.restore(document);
                    self.redo.push(undone);
                }
            }
            Command::Redo => {
                if let Some(document) = self.redo.pop() {
                    let redone = self.restore(document);
                    self.undo.push(redone);
                }
            }
        }
    }

    /// Goes to another version of the document and returns the current one. Ids that were handed out
    /// since then are not used again.
    pub fn restore(&mut self, document: Document) -> Document {
        let ids = self.document.ids;
        std::mem::replace(&mut self.document, Document { ids, ..document })
    }

    pub fn add_variable(&mut self, value: Value) -> VariableId {
        let kind = if matches!(value, Value::Color(_)) { "Color" } else { "Distance" };
        let is_taken = |name: &String| self.document.variables.values().any(|variable| variable.name == *name);
        let mut names = (1..).map(|number| format!("{kind} {number}"));
        let name = names.find(|name| !is_taken(name)).expect("numbers do not run out");
        self.document.add_variable(Variable { name, value })
    }

    pub fn add_element(&mut self) {
        let parent = self.selection.last().map(|id| match self.document.element(*id).text {
            Some(_) => self.document.element(*id).parent,
            None => Some(*id),
        });
        let parent = parent.flatten();
        let mut element = Element::new(&format!("Box {}", self.document.ids.next));
        element.size = [Extent::px(120.0), Extent::px(80.0)];
        element.position = [24.0; 2];
        element.style = Style { fill: SAND, radius: 8.0, ..Style::NONE };
        element.material = Material::RIGID;
        self.selection = vec![self.document.add(parent, element)];
    }

    /// Copies the selection out of the document.
    pub fn clip(&self) -> Clipping {
        let ids = outermost(&self.document, &self.document.roots, &self.selection);
        let copied: HashSet<NodeId> = ids.iter().flat_map(|id| self.document.subtree(*id)).collect();
        let constrained: BTreeSet<NodeId> =
            self.document.constraints.values().flat_map(|constraint| constraint.rule.nodes()).collect();
        let mut document = self.document.clone();
        for id in constrained.into_iter().filter(|id| copied.contains(id)) {
            self.unbind(&mut document, id, |node| !copied.contains(node));
        }
        let rects = ids.iter().map(|id| (*id, self.rect(*id))).collect();
        Clipping { document, rects, bounds: self.bounds(&ids), is_foreign: false }
    }

    pub fn paste_slot(&self, clipboard: &Clipboard) -> Slot {
        let Some(id) = self.selection.last().copied() else { return Slot { parent: None, before: None } };
        if self.document.element(id).text.is_some() || clipboard.instances.contains(&id) {
            self.slot_after_selected(id)
        } else {
            Slot { parent: Some(id), before: None }
        }
    }

    /// The slot behind the last selected sibling of `id`, which is selected itself.
    pub fn slot_after_selected(&self, id: NodeId) -> Slot {
        let parent = self.document.element(id).parent;
        let siblings = self.document.siblings(parent);
        let last = siblings.iter().rposition(|sibling| self.selection.contains(sibling)).expect("`id` is selected");
        Slot { parent, before: siblings.get(last + 1).copied() }
    }

    /// Adds and selects copies, with a slot for each of the outermost elements.
    pub fn insert(&mut self, clipping: &Clipping, slots: &[Slot], offset: f64) {
        let mut source = clipping.document.clone();
        let mut copies = BTreeMap::new();
        self.selection.clear();
        for ((id, rect), slot) in clipping.rects.iter().zip(slots) {
            let mut element = clipping.document.element(*id).clone();
            if element.parent == slot.parent && !clipping.is_foreign {
                element.position = element.position.map(|position| position + offset);
                element.hold = element.hold.map(|hold| hold.moved(offset));
                element.cell = None;
            } else {
                let origin = slot.parent.map_or(clipping.bounds, |parent| self.rect(parent));
                let corner = [0, 1].map(|axis| origin[axis] + rect[axis] - clipping.bounds[axis] + offset);
                element = self.rehomed(&clipping.document, *id, *rect, slot.parent, corner);
            }
            *source.element_mut(*id) = element;
            let copy = self.document.copy_tree(&source, *id, slot.parent, &mut copies);
            self.document.reparent(copy, slot.parent, slot.before);
            self.selection.push(copy);
        }
        self.document.copy_constraints(&source, &copies);
    }

    /// Removes the constraints that hold `id` to its parent and to what is inside it, so that it can be
    /// put elsewhere. What they decided so far becomes its own size and position.
    pub fn release(&mut self, id: NodeId) {
        let Some(parent) = self.document.element(id).parent else { return };
        let own = self.document.subtree(id);
        let family = self.document.subtree(parent);
        let mut document = self.document.clone();
        self.unbind(&mut document, id, |node| family.contains(node) && !own.contains(node));
        self.document = document;
    }

    /// Removes the constraints between `id` and elements that are left behind from `document`, a copy of
    /// the solved one.
    pub fn unbind(&self, document: &mut Document, id: NodeId, is_left_behind: impl Fn(&NodeId) -> bool) {
        let count = document.constraints.len();
        document.constraints.retain(|_, constraint| {
            let nodes = constraint.rule.nodes();
            !nodes.contains(&id) || !nodes.iter().any(&is_left_behind)
        });
        if document.constraints.len() == count {
            return;
        }
        let rect = self.rect(id);
        let origin = document.element(id).parent.map_or([0.0; 4], |parent| self.rect(parent));
        document.element_mut(id).position = [0, 1].map(|axis| (rect[axis] - origin[axis]).round());
        for axis in Axis::BOTH {
            let follows_ratio = document.constraints.values().any(|constraint| {
                matches!(constraint.rule, Rule::Proportion { a, .. } if a == (id, axis))
            });
            let size = self.extent(id, axis).round();
            let extent = &mut document.element_mut(id).size[axis as usize];
            if extent.preferred == Preferred::Any && !follows_ratio {
                extent.preferred = Preferred::Px(size.clamp(extent.min, extent.max));
            }
        }
        let material = &mut document.element_mut(id).material;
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
        let element = self.rehomed(&self.document, id, self.rect(id), parent, corner);
        *self.document.element_mut(id) = element;
        self.document.reparent(id, parent, before);
    }

    /// The element `id` of `source`, which gave it `rect`, adapted to another `parent` in this document.
    pub fn rehomed(
        &self,
        source: &Document,
        id: NodeId,
        rect: [f64; 4],
        parent: Option<NodeId>,
        corner: [f64; 2],
    ) -> Element {
        let origin = parent.map_or([0.0; 4], |parent| self.rect(parent));
        let mut element = source.element(id).clone();
        element.position = [corner[0] - origin[0], corner[1] - origin[1]];
        element.cell = None;
        element.hold = [Hold::Position; 2];
        if parent.is_none_or(|parent| self.document.element(parent).layout == Layout::Free) {
            for axis in Axis::BOTH {
                // Nothing stretches the element there, so it keeps the size it was stretched to.
                let is_text_height = element.text.is_some() && axis == Axis::Y;
                let extent = &mut element.size[axis as usize];
                let is_stretched = extent.preferred == Preferred::Content
                    && !is_text_height
                    && is_filled(source, source.element(id), axis);
                if is_stretched {
                    extent.preferred = Preferred::Px((rect[axis as usize + 2] - rect[axis as usize]).round());
                }
            }
        }
        element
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

    /// Compiles the parts that an edit changed. `edited` are the roots of the elements that differ.
    pub fn compile(&mut self, edited: &BTreeSet<NodeId>) {
        let changes = self.parts.update(&self.document, edited, &self.shaper);
        self.waiting.extend(changes);
        self.conflicts.retain(|conflict| self.parts.parts.contains_key(&conflict.part));
    }

    /// Draws the trees that have no picture, and puts all of them together.
    pub fn redraw(&mut self, ctx: &Context, glyph_scale: f32) {
        if self.glyphs.prepare(ctx, &self.gpu, glyph_scale) {
            self.pictures.clear();
        }
        let order = paint_order(&self.document, &self.document.roots);
        for root in &order {
            if !self.pictures.contains_key(root) {
                let key = self.parts.keys[root];
                let lowered = &self.parts.parts[&key].lowered;
                let items = render_graph(&self.document, lowered, *root);
                let words = self.glyphs.words(&items, lowered);
                self.pictures.insert(*root, Picture::new(&items, lowered, &self.solver.slots[&key], &words));
            }
        }
        self.glyphs.refresh(&self.gpu);
        let pictures: Vec<&Picture> = order.iter().map(|root| &self.pictures[root]).collect();
        let scene = Scene::new(&self.gpu.device, &self.gpu.render, &self.solver, &pictures, &self.glyphs.atlas);
        self.scene = Arc::new(scene);
        self.needs_redraw = false;
        // The frame that is being made still shows the old scene.
        ctx.request_repaint();
    }

    /// Uploads what is shown of these parts. The solver gets those that are waiting later, see `send`.
    pub fn show(&self, keys: impl Iterator<Item = NodeId>) {
        let uploaded = keys.filter(|key| !self.waiting.added.contains(key));
        self.solver.write_shown(&self.gpu.queue, &self.parts, uploaded);
    }

    /// Solves everything that changed. `receive` gets the result of the GPU.
    pub fn solve(&mut self) {
        let (device, queue) = (&self.gpu.device, &self.gpu.queue);
        let start = Instant::now();
        match self.backend {
            Backend::Cpu => {
                let mut solved = Solved { report: Report { converged: true, ..Report::default() }, geometry: vec![] };
                for (key, part) in &mut self.parts.parts {
                    let mut state = part.state.clone();
                    let solution = solve(&part.lowered.problem, &part.plan, &mut state, Settings::REST);
                    self.solver.write_geometry(queue, *key, &solution.x, &solution.flow_positions);
                    part.state.forces = state.forces;
                    solved.report.include(&solution.steps, solution.converged);
                    solved.report.solved.push(*key);
                    solved.geometry.push((solution.x, solution.forces));
                }
                self.finish(solved, start);
            }
            Backend::Gpu => {
                self.solver.start(device, queue, &self.gpu.solver);
                self.solving = Some(start);
            }
        }
    }

    /// Takes the result of the GPU if it is there, and moves on what is animated. Call once per frame, before
    /// anything looks at the layout. `held` is the element that follows the pointer.
    pub fn receive(&mut self, held: Option<NodeId>) {
        if let Some(start) = self.solving
            && let Some(solved) = self.solver.advance(&self.gpu.device, &self.gpu.queue, &self.gpu.solver)
        {
            self.solving = None;
            self.finish(solved, start);
        }
        if self.is_animated {
            let mut moved = vec![];
            for (key, part) in &mut self.parts.parts {
                if part.advance(&self.document, FRAME_TIME, held) {
                    moved.push(*key);
                }
            }
            self.is_moving = !moved.is_empty();
            self.show(moved.into_iter());
        }
    }

    pub fn finish(&mut self, solved: Solved, start: Instant) {
        self.solve_ms = start.elapsed().as_secs_f64() * 1e3;
        self.report = solved.report;
        let mut placed = vec![];
        for (key, (x, forces)) in self.report.solved.iter().zip(solved.geometry) {
            // Replaced by an edit since the solve started, so this belongs to a part that is gone.
            if self.waiting.removed.contains(key) {
                continue;
            }
            let part = self.parts.parts.get_mut(key).expect("only removed parts are gone");
            (part.state.x, part.geometry, part.forces) = (x.clone(), x, forces);
            if !self.is_animated || !part.is_placed {
                part.arrive();
                placed.push(*key);
            }
            self.conflicts.retain(|conflict| conflict.part != *key);
            // With other values than those that were solved for, nothing can be said about conflicts.
            if !self.waiting.revalued.contains(key) {
                self.conflicts.extend(find_conflicts(*key, part));
            }
        }
        self.conflicts.sort_by(|a, b| b.error.total_cmp(&a.error));
        if self.is_animated {
            self.show(placed.into_iter());
        }
    }

    /// Left, top, right, bottom in world units.
    pub fn rect(&self, id: NodeId) -> [f64; 4] {
        let part = self.parts.part_of(&self.document, id);
        let base = part.lowered.problem.index[&id] * 4;
        part.shown[base..base + 4].try_into().expect("four edges")
    }

    pub fn bounds(&self, ids: &[NodeId]) -> [f64; 4] {
        ids.iter().map(|id| self.rect(*id)).fold(
            [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY],
            |a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])],
        )
    }

    pub fn hit_test(&self, world: [f64; 2]) -> Option<NodeId> {
        paint_order(&self.document, &self.document.roots).iter().rev().find_map(|root| {
            let part = &self.parts.parts[&self.parts.keys[root]];
            hit_test(&render_graph(&self.document, &part.lowered, *root), &part.shown, world)
        })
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
        let [left, top, right, bottom] = self.rect(id);
        let [inner_left, inner_top, inner_right, inner_bottom] =
            [left + element.padding[0], top + element.padding[1], right - element.padding[2], bottom - element.padding[3]];
        let sides = [
            [left, top, inner_left, bottom],
            [inner_left, top, inner_right, inner_top],
            [inner_right, top, right, bottom],
            [inner_left, inner_bottom, inner_right, bottom],
        ];
        zones.extend(sides.into_iter().enumerate().map(|(side, rect)| {
            let sign = if side < 2 { 1.0 } else { -1.0 };
            SpacingZone { kind: Spacing::Padding(side), rect, axis: side % 2, sign }
        }));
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

    /// Whether the element can be anywhere in its container.
    pub fn is_free(&self, element: &Element) -> bool {
        element.parent.is_some_and(|parent| self.document.element(parent).layout == Layout::Free)
    }

    /// Changes what `element`, the new version of `id`, keeps its distance to.
    pub fn set_hold(&self, element: &mut Element, id: NodeId, axis: Axis, hold: Hold) {
        let i = axis as usize;
        let is_stretched = |hold| matches!(hold, Hold::Stretch(_));
        if is_stretched(hold) {
            element.size[i].preferred = Preferred::Content;
        } else if is_stretched(element.hold[i]) && !(element.text.is_some() && axis == Axis::Y) {
            element.size[i].preferred = Preferred::Px(self.extent(id, axis).round());
        }
        if hold == Hold::Position {
            let parent = element.parent.expect("only children hold on to something");
            element.position[i] = (self.rect(id)[i] - self.rect(parent)[i]).round();
            if element.material.stiffness == 0.0 {
                element.material.stiffness = Material::RIGID.stiffness;
            }
        }
        element.hold[i] = hold;
    }

    /// Lines from the sides that hold `id` to the edges of its container.
    pub fn hold_lines(&self, id: NodeId) -> Vec<[[f64; 2]; 2]> {
        let element = self.document.element(id);
        let Some(parent) = element.parent.filter(|_| self.is_free(element)) else { return vec![] };
        let (own, outer) = (self.rect(id), self.rect(parent));
        let middle = |rect: [f64; 4], axis: usize| (rect[axis] + rect[axis + 2]) / 2.0;
        let mut lines = vec![];
        for axis in 0..2 {
            let start = (own[axis], outer[axis]);
            let end = (own[axis + 2], outer[axis + 2]);
            let spans = match element.hold[axis] {
                Hold::Position => vec![],
                Hold::Start(_) => vec![start],
                Hold::Center(_) => vec![(middle(own, axis), middle(outer, axis))],
                Hold::End(_) => vec![end],
                Hold::Stretch(_) => vec![start, end],
            };
            let across = middle(own, 1 - axis);
            lines.extend(spans.into_iter().map(|(from, to)| {
                [from, to].map(|along| if axis == 0 { [along, across] } else { [across, along] })
            }));
        }
        lines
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
            Preferred::Content | Preferred::Hug => Some(Sizing::Fit),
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
        if !is_wrapping {
            options.push(Sizing::Fit);
        }
        if is_shared {
            let fraction = element.material.expansion;
            options.push(Sizing::Fill(Some(if fraction > 0.0 { fraction } else { 1.0 })));
        } else if is_stretched || self.is_free(element) {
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
        if self.is_free(element) {
            let hold = &mut element.hold[axis as usize];
            *hold = match (sizing, *hold) {
                (Sizing::Fill(_), Hold::Stretch(distances)) => Hold::Stretch(distances),
                (Sizing::Fill(_), _) => Hold::Stretch([0.0; 2]),
                (_, Hold::Stretch([start, _])) => Hold::Start(start),
                (_, hold) => hold,
            };
        }
        let extent = &mut element.size[axis as usize];
        extent.preferred = match sizing {
            Sizing::Fixed(size) => Preferred::Px(size.clamp(extent.min, extent.max)),
            Sizing::Fit => Preferred::Hug,
            Sizing::Fill(_) => Preferred::Content,
        };
    }

    /// The sizes `id` would have if it fitted its content or filled its container, for each of the
    /// given axes.
    pub fn snaps(&self, id: NodeId, axes: [bool; 2]) -> [[Option<Snap>; 2]; 2] {
        let options = Axis::BOTH.map(|axis| {
            let options = if axes[axis as usize] { self.sizings(id, axis) } else { vec![] };
            // Filling a free container also moves the element, so a resize cannot end there.
            let is_free = self.is_free(self.document.element(id));
            let is_snap = |sizing: &Sizing| match sizing {
                Sizing::Fixed(_) => false,
                Sizing::Fit => true,
                Sizing::Fill(_) => !is_free,
            };
            options.into_iter().filter(is_snap).collect::<Vec<_>>()
        });
        // Nothing outside this part can have an influence.
        let part = &self.parts.part_of(&self.document, id).lowered;
        let constraints = &part.problem.constraints[part.generated..];
        let mut snaps = [[None; 2]; 2];
        for i in 0..options[0].len().max(options[1].len()) {
            let mut document = self.document.clone();
            for axis in Axis::BOTH {
                if let Some(sizing) = options[axis as usize].get(i) {
                    self.set_sizing(document.element_mut(id), axis, *sizing);
                }
            }
            let problem = lower_part(&document, &part.roots, constraints, &self.shaper).problem;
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
    pub fn force_of(&self, part: &Part, constraint: usize) -> f64 {
        let owners = &part.lowered.problem.row_constraint;
        let first = owners.partition_point(|owner| *owner < constraint);
        let end = owners.partition_point(|owner| *owner <= constraint);
        part.forces[first..end].iter().fold(0.0, |largest, force| force.abs().max(largest))
    }

    /// The same for a constraint of the document.
    pub fn authored_force(&self, id: ConstraintId) -> f64 {
        let constraints = &self.document.constraints;
        let key = |constraint: &Constraint| self.parts.key_of(&self.document, constraint.rule.nodes()[0]);
        let own = key(&constraints[&id]);
        // Parts keep their constraints in the order of the document.
        let rank = constraints.range(..id).filter(|(_, constraint)| key(constraint) == own).count();
        let part = &self.parts.parts[&own];
        self.force_of(part, part.lowered.generated + rank)
    }

    /// Constraints between elements that are part of the selection, and authored ones that cannot hold.
    pub fn shown_constraints(&self, with_generated: bool) -> Vec<Shown> {
        let selected = self.selection.iter().map(|id| self.parts.key_of(&self.document, *id));
        let keys: BTreeSet<NodeId> = selected.chain(self.conflicts.iter().map(|conflict| conflict.part)).collect();
        let mut shown = vec![];
        for part in keys.iter().map(|key| &self.parts.parts[key]) {
            let first_authored = part.lowered.generated;
            let first = if with_generated { 0 } else { first_authored };
            for (i, constraint) in part.lowered.problem.constraints.iter().enumerate().skip(first) {
                let nodes = constraint.rule.nodes();
                let is_selected = nodes.iter().any(|node| self.selection.contains(node));
                let is_violated = self.conflicts.iter().any(|conflict| conflict.constraint == *constraint);
                let is_between_elements = nodes.iter().all(|node| self.document.elements.contains_key(node));
                if is_between_elements && (is_selected || (is_violated && i >= first_authored)) {
                    shown.push(Shown { constraint: *constraint, force: self.force_of(part, i), is_violated });
                }
            }
        }
        shown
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

/// The elements of `picked` that are not inside another one, in tree order. Looks at `ids` and below.
pub fn outermost(document: &Document, ids: &[NodeId], picked: &[NodeId]) -> Vec<NodeId> {
    let find = |id: &NodeId| {
        if picked.contains(id) { vec![*id] } else { outermost(document, &document.element(*id).children, picked) }
    };
    ids.iter().flat_map(find).collect()
}

pub fn contains([left, top, right, bottom]: [f64; 4], [x, y]: [f64; 2]) -> bool {
    (left..=right).contains(&x) && (top..=bottom).contains(&y)
}

/// Required constraints that cannot all hold.
pub fn find_conflicts(key: NodeId, part: &Part) -> Vec<Conflict> {
    let problem = &part.lowered.problem;
    // Flow rows get their target while solving, so their error cannot be measured here.
    let heights = problem.flows.iter().map(|flow| flow.height_row);
    let placed = problem.flow_items.iter().map(|item| item.position_rows).filter(|row| *row != NONE);
    let flow_rows: HashSet<u32> = heights.chain(placed.flat_map(|row| [row, row + 1])).collect();
    let mut conflicts: Vec<Conflict> = vec![];
    for (i, row) in problem.rows.iter().enumerate() {
        let constraint = problem.constraints[problem.row_constraint[i]];
        if constraint.strength != Strength::Required || part.forces[i] == 0.0 || flow_rows.contains(&(i as u32)) {
            continue;
        }
        let error = (row.measure(&part.geometry) - row.target).abs();
        if error > VISIBLE {
            conflicts.push(Conflict { part: key, constraint, error });
        }
    }
    conflicts
}
