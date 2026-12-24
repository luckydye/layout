//! What peers exchange. An edit becomes `Change`s of single attributes, which a shared data type such as
//! Yjs merges. `Shared` follows the merged state, and `resolve` turns it into a document.

use crate::constraint::{Axis, Constraint, ConstraintId, NodeId};
use crate::document::{Align, Cell, Document, Element, Extent, Hold, Ids, Justify, Layout, Role, Text};
use crate::lower::is_hugging;
use crate::order::Order;
use crate::variables::{Property, Variable, VariableId};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// Lists the fields that are changed on their own, each with its place in an element.
macro_rules! attributes {
    ($($name:ident($($field:tt)+): $type:ty,)*) => {
        /// A value that is replaced as a whole. When peers change the same one, one of them wins.
        #[derive(Clone, Debug, PartialEq)]
        pub enum Attribute {
            $($name($type),)*
            TextContent(String),
            TextSize(f32),
            TextColor([f32; 4]),
            Link(Property, Option<VariableId>),
        }

        impl Element {
            pub fn attributes(&self) -> Vec<Attribute> {
                let mut attributes = vec![$(Attribute::$name(self.$($field)+.clone()),)*];
                if let Some(Text { content, size, color }) = &self.text {
                    let content = Attribute::TextContent(content.clone());
                    attributes.extend([content, Attribute::TextSize(*size), Attribute::TextColor(*color)]);
                }
                let links = Property::all().map(|property| Attribute::Link(property, self.links.get(&property).copied()));
                attributes.extend(links);
                attributes
            }

            pub fn set_attribute(&mut self, attribute: Attribute) {
                let text = self.text.as_mut().ok_or("only elements that were added with a text have one");
                match attribute {
                    $(Attribute::$name(value) => self.$($field)+ = value,)*
                    Attribute::TextContent(content) => text.unwrap().content = content,
                    Attribute::TextSize(size) => text.unwrap().size = size,
                    Attribute::TextColor(color) => text.unwrap().color = color,
                    Attribute::Link(property, Some(variable)) => {
                        self.links.insert(property, variable);
                    }
                    Attribute::Link(property, None) => {
                        self.links.remove(&property);
                    }
                }
            }
        }
    };
}

attributes! {
    Name(name): String,
    Parent(parent): Option<NodeId>,
    Order(order): Order,
    Left(position[0]): f64,
    Top(position[1]): f64,
    HoldX(hold[0]): Hold,
    HoldY(hold[1]): Hold,
    Width(size[0]): Extent,
    Height(size[1]): Extent,
    PaddingLeft(padding[0]): f64,
    PaddingTop(padding[1]): f64,
    PaddingRight(padding[2]): f64,
    PaddingBottom(padding[3]): f64,
    Stiffness(material.stiffness): f64,
    Compliance(material.compliance): f64,
    Expansion(material.expansion): f64,
    Damping(material.damping): f64,
    Mass(material.mass): f64,
    Layout(layout): Layout,
    Cell(cell): Option<Cell>,
    Fill(style.fill): [f32; 4],
    Border(style.border): [f32; 4],
    BorderWidth(style.border_width): f32,
    Radius(style.radius): f32,
    Shadow(style.shadow): f32,
    Blur(style.blur): f32,
    Clip(style.clip): bool,
    Z(style.z): i32,
    Role(semantics.role): Role,
    Label(semantics.label): String,
    Description(semantics.description): String,
    Focusable(semantics.focusable): bool,
    TabOrder(semantics.tab_order): i32,
    Visible(semantics.visible): bool,
    Disabled(semantics.disabled): bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// Without its children, which name it as their parent.
    Add(NodeId, Box<Element>),
    /// Of an element that exists. One that a peer removed does not change any more.
    Set(NodeId, Attribute),
    Remove(NodeId),
    /// `None` removes it.
    Constraint(ConstraintId, Option<Constraint>),
    /// `None` removes it.
    Variable(VariableId, Option<Variable>),
}

/// Everything that was added, replaced or, as `None`, removed.
pub fn differences<V: Clone + PartialEq>(new: &BTreeMap<u64, V>, old: &BTreeMap<u64, V>) -> Vec<(u64, Option<V>)> {
    let changed = new.iter().filter(|(id, value)| old.get(id) != Some(value)).map(|(id, value)| (*id, Some(value.clone())));
    let removed = old.keys().filter(|id| !new.contains_key(id)).map(|id| (*id, None));
    changed.chain(removed).collect()
}

impl Document {
    /// The changes that lead here from `before`.
    pub fn changes_since(&self, before: &Document) -> Vec<Change> {
        let mut changes = vec![];
        for (id, element) in &self.elements {
            match before.elements.get(id) {
                None => changes.push(Change::Add(*id, Box::new(Element { children: vec![], ..(**element).clone() }))),
                Some(old) if Arc::ptr_eq(old, element) => {}
                Some(old) => {
                    assert_eq!(old.text.is_some(), element.text.is_some(), "an element keeps or never gets a text");
                    let old = old.attributes();
                    let changed = element.attributes().into_iter().filter(|attribute| !old.contains(attribute));
                    changes.extend(changed.map(|attribute| Change::Set(*id, attribute)));
                }
            }
        }
        let removed = before.elements.keys().filter(|id| !self.elements.contains_key(id));
        changes.extend(removed.map(|id| Change::Remove(*id)));
        let constraints = differences(&self.constraints, &before.constraints);
        changes.extend(constraints.into_iter().map(|(id, constraint)| Change::Constraint(id, constraint)));
        let variables = differences(&self.variables, &before.variables);
        changes.extend(variables.into_iter().map(|(id, variable)| Change::Variable(id, variable)));
        changes
    }
}

/// The merged state. Every value in it is valid, but they may not fit together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shared {
    /// Without children, which follow from the parents.
    pub elements: BTreeMap<NodeId, Arc<Element>>,
    pub constraints: BTreeMap<ConstraintId, Constraint>,
    pub variables: BTreeMap<VariableId, Variable>,
}

impl Shared {
    pub fn apply(&mut self, change: Change) {
        match change {
            Change::Add(id, element) => {
                self.elements.insert(id, Arc::new(*element));
            }
            Change::Set(id, attribute) => {
                let element = self.elements.get_mut(&id).unwrap_or_else(|| panic!("element {id} does not exist"));
                Arc::make_mut(element).set_attribute(attribute);
            }
            Change::Remove(id) => {
                self.elements.remove(&id);
            }
            Change::Constraint(id, Some(constraint)) => {
                self.constraints.insert(id, constraint);
            }
            Change::Constraint(id, None) => {
                self.constraints.remove(&id);
            }
            Change::Variable(id, Some(variable)) => {
                self.variables.insert(id, variable);
            }
            Change::Variable(id, None) => {
                self.variables.remove(&id);
            }
        }
    }

    /// The document that all peers with this state show. Where edits do not fit together it leaves out
    /// what has no place. That is never a change of its own: what is left out stays in the shared state,
    /// and is back as soon as it fits again.
    pub fn resolve(&self, ids: Ids) -> Document {
        let mut children: BTreeMap<Option<NodeId>, Vec<NodeId>> = BTreeMap::new();
        let parents = self.parents();
        for (id, parent) in &parents {
            children.entry(*parent).or_default().push(*id);
        }
        children.values_mut().for_each(|siblings| siblings.sort_by_key(|id| &self.elements[id].order));

        let mut document = Document {
            elements: self.elements.clone(),
            roots: children.remove(&None).unwrap_or_default(),
            constraints: self.constraints.clone(),
            variables: self.variables.clone(),
            ids,
        };
        document.constraints.retain(|_, constraint| constraint.rule.nodes().iter().all(|id| self.elements.contains_key(id)));
        for (id, parent) in parents {
            if document.element(id).parent != parent {
                document.element_mut(id).parent = parent;
            }
            if let Some(children) = children.remove(&Some(id)) {
                document.element_mut(id).children = children;
            }
            if !document.element(id).links.is_empty() {
                let mut element = document.element(id).clone();
                element.follow_links(&document.variables);
                *document.element_mut(id) = element;
            }
        }
        // Parents first, because their layout decides what fits for the children.
        for id in document.roots.iter().flat_map(|root| document.subtree(*root)).collect::<Vec<_>>() {
            document.fit_layout(id);
        }
        document
    }

    /// The parent of every element. Those whose parent is gone become roots, and so does the largest id
    /// of every circle that peers made by moving elements into each other.
    pub fn parents(&self) -> BTreeMap<NodeId, Option<NodeId>> {
        let existing = |element: &Element| element.parent.filter(|parent| self.elements.contains_key(parent));
        let mut parents: BTreeMap<NodeId, Option<NodeId>> =
            self.elements.iter().map(|(id, element)| (*id, existing(element))).collect();
        let mut is_rooted: HashSet<NodeId> = HashSet::new();
        for id in self.elements.keys() {
            let mut path = vec![];
            let mut next = Some(*id);
            while let Some(node) = next.filter(|node| !is_rooted.contains(node)) {
                if let Some(start) = path.iter().position(|visited| *visited == node) {
                    let last = path[start..].iter().max().expect("a circle has elements");
                    parents.insert(*last, None);
                    break;
                }
                path.push(node);
                next = parents[&node];
            }
            is_rooted.extend(path);
        }
        parents
    }
}

impl Document {
    /// Leaves out what `check_element` rejects and peers can cause together.
    pub fn fit_layout(&mut self, id: NodeId) {
        let element = self.element(id);
        match &element.layout {
            // Without a width to wrap at, everything is on one line.
            Layout::Wrap { gap } if is_hugging(self, element, Axis::X) => {
                self.element_mut(id).layout = Layout::Row { gap: *gap, justify: Justify::Start, align: Align::Start };
            }
            Layout::Grid { columns, .. } => {
                let count = columns.len();
                for child in element.children.clone() {
                    if self.element(child).cell.is_some_and(|cell| cell.column + cell.column_span > count) {
                        self.element_mut(child).cell = None;
                    }
                }
            }
            _ => {}
        }
    }
}
