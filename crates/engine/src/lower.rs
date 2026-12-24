//! Compiles the element tree and its layout modes into constraints.

use crate::constraint::{Anchor, Axis, Constraint, NodeId, Relation::*, Rule, Strength, Strength::*, anchor};
use crate::document::{Align, Cell, Document, Element, Extent, Hold, Justify, Layout, Preferred, Text, Track};
use crate::problem::{Flow, FlowItem, NONE, Problem};
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

/// Forces that rank competing layout intents. A stronger one always wins against a weaker one.
pub mod force {
    /// Content staying inside its container. Beyond this it overflows.
    pub const CONTAIN: f64 = 1e5;
    /// Text keeping its longest word intact.
    pub const WORD: f64 = 5e4;
    /// Text keeping its unwrapped width inside a container that hugs it.
    pub const UNWRAPPED: f64 = 2e4;
    /// Per pixel, a container closing around its content.
    pub const HUG: f64 = 10.0;
    /// Growing into free space. Beyond this the space stays empty.
    pub const FILL: f64 = 300.0;
    /// Per pixel of share and unit of flexibility, keeping a container's share at zero when nothing asks for it.
    /// Tiny, so that flexible content does not pull on the containers around it.
    pub const SHARE: f64 = 1e-4;
}

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub width: f64,
    pub forced_break: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShapedText {
    pub words: Vec<Word>,
    pub space: f64,
    pub line_height: f64,
}

impl ShapedText {
    pub fn unwrapped_width(&self) -> f64 {
        let (mut widest, mut line) = (0.0_f64, 0.0);
        for (i, word) in self.words.iter().enumerate() {
            line = if i == 0 || word.forced_break { word.width } else { line + self.space + word.width };
            widest = widest.max(line);
        }
        widest
    }

    pub fn longest_word(&self) -> f64 {
        self.words.iter().map(|word| word.width).fold(0.0, f64::max)
    }
}

/// Measures words. Implemented by the host, which owns the fonts.
pub trait Shaper {
    fn word_width(&self, word: &str, size: f32) -> f64;
    fn line_height(&self, size: f32) -> f64;

    fn shape(&self, text: &Text) -> ShapedText {
        let mut words = vec![];
        for (l, line) in text.content.lines().enumerate() {
            for (w, word) in line.split_whitespace().enumerate() {
                let width = self.word_width(word, text.size);
                words.push(Word { text: word.into(), width, forced_break: l > 0 && w == 0 });
            }
        }
        ShapedText {
            words,
            space: self.word_width(" ", text.size),
            line_height: self.line_height(text.size),
        }
    }
}

/// Every character is 0.55em wide. For headless use.
pub struct FixedWidthShaper;

impl Shaper for FixedWidthShaper {
    fn word_width(&self, word: &str, size: f32) -> f64 {
        word.chars().count() as f64 * size as f64 * 0.55
    }

    fn line_height(&self, size: f32) -> f64 {
        size as f64 * 1.4
    }
}

/// A word and the flow item that holds its position.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedWord {
    pub node: NodeId,
    pub flow_item: usize,
    pub text: String,
}

/// Everything one element contributed to the problem.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub rows: Range<usize>,
    pub constraints: Range<usize>,
    pub flows: Range<usize>,
    pub flow_items: Range<usize>,
    pub words: Range<usize>,
    pub guides: Range<NodeId>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lowered {
    pub roots: Vec<NodeId>,
    pub problem: Problem,
    /// How many of the constraints are generated. The authored ones follow them.
    pub generated: usize,
    pub words: Vec<PlacedWord>,
    pub blocks: HashMap<NodeId, Block>,
    /// The share guide of every row and column, with the block that defines it.
    pub shares: HashMap<NodeId, (NodeId, Block)>,
}

/// Ids of generated nodes start here, above those of every peer.
pub const FIRST_GUIDE: NodeId = (u32::MAX as NodeId) << 32;

/// Hands out ids for generated nodes.
pub struct Guides {
    pub next: NodeId,
    /// Set while patching: the nodes exist already and only their constraints are generated again.
    pub exist: bool,
}

impl Guides {
    pub fn add(&mut self, element: &Element, problem: &mut Problem) -> NodeId {
        let id = self.next;
        self.next += 1;
        if !self.exist {
            problem.add_node(id, [0.0; 4], element.material.mass, element.material.damping);
        }
        id
    }
}

impl Lowered {
    /// Runs `emit` and returns the block of everything it added.
    pub fn record(&mut self, guides: &mut Guides, emit: impl FnOnce(&mut Lowered, &mut Guides)) -> Block {
        let sizes = |lowered: &Lowered| {
            let problem = &lowered.problem;
            [problem.rows.len(), problem.constraints.len(), problem.flows.len(), problem.flow_items.len(), lowered.words.len()]
        };
        let (start, first_guide) = (sizes(self), guides.next);
        emit(self, guides);
        let end = sizes(self);
        let [rows, constraints, flows, flow_items, words] = std::array::from_fn(|i| start[i]..end[i]);
        Block { rows, constraints, flows, flow_items, words, guides: first_guide..guides.next }
    }
}

pub fn main_axis(layout: &Layout) -> Option<Axis> {
    match layout {
        Layout::Row { .. } => Some(Axis::X),
        Layout::Column { .. } => Some(Axis::Y),
        _ => None,
    }
}

/// Whether the parent decides the size on this axis instead of the content.
pub fn is_filled(document: &Document, element: &Element, axis: Axis) -> bool {
    if element.size[axis as usize].preferred != Preferred::Content {
        return false;
    }
    let Some(parent) = element.parent else { return false };
    match &document.element(parent).layout {
        Layout::Free => matches!(element.hold[axis as usize], Hold::Stretch(_)),
        Layout::Wrap { .. } => false,
        Layout::Grid { .. } => true,
        Layout::Row { align, .. } | Layout::Column { align, .. } => {
            if main_axis(&document.element(parent).layout) == Some(axis) {
                element.material.expansion > 0.0
            } else {
                *align == Align::Stretch
            }
        }
    }
}

pub fn is_hugging(document: &Document, element: &Element, axis: Axis) -> bool {
    element.size[axis as usize].preferred.is_content() && !is_filled(document, element, axis)
}

/// Explains why a document has no layout, if it has none.
pub fn check(document: &Document) -> Result<(), String> {
    document.elements.values().try_for_each(|element| check_element(document, element))
}

pub fn check_element(document: &Document, element: &Element) -> Result<(), String> {
    {
        let name = &element.name;
        let material = element.material;
        if [material.stiffness, material.compliance, material.expansion, material.damping].iter().any(|v| *v < 0.0) {
            return Err(format!("'{name}' has a negative material property"));
        }
        if material.mass <= 0.0 {
            return Err(format!("'{name}' needs a mass above zero"));
        }
        if element.size.iter().any(|extent| extent.min > extent.max) {
            return Err(format!("'{name}' has a minimum size above its maximum"));
        }
        if element.text.is_some() && !element.children.is_empty() {
            return Err(format!("'{name}' cannot have both text and children"));
        }
        match &element.layout {
            Layout::Wrap { .. } if is_hugging(document, element, Axis::X) => {
                return Err(format!("'{name}' wraps its children, so it needs a width of its own"));
            }
            Layout::Grid { columns, .. } => {
                if columns.is_empty() {
                    return Err(format!("'{name}' is a grid without columns"));
                }
                let mut cells = element.children.iter().filter_map(|child| document.element(*child).cell);
                if cells.any(|cell| cell.column + cell.column_span > columns.len()) {
                    return Err(format!("'{name}' has a child outside its columns"));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Where a new element starts before the first solve.
pub fn starting_rect(element: &Element) -> [f64; 4] {
    let [width, height] = element.size.map(|extent| match extent.preferred {
        Preferred::Px(value) => value,
        Preferred::Content | Preferred::Hug | Preferred::Any => extent.min,
    });
    let [x, y] = element.position;
    [x, y, x + width, y + height]
}

/// Panics if `check` rejects the document.
pub fn lower(document: &Document, shaper: &dyn Shaper) -> Lowered {
    lower_part(document, &document.roots, &document.constraints.values().copied().collect::<Vec<_>>(), shaper)
}

/// Compiles the trees below `roots`. `constraints` must not mention any others.
pub fn lower_part(document: &Document, roots: &[NodeId], constraints: &[Constraint], shaper: &dyn Shaper) -> Lowered {
    let mut ids: Vec<NodeId> = roots.iter().flat_map(|root| document.subtree(*root)).collect();
    ids.sort_unstable();
    let elements = || ids.iter().map(|id| (id, document.element(*id)));
    let mut out = Lowered { roots: roots.to_vec(), ..Lowered::default() };
    for (id, element) in elements() {
        check_element(document, element).unwrap_or_else(|reason| panic!("{reason}"));
        out.problem.add_node(*id, starting_rect(element), element.material.mass, element.material.damping);
    }
    let mut guides = Guides { next: FIRST_GUIDE, exist: false };
    for (id, element) in elements() {
        if main_axis(&element.layout).is_some() && !element.children.is_empty() {
            let guide = guides.next;
            let block = out.record(&mut guides, |out, guides| lower_share(document, element, guides, out));
            out.shares.insert(*id, (guide, block));
        }
    }
    for id in &ids {
        let share = document.element(*id).parent.and_then(|parent| out.shares.get(&parent)).map(|(guide, _)| *guide);
        let block = out.record(&mut guides, |out, guides| lower_element(document, *id, share, shaper, guides, out));
        out.blocks.insert(*id, block);
    }
    out.generated = out.problem.constraints.len();
    for constraint in constraints {
        out.problem.add(*constraint);
    }
    out
}

pub fn lower_share(document: &Document, element: &Element, guides: &mut Guides, out: &mut Lowered) {
    let materials = || element.children.iter().map(|child| document.element(*child).material);
    let expansion = materials().map(|material| material.expansion).sum();
    let compliance = materials().map(|material| material.compliance).sum();
    add_share(element, [expansion, compliance], guides, &mut out.problem);
}

pub fn lower_element(
    document: &Document,
    id: NodeId,
    share: Option<NodeId>,
    shaper: &dyn Shaper,
    guides: &mut Guides,
    out: &mut Lowered,
) {
    let element = document.element(id);
    lower_size(document, id, element, share, shaper, out);
    let problem = &mut out.problem;
    match &element.layout {
        Layout::Free => lower_free(document, id, element, problem),
        Layout::Row { gap, justify, align } | Layout::Column { gap, justify, align } => {
            lower_flex(document, id, element, *gap, *justify, *align, problem)
        }
        Layout::Wrap { gap } => lower_wrap(document, id, element, *gap, problem),
        Layout::Grid { columns, rows, gap } => {
            lower_grid(document, id, element, columns, rows, *gap, guides, problem)
        }
    }
    if let (None, Some(strength)) = (element.parent, position_strength(element)) {
        for axis in Axis::BOTH {
            let value = element.position[axis as usize];
            let rule = Rule::Pin { a: anchor(id, axis, 0.0), value, relation: Equal };
            problem.add(Constraint { rule, strength });
        }
    }
}

/// Elements whose constraints can depend on `id`: how it is sized decides whether its children fill
/// or hug, which in turn decides the same for theirs.
pub fn affected_by(document: &Document, id: NodeId) -> Vec<NodeId> {
    let element = document.element(id);
    let grandchildren = element.children.iter().flat_map(|child| &document.element(*child).children);
    let mut affected: Vec<NodeId> = element.parent.into_iter().chain([id]).collect();
    affected.extend(element.children.iter().chain(grandchildren));
    affected
}

/// Updates `lowered` after `id` was edited in place. Returns the rows that may have changed, or
/// `None` if the edit changed the structure and the document has to be lowered again.
pub fn relower(document: &Document, shaper: &dyn Shaper, lowered: &mut Lowered, id: NodeId) -> Option<Vec<Range<usize>>> {
    let node = lowered.problem.index[&id] * 4;
    let material = document.element(id).material;
    if lowered.problem.mass[node] != material.mass || lowered.problem.damping[node] != material.damping {
        return None;
    }
    lowered.problem.initial[node..node + 4].copy_from_slice(&starting_rect(document.element(id)));
    let mut scratch = Lowered::default();
    let mut changed = vec![];
    // The scratch problem resolves nodes with the index of the real one.
    std::mem::swap(&mut scratch.problem.index, &mut lowered.problem.index);
    let is_patched = affected_by(document, id).into_iter().all(|id| {
        let element = document.element(id);
        let has_share = main_axis(&element.layout).is_some() && !element.children.is_empty();
        let old_share = lowered.shares.get(&id).cloned();
        if has_share != old_share.is_some() {
            return false;
        }
        if let Some((_, old)) = old_share {
            let mut guides = Guides { next: old.guides.start, exist: true };
            let new = scratch.record(&mut guides, |out, guides| lower_share(document, element, guides, out));
            if !patch(lowered, &old, &scratch, &new) {
                return false;
            }
            changed.push(old.rows);
        }
        let share = element.parent.and_then(|parent| lowered.shares.get(&parent)).map(|(guide, _)| *guide);
        let old = lowered.blocks[&id].clone();
        if old.guides.end - old.guides.start != guide_count(document, element) as NodeId {
            return false;
        }
        let mut guides = Guides { next: old.guides.start, exist: true };
        let new = scratch.record(&mut guides, |out, guides| lower_element(document, id, share, shaper, guides, out));
        if !patch(lowered, &old, &scratch, &new) {
            return false;
        }
        changed.push(old.rows);
        true
    });
    std::mem::swap(&mut scratch.problem.index, &mut lowered.problem.index);
    is_patched.then_some(changed)
}

/// Overwrites a block with a new version of it. Returns false if their structure differs.
pub fn patch(lowered: &mut Lowered, old: &Block, scratch: &Lowered, new: &Block) -> bool {
    let (from, to) = (&scratch.problem, &mut lowered.problem);
    let rows = to.rows[old.rows.clone()].iter().zip(&from.rows[new.rows.clone()]);
    let is_same = old.rows.len() == new.rows.len()
        && old.constraints.len() == new.constraints.len()
        && old.flows.len() == new.flows.len()
        && old.flow_items.len() == new.flow_items.len()
        && rows.into_iter().all(|(a, b)| a.has_structure_of(b));
    if !is_same {
        return false;
    }
    let move_row = |row: u32| if row == NONE { NONE } else { row - new.rows.start as u32 + old.rows.start as u32 };
    to.rows[old.rows.clone()].copy_from_slice(&from.rows[new.rows.clone()]);
    to.constraints[old.constraints.clone()].copy_from_slice(&from.constraints[new.constraints.clone()]);
    for (to, from) in to.flows[old.flows.clone()].iter_mut().zip(&from.flows[new.flows.clone()]) {
        let start = from.items.start - new.flow_items.start + old.flow_items.start;
        let items = start..start + from.items.len();
        *to = Flow { items, height_row: move_row(from.height_row), ..from.clone() };
    }
    for (to, from) in to.flow_items[old.flow_items.clone()].iter_mut().zip(&from.flow_items[new.flow_items.clone()]) {
        *to = FlowItem { position_rows: move_row(from.position_rows), ..*from };
    }
    for (to, from) in lowered.words[old.words.clone()].iter_mut().zip(&scratch.words[new.words.clone()]) {
        to.text.clone_from(&from.text);
    }
    true
}

/// Adds a guide whose width is the space handed out per unit of expansion, and whose height is the
/// space taken per unit of compliance. All children of a container follow the same share.
/// `totals` are the summed expansion and compliance, so the pull is the same for any child count.
pub fn add_share(element: &Element, totals: [f64; 2], guides: &mut Guides, problem: &mut Problem) -> NodeId {
    let node = guides.add(element, problem);
    for axis in Axis::BOTH {
        let mut size = |relation, strength| {
            problem.add(Constraint { rule: Rule::Extent { node, axis, value: 0.0, relation }, strength });
        };
        size(AtLeast, Required);
        let total = totals[axis as usize];
        size(Equal, Elastic { compliance: 1.0 / (force::SHARE * if total > 0.0 { total } else { 1.0 }) });
    }
    node
}

pub fn position_strength(element: &Element) -> Option<Strength> {
    let stiffness = element.material.stiffness;
    if stiffness == 0.0 {
        None
    } else if stiffness.is_infinite() {
        Some(Required)
    } else {
        Some(Elastic { compliance: 1.0 / stiffness })
    }
}

pub fn place(a: Anchor, b: Anchor, offset: f64, relation: crate::constraint::Relation, strength: Strength) -> Constraint {
    Constraint { rule: Rule::Place { a, b, offset, relation }, strength }
}

pub fn lower_size(
    document: &Document,
    id: NodeId,
    element: &Element,
    share: Option<NodeId>,
    shaper: &dyn Shaper,
    out: &mut Lowered,
) {
    let problem = &mut out.problem;
    let shaped = element.text.as_ref().map(|text| shaper.shape(text));
    let parent_layout = element.parent.map(|parent| &document.element(parent).layout);
    let material = element.material;

    for axis in Axis::BOTH {
        let Extent { preferred, min, max } = element.size[axis as usize];
        let mut limit = |value, relation, strength| {
            problem.add(Constraint { rule: Rule::Extent { node: id, axis, value, relation }, strength });
        };
        limit(min, AtLeast, Required);
        if max.is_finite() {
            limit(max, AtMost, Required);
        }
        let share = share.filter(|_| parent_layout.and_then(main_axis) == Some(axis));
        // `flexibility` is the material's compliance or expansion for the direction of `relation`.
        let mut prefer = |value: f64, relation, flexibility: f64| {
            let strength = Strength::from_compliance(flexibility);
            let rule = match share {
                Some(share) if flexibility > 0.0 => {
                    let (from, ratio) = match relation {
                        AtMost => (Axis::X, flexibility),
                        _ => (Axis::Y, -flexibility),
                    };
                    Rule::Proportion { a: (id, axis), b: (share, from), ratio, offset: value, relation }
                }
                _ => Rule::Extent { node: id, axis, value, relation },
            };
            problem.add(Constraint { rule, strength });
        };
        let filled = is_filled(document, element, axis);

        match (preferred, &shaped) {
            (Preferred::Any, _) => {}
            (Preferred::Px(value), _) => {
                let value = value.clamp(min, max);
                // Like CSS, only the main axis of a row or column squeezes its children.
                let can_shrink = share.is_some() || matches!(parent_layout, None | Some(Layout::Free));
                prefer(value, AtLeast, if can_shrink { material.compliance } else { 0.0 });
                prefer(value, AtMost, material.expansion);
            }
            (Preferred::Content | Preferred::Hug, Some(shaped)) if axis == Axis::X => {
                let natural = shaped.unwrapped_width() + element.padding[0] + element.padding[2];
                if !filled || share.is_some() {
                    prefer(natural, AtLeast, material.compliance);
                    prefer(natural, AtMost, material.expansion);
                } else if material.compliance == 0.0 {
                    prefer(natural, AtLeast, 0.0);
                } else if follows_content(document, element, axis) {
                    let strength = Yielding { force: force::UNWRAPPED };
                    let rule = Rule::Extent { node: id, axis, value: natural, relation: AtLeast };
                    problem.add(Constraint { rule, strength });
                }
                if material.compliance > 0.0 {
                    let value = shaped.longest_word() + element.padding[0] + element.padding[2];
                    let rule = Rule::Extent { node: id, axis, value, relation: AtLeast };
                    problem.add(Constraint { rule, strength: Yielding { force: force::WORD } });
                }
            }
            (Preferred::Content | Preferred::Hug, Some(_)) => {}
            (Preferred::Content | Preferred::Hug, None) if filled => {
                if share.is_some() {
                    prefer(0.0, AtMost, material.expansion);
                }
            }
            (Preferred::Content | Preferred::Hug, None) => {
                let is_tight = !element.children.is_empty()
                    && (main_axis(&element.layout) == Some(axis)
                        || matches!(element.layout, Layout::Grid { .. })
                        || matches!(element.layout, Layout::Wrap { .. }) && axis == Axis::Y);
                if !is_tight {
                    let rule = Rule::Extent { node: id, axis, value: 0.0, relation: Equal };
                    problem.add(Constraint { rule, strength: Elastic { compliance: 1.0 / force::HUG } });
                }
            }
        }
    }

    if let Some(shaped) = shaped {
        let first = out.problem.flow_items.len();
        for word in &shaped.words {
            out.words.push(PlacedWord { node: id, flow_item: out.problem.flow_items.len(), text: word.text.clone() });
            out.problem.flow_items.push(FlowItem {
                node: NONE,
                size: [word.width, shaped.line_height],
                forced_break: word.forced_break,
                position_rows: NONE,
            });
        }
        add_flow(document, id, element, [shaped.space, 0.0], first, &mut out.problem);
    }
}

/// Whether the parent's size on this axis comes from its children.
pub fn follows_content(document: &Document, element: &Element, axis: Axis) -> bool {
    let Some(parent) = element.parent.map(|parent| document.element(parent)) else { return false };
    let has_content_track = match &parent.layout {
        Layout::Grid { columns, rows, .. } => {
            let tracks = if axis == Axis::X { columns } else { rows };
            tracks.contains(&Track::Content)
        }
        _ => false,
    };
    has_content_track
        || is_hugging(document, parent, axis)
        // Stretched to a container that itself follows its content.
        || is_filled(document, parent, axis) && follows_content(document, parent, axis)
}

/// Registers the flow items added since `first` and ties the container height to them.
pub fn add_flow(document: &Document, id: NodeId, element: &Element, gap: [f64; 2], first: usize, problem: &mut Problem) {
    let relation = if is_hugging(document, element, Axis::Y) { Equal } else { AtLeast };
    let strength = if relation == Equal { Required } else { Yielding { force: force::CONTAIN } };
    let rule = Rule::Extent { node: id, axis: Axis::Y, value: 0.0, relation };
    let height_row = problem.add(Constraint { rule, strength });
    problem.flows.push(Flow {
        node: problem.index[&id] as u32,
        padding: element.padding,
        gap,
        items: first..problem.flow_items.len(),
        height_row,
    });
}

pub fn lower_free(document: &Document, id: NodeId, element: &Element, problem: &mut Problem) {
    for child in &element.children {
        let child_element = document.element(*child);
        for axis in Axis::BOTH {
            let mut hold = |at, offset, strength| {
                problem.add(place(anchor(*child, axis, at), anchor(id, axis, at), offset, Equal, strength));
            };
            let [before, after] = element.paddings(axis);
            match child_element.hold[axis as usize] {
                Hold::Position => {
                    if let Some(strength) = position_strength(child_element) {
                        hold(0.0, child_element.position[axis as usize], strength);
                    }
                }
                Hold::Start(distance) => hold(0.0, before + distance, Required),
                Hold::Center(distance) => hold(0.5, (before - after) / 2.0 + distance, Required),
                Hold::End(distance) => hold(1.0, -after - distance, Required),
                Hold::Stretch([start, end]) => {
                    hold(0.0, before + start, Required);
                    // Gives way if the content needs more.
                    hold(1.0, -after - end, Yielding { force: force::FILL });
                }
            }
            if is_hugging(document, element, axis) {
                if matches!(child_element.hold[axis as usize], Hold::Center(_) | Hold::End(_)) {
                    let strength = Yielding { force: force::CONTAIN };
                    problem.add(place(anchor(*child, axis, 0.0), anchor(id, axis, 0.0), before, AtLeast, strength));
                }
                contain_end(id, *child, axis, after, problem);
            }
        }
    }
}

pub fn contain_end(parent: NodeId, child: NodeId, axis: Axis, padding: f64, problem: &mut Problem) {
    let strength = Yielding { force: force::CONTAIN };
    problem.add(place(anchor(child, axis, 1.0), anchor(parent, axis, 1.0), -padding, AtMost, strength));
}

pub fn lower_flex(
    document: &Document,
    id: NodeId,
    element: &Element,
    gap: f64,
    justify: Justify,
    align: Align,
    problem: &mut Problem,
) {
    let (Some(first), Some(last)) = (element.children.first(), element.children.last()) else { return };
    let main = main_axis(&element.layout).expect("a row or column");
    let cross = main.cross();
    let [before, after] = element.paddings(main);
    let start = (anchor(*first, main, 0.0), anchor(id, main, 0.0), before);
    let end = (anchor(*last, main, 1.0), anchor(id, main, 1.0), -after);
    let mut attach = |(a, b, offset), relation, strength| {
        problem.add(place(a, b, offset, relation, strength));
    };

    let contain = Yielding { force: force::CONTAIN };
    let fill = Yielding { force: force::FILL };
    if is_hugging(document, element, main) {
        attach(start, Equal, Required);
        attach(end, Equal, Required);
    } else {
        let grows = element.children.iter().any(|child| document.element(*child).material.expansion > 0.0);
        if grows || justify == Justify::SpaceBetween {
            attach(start, Equal, fill);
            attach(end, Equal, fill);
        }
        match justify {
            Justify::Start | Justify::SpaceBetween => {
                attach(start, Equal, Required);
                attach(end, AtMost, contain);
            }
            Justify::End => {
                attach(end, Equal, Required);
                attach(start, AtLeast, contain);
            }
            Justify::Center => {
                attach(start, AtLeast, contain);
                attach(end, AtMost, contain);
                // Equal space before the first and after the last child.
                let rule = Rule::Center { first: *first, last: *last, container: id, axis: main, offset: (before - after) / 2.0 };
                problem.add(Constraint { rule, strength: Required });
            }
        }
    }

    for pair in element.children.windows(2) {
        let relation = if justify == Justify::SpaceBetween { AtLeast } else { Equal };
        problem.add(place(anchor(pair[1], main, 0.0), anchor(pair[0], main, 1.0), gap, relation, Required));
    }
    if justify == Justify::SpaceBetween {
        for three in element.children.windows(3) {
            let rule = Rule::EqualGap { a: three[0], b: three[1], c: three[2], axis: main };
            problem.add(Constraint { rule, strength: Required });
        }
    }

    let [before, after] = element.paddings(cross);
    for child in &element.children {
        let can_stretch = document.element(*child).size[cross as usize].preferred == Preferred::Content;
        let align = if align == Align::Stretch && !can_stretch { Align::Start } else { align };
        let low = (anchor(*child, cross, 0.0), anchor(id, cross, 0.0), before);
        let high = (anchor(*child, cross, 1.0), anchor(id, cross, 1.0), -after);
        let mut attach = |(a, b, offset), relation, strength| {
            problem.add(place(a, b, offset, relation, strength));
        };
        match align {
            Align::Start => {
                attach(low, Equal, Required);
                attach(high, AtMost, contain);
            }
            Align::End => {
                attach(high, Equal, Required);
                attach(low, AtLeast, contain);
            }
            Align::Center => {
                attach((anchor(*child, cross, 0.5), anchor(id, cross, 0.5), (before - after) / 2.0), Equal, Required);
                attach(high, AtMost, contain);
            }
            Align::Stretch => {
                attach(low, Equal, Required);
                attach(high, Equal, contain);
            }
        }
    }
}

pub fn lower_wrap(document: &Document, id: NodeId, element: &Element, gap: f64, problem: &mut Problem) {
    if element.children.is_empty() {
        return;
    }
    let first = problem.flow_items.len();
    for child in &element.children {
        let position_rows = problem.rows.len() as u32;
        for axis in Axis::BOTH {
            problem.add(place(anchor(*child, axis, 0.0), anchor(id, axis, 0.0), 0.0, Equal, Required));
        }
        problem.flow_items.push(FlowItem {
            node: problem.index[child] as u32,
            size: [0.0; 2],
            forced_break: false,
            position_rows,
        });
    }
    add_flow(document, id, element, [gap; 2], first, problem);
}

/// Fills cells row by row, around children that name their cell.
pub fn assign_cells(document: &Document, element: &Element, columns: usize) -> Vec<Cell> {
    let covered = |cell: Cell| {
        (cell.row..cell.row + cell.row_span)
            .flat_map(move |row| (cell.column..cell.column + cell.column_span).map(move |column| (row, column)))
    };
    let explicit = element.children.iter().filter_map(|child| document.element(*child).cell);
    let mut taken: BTreeSet<(usize, usize)> = explicit.flat_map(covered).collect();
    let mut cursor = 0;
    element
        .children
        .iter()
        .map(|child| {
            document.element(*child).cell.unwrap_or_else(|| {
                while !taken.insert((cursor / columns, cursor % columns)) {
                    cursor += 1;
                }
                Cell { column: cursor % columns, row: cursor / columns, column_span: 1, row_span: 1 }
            })
        })
        .collect()
}

/// How many nodes `lower_element` generates.
pub fn guide_count(document: &Document, element: &Element) -> usize {
    let Layout::Grid { columns, rows, .. } = &element.layout else { return 0 };
    if element.children.is_empty() {
        return 0;
    }
    let row_count = count_rows(&assign_cells(document, element, columns.len()), rows);
    let has_share = |tracks: &[Track]| tracks.iter().any(|track| matches!(track, Track::Fr(share) if *share > 0.0));
    columns.len().max(row_count) + has_share(columns) as usize + has_share(rows) as usize
}

/// Rows of a grid, including those that only exist because a child is placed there.
pub fn count_rows(cells: &[Cell], rows: &[Track]) -> usize {
    cells.iter().map(|cell| cell.row + cell.row_span).max().expect("has children").max(rows.len())
}

pub fn lower_grid(
    document: &Document,
    id: NodeId,
    element: &Element,
    columns: &[Track],
    rows: &[Track],
    gap: f64,
    guides: &mut Guides,
    problem: &mut Problem,
) {
    if element.children.is_empty() {
        return;
    }
    let cells = assign_cells(document, element, columns.len());
    let row_count = count_rows(&cells, rows);
    let mut rows = rows.to_vec();
    rows.resize(row_count, Track::Content);
    let contain = Yielding { force: force::CONTAIN };

    // Guide i spans column i horizontally and row i vertically.
    let guide = guides.next;
    for _ in 0..columns.len().max(row_count) {
        guides.add(element, problem);
    }

    for (axis, tracks) in [(Axis::X, columns), (Axis::Y, &rows)] {
        let fractions: f64 = tracks.iter().map(|track| if let Track::Fr(share) = track { *share } else { 0.0 }).sum();
        let has_fractions = fractions > 0.0;
        let share = has_fractions.then(|| add_share(element, [fractions, 0.0], guides, problem));
        for (i, track) in tracks.iter().enumerate() {
            let node = guide + i as NodeId;
            let mut size = |value, relation, strength| {
                problem.add(Constraint { rule: Rule::Extent { node, axis, value, relation }, strength });
            };
            size(0.0, AtLeast, Required);
            match *track {
                Track::Px(value) => size(value, Equal, Required),
                Track::Content => size(0.0, Equal, Elastic { compliance: 1.0 / force::HUG }),
                Track::Fr(fraction) => {
                    let b = (share.expect("fractions have a share"), Axis::X);
                    let rule = Rule::Proportion { a: (node, axis), b, ratio: fraction, offset: 0.0, relation: Equal };
                    problem.add(Constraint { rule, strength: Elastic { compliance: fraction } });
                }
            }
            let start = anchor(node, axis, 0.0);
            if i == 0 {
                problem.add(place(start, anchor(id, axis, 0.0), element.paddings(axis)[0], Equal, Required));
            } else {
                problem.add(place(start, anchor(node - 1, axis, 1.0), gap, Equal, Required));
            }
        }
        let last = anchor(guide + tracks.len() as NodeId - 1, axis, 1.0);
        let edge = anchor(id, axis, 1.0);
        let after = element.paddings(axis)[1];
        if is_hugging(document, element, axis) {
            problem.add(place(last, edge, -after, Equal, Required));
        } else {
            problem.add(place(last, edge, -after, AtMost, contain));
            if has_fractions {
                problem.add(place(last, edge, -after, Equal, Yielding { force: force::FILL }));
            }
        }
    }

    for (child, cell) in element.children.iter().zip(cells) {
        for (axis, start, span) in
            [(Axis::X, cell.column, cell.column_span), (Axis::Y, cell.row, cell.row_span)]
        {
            let can_stretch = document.element(*child).size[axis as usize].preferred == Preferred::Content;
            let end = anchor(guide + (start + span) as NodeId - 1, axis, 1.0);
            let relation = if can_stretch { Equal } else { AtMost };
            problem.add(place(anchor(*child, axis, 0.0), anchor(guide + start as NodeId, axis, 0.0), 0.0, Equal, Required));
            problem.add(place(anchor(*child, axis, 1.0), end, 0.0, relation, contain));
        }
    }
}
