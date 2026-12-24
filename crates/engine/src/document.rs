//! The element tree: ownership, semantics and authored intent. It never contains resolved geometry.

use crate::constraint::{Axis, Constraint, ConstraintId, NodeId};
use crate::order::{Order, order_between};
use crate::variables::{Property, Variable, VariableId};
use std::collections::{BTreeMap, BTreeSet};
use std::mem::discriminant;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    /// Resistance to leaving the authored position. Infinite means pinned.
    pub stiffness: f64,
    /// How readily the element shrinks below its preferred size. 0 is rigid.
    pub compliance: f64,
    /// How readily the element grows beyond its preferred size. 0 is rigid.
    pub expansion: f64,
    /// Velocity lost per second while animating.
    pub damping: f64,
    /// Inertia while animating.
    pub mass: f64,
}

impl Material {
    pub const RIGID: Material =
        Material { stiffness: 1.0, compliance: 0.0, expansion: 0.0, damping: 18.0, mass: 0.002 };
    pub const ELASTIC: Material = Material { compliance: 1.0, expansion: 0.5, ..Material::RIGID };
    pub const FLUID: Material = Material { compliance: 2.0, expansion: 1.0, ..Material::RIGID };
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Preferred {
    Px(f64),
    /// As small as the content allows. For text this is the unwrapped width and the wrapped height.
    /// Containers may stretch it.
    Content,
    /// Like `Content`, but never stretched.
    Hug,
    /// No preference: constraints alone decide, for example an aspect ratio.
    Any,
}

impl Preferred {
    /// Whether the content decides the size, unless the container stretches it.
    pub fn is_content(self) -> bool {
        matches!(self, Preferred::Content | Preferred::Hug)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Extent {
    pub preferred: Preferred,
    pub min: f64,
    pub max: f64,
}

impl Extent {
    pub const CONTENT: Extent = Extent { preferred: Preferred::Content, min: 0.0, max: f64::INFINITY };

    pub const HUG: Extent = Extent { preferred: Preferred::Hug, ..Extent::CONTENT };

    pub const ANY: Extent = Extent { preferred: Preferred::Any, ..Extent::CONTENT };

    pub fn px(value: f64) -> Extent {
        Extent { preferred: Preferred::Px(value), ..Extent::CONTENT }
    }

    pub fn bounded(self, min: f64, max: f64) -> Extent {
        assert!(min <= max, "min {min} exceeds max {max}");
        Extent { min, max, ..self }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    Start,
    Center,
    End,
    SpaceBetween,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
    /// Fills the cross axis. Children with a size of their own stay at the start, as in CSS.
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Track {
    Px(f64),
    Fr(f64),
    Content,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub column: usize,
    pub row: usize,
    pub column_span: usize,
    pub row_span: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Layout {
    /// Children sit at their authored position relative to this element, or where they `hold` on to it.
    Free,
    Row { gap: f64, justify: Justify, align: Align },
    Column { gap: f64, justify: Justify, align: Align },
    /// Left to right, breaking into lines.
    Wrap { gap: f64 },
    /// Children without a `cell` are placed in source order.
    Grid { columns: Vec<Track>, rows: Vec<Track>, gap: f64 },
}

impl Layout {
    pub fn gap(&self) -> Option<f64> {
        self.clone().gap_mut().map(|gap| *gap)
    }

    pub fn gap_mut(&mut self) -> Option<&mut f64> {
        match self {
            Layout::Free => None,
            Layout::Row { gap, .. } | Layout::Column { gap, .. } | Layout::Wrap { gap } | Layout::Grid { gap, .. } => {
                Some(gap)
            }
        }
    }
}

/// What an element inside `Layout::Free` keeps its distance to on one axis. Distances start at the
/// padding of the parent and count inwards.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hold {
    /// Rests at its `position`, as firmly as its material says.
    Position,
    Start(f64),
    /// Distance between the centres.
    Center(f64),
    End(f64),
    /// Between both sides, which decide its size.
    Stretch([f64; 2]),
}

impl Hold {
    pub fn moved(self, by: f64) -> Hold {
        match self {
            Hold::Position => Hold::Position,
            Hold::Start(distance) => Hold::Start(distance + by),
            Hold::Center(distance) => Hold::Center(distance + by),
            Hold::End(distance) => Hold::End(distance - by),
            Hold::Stretch([start, end]) => Hold::Stretch([start + by, end - by]),
        }
    }

    /// After the element grew by `growth` at its start (`side` -1) or end (1), and stayed in place at
    /// the other.
    pub fn resized(self, side: f64, growth: f64) -> Hold {
        match self {
            Hold::Start(distance) if side < 0.0 => Hold::Start(distance - growth),
            Hold::End(distance) if side > 0.0 => Hold::End(distance - growth),
            Hold::Center(distance) => Hold::Center(distance + side * growth / 2.0),
            Hold::Stretch([start, end]) if side < 0.0 => Hold::Stretch([start - growth, end]),
            Hold::Stretch([start, end]) => Hold::Stretch([start, end - growth]),
            _ => self,
        }
    }

    pub fn distances_mut(&mut self) -> &mut [f64] {
        match self {
            Hold::Position => &mut [],
            Hold::Start(distance) | Hold::Center(distance) | Hold::End(distance) => std::slice::from_mut(distance),
            Hold::Stretch(distances) => distances,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Group,
    Heading,
    Paragraph,
    Button,
    Image,
    List,
    ListItem,
    Navigation,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Semantics {
    pub role: Role,
    pub label: String,
    pub description: String,
    pub focusable: bool,
    /// Lower comes first. Equal values keep tree order.
    pub tab_order: i32,
    pub visible: bool,
    pub disabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub fill: [f32; 4],
    pub border: [f32; 4],
    pub border_width: f32,
    pub radius: f32,
    pub shadow: f32,
    /// Blurs what is behind the box. Shows where the fill is not opaque.
    pub blur: f32,
    pub clip: bool,
    pub z: i32,
}

impl Style {
    pub const NONE: Style = Style {
        fill: [1.0, 1.0, 1.0, 0.0],
        border: [0.0; 4],
        border_width: 0.0,
        radius: 0.0,
        shadow: 0.0,
        blur: 0.0,
        clip: false,
        z: 0,
    };
}

#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub content: String,
    pub size: f32,
    pub color: [f32; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    pub name: String,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    /// Sorts the element among its siblings.
    pub order: Order,
    /// Relative to the parent. Only used by roots and children of `Layout::Free`.
    pub position: [f64; 2],
    /// Only used by children of `Layout::Free`.
    pub hold: [Hold; 2],
    pub size: [Extent; 2],
    /// Left, top, right and bottom, like rectangles.
    pub padding: [f64; 4],
    pub material: Material,
    pub layout: Layout,
    pub cell: Option<Cell>,
    pub text: Option<Text>,
    pub style: Style,
    pub semantics: Semantics,
    /// Properties that follow a variable. They always have its value.
    pub links: BTreeMap<Property, VariableId>,
}

impl Element {
    /// The padding before and after the children.
    pub fn paddings(&self, axis: Axis) -> [f64; 2] {
        [self.padding[axis as usize], self.padding[axis as usize + 2]]
    }

    pub fn new(name: &str) -> Element {
        Element {
            name: name.into(),
            parent: None,
            children: vec![],
            order: vec![],
            position: [0.0; 2],
            hold: [Hold::Position; 2],
            size: [Extent::CONTENT; 2],
            padding: [0.0; 4],
            material: Material::RIGID,
            layout: Layout::Free,
            cell: None,
            text: None,
            style: Style::NONE,
            semantics: Semantics {
                role: Role::Group,
                label: name.into(),
                description: String::new(),
                focusable: false,
                tab_order: 0,
                visible: true,
                disabled: false,
            },
            links: BTreeMap::new(),
        }
    }
}

/// Hands out ids for everything in a document. Peers that edit the same one need different `peer`s.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ids {
    pub peer: u32,
    pub next: u32,
}

impl Ids {
    pub fn take(&mut self) -> u64 {
        assert!(self.peer < u32::MAX, "the ids of the last peer belong to generated nodes");
        let id = (self.peer as u64) << 32 | self.next as u64;
        self.next = self.next.checked_add(1).expect("a peer has ids left");
        id
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Document {
    /// Shared between copies of the document, so copying and comparing them is cheap.
    pub elements: BTreeMap<NodeId, Arc<Element>>,
    pub roots: Vec<NodeId>,
    pub constraints: BTreeMap<ConstraintId, Constraint>,
    pub variables: BTreeMap<VariableId, Variable>,
    pub ids: Ids,
}

impl Document {
    pub fn add(&mut self, parent: Option<NodeId>, element: Element) -> NodeId {
        let id = self.ids.take();
        self.elements.insert(id, Arc::new(Element { parent: None, children: vec![], ..element }));
        self.attach(id, parent, None);
        id
    }

    pub fn constrain(&mut self, constraint: Constraint) -> ConstraintId {
        let id = self.ids.take();
        self.constraints.insert(id, constraint);
        id
    }

    /// Copies an element of `source` and its descendants to the end of `parent`. `copies` receives the new
    /// id of each. Links to variables that do not exist here are dropped.
    pub fn copy_tree(
        &mut self,
        source: &Document,
        id: NodeId,
        parent: Option<NodeId>,
        copies: &mut BTreeMap<NodeId, NodeId>,
    ) -> NodeId {
        let mut element = source.element(id).clone();
        for (property, linked) in std::mem::take(&mut element.links) {
            let original = &source.variables[&linked];
            // Another document can use the same id for something else.
            let is_same = |variable: &&Variable| {
                variable.name == original.name && discriminant(&variable.value) == discriminant(&original.value)
            };
            if let Some(variable) = self.variables.get(&linked).filter(is_same) {
                element.set_property(property, variable.value);
                element.links.insert(property, linked);
            }
        }
        let copy = self.add(parent, element);
        copies.insert(id, copy);
        for child in &source.element(id).children {
            self.copy_tree(source, *child, Some(copy), copies);
        }
        copy
    }

    /// Repeats the constraints of `source` that are only between copied elements.
    pub fn copy_constraints(&mut self, source: &Document, copies: &BTreeMap<NodeId, NodeId>) {
        let is_copied = |c: &&Constraint| c.rule.nodes().iter().all(|node| copies.contains_key(node));
        for constraint in source.constraints.values().filter(is_copied) {
            self.constrain(Constraint { rule: constraint.rule.with_nodes(|node| copies[&node]), ..*constraint });
        }
    }

    pub fn siblings(&self, parent: Option<NodeId>) -> &[NodeId] {
        parent.map_or(&self.roots, |parent| &self.element(parent).children)
    }

    /// Inserts in front of the sibling `before`, or at the end.
    pub fn attach(&mut self, id: NodeId, parent: Option<NodeId>, before: Option<NodeId>) {
        let siblings = self.siblings(parent);
        let index = before.map_or(siblings.len(), |before| {
            siblings.iter().position(|sibling| *sibling == before).expect("`before` is a child of `parent`")
        });
        let order_at = |index: usize| siblings.get(index).map(|sibling| &self.element(*sibling).order[..]);
        let order = order_between(index.checked_sub(1).and_then(order_at), order_at(index), id);
        let element = self.element_mut(id);
        (element.parent, element.order) = (parent, order);
        let siblings = match parent {
            Some(parent) => &mut self.element_mut(parent).children,
            None => &mut self.roots,
        };
        siblings.insert(index, id);
    }

    pub fn detach(&mut self, id: NodeId) {
        let siblings = match self.element(id).parent {
            Some(parent) => &mut self.element_mut(parent).children,
            None => &mut self.roots,
        };
        siblings.retain(|sibling| *sibling != id);
    }

    /// Changes ownership and semantics. Spatial constraints are untouched on purpose.
    pub fn reparent(&mut self, id: NodeId, parent: Option<NodeId>, before: Option<NodeId>) {
        if let Some(parent) = parent {
            assert!(!self.subtree(id).contains(&parent), "cannot move an element into itself");
        }
        self.detach(id);
        self.attach(id, parent, before);
    }

    /// Removes an element, its descendants and every constraint that mentions them.
    pub fn remove(&mut self, id: NodeId) {
        let removed = self.subtree(id);
        self.detach(id);
        self.constraints.retain(|_, c| c.rule.nodes().iter().all(|node| !removed.contains(node)));
        for node in removed {
            self.elements.remove(&node);
        }
    }

    pub fn element(&self, id: NodeId) -> &Element {
        self.elements.get(&id).unwrap_or_else(|| panic!("element {id} does not exist"))
    }

    pub fn element_mut(&mut self, id: NodeId) -> &mut Element {
        Arc::make_mut(self.elements.get_mut(&id).unwrap_or_else(|| panic!("element {id} does not exist")))
    }

    pub fn root_of(&self, id: NodeId) -> NodeId {
        self.element(id).parent.map_or(id, |parent| self.root_of(parent))
    }

    /// Roots, in either document, of all elements that differ from `other`.
    pub fn changed_roots(&self, other: &Document) -> BTreeSet<NodeId> {
        let differs = |a: &Document, b: &Document| {
            let mut theirs = b.elements.iter().peekable();
            let is_changed = |(id, element): (&NodeId, &Arc<Element>)| {
                while theirs.next_if(|(their_id, _)| *their_id < id).is_some() {}
                let same = theirs.next_if(|(their_id, _)| *their_id == id);
                let is_same = same.is_some_and(|(_, their)| Arc::ptr_eq(element, their) || element == their);
                (!is_same).then(|| a.root_of(*id))
            };
            a.elements.iter().filter_map(is_changed).collect::<BTreeSet<_>>()
        };
        differs(self, other).into_iter().chain(differs(other, self)).collect()
    }

    /// The element and its descendants, parents first.
    pub fn subtree(&self, id: NodeId) -> Vec<NodeId> {
        let mut found = vec![id];
        for child in &self.element(id).children {
            found.extend(self.subtree(*child));
        }
        found
    }
}

/// One node of the accessibility tree, derived only from the element tree.
#[derive(Clone, Debug, PartialEq)]
pub struct AccessNode {
    pub id: NodeId,
    pub semantics: Semantics,
    pub text: Option<String>,
    pub children: Vec<AccessNode>,
}

pub fn accessibility_tree(document: &Document) -> Vec<AccessNode> {
    access_nodes(document, &document.roots)
}

pub fn access_nodes(document: &Document, ids: &[NodeId]) -> Vec<AccessNode> {
    ids.iter()
        .map(|id| (*id, document.element(*id)))
        .filter(|(_, element)| element.semantics.visible)
        .map(|(id, element)| AccessNode {
            id,
            semantics: element.semantics.clone(),
            text: element.text.as_ref().map(|text| text.content.clone()),
            children: access_nodes(document, &element.children),
        })
        .collect()
}

pub fn tab_sequence(document: &Document) -> Vec<NodeId> {
    let mut found = vec![];
    let mut pending: Vec<AccessNode> = accessibility_tree(document).into_iter().rev().collect();
    while let Some(node) = pending.pop() {
        if node.semantics.focusable && !node.semantics.disabled {
            found.push((node.semantics.tab_order, node.id));
        }
        pending.extend(node.children.into_iter().rev());
    }
    found.sort_by_key(|(order, _)| *order);
    found.into_iter().map(|(_, id)| id).collect()
}
