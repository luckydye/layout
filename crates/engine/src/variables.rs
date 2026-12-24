//! Named distances and colours that many elements share. Elements hold a copy of the value next to the
//! link, so nothing but editing needs to know about variables.

use crate::document::{Document, Element};
use std::collections::BTreeMap;

pub type VariableId = u32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Distance(f64),
    Color([f32; 4]),
}

impl Value {
    /// Some properties are stored in single precision, so distances are compared in it.
    pub fn is_same(self, other: Value) -> bool {
        match (self, other) {
            (Value::Distance(a), Value::Distance(b)) => a as f32 == b as f32,
            _ => self == other,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Variable {
    pub name: String,
    pub value: Value,
}

/// What an element can take from a variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Property {
    /// Of one side, numbered like the edges of a rectangle: left, top, right, bottom.
    Padding(usize),
    Gap,
    Radius,
    Fill,
    Border,
    Text,
}

impl Property {
    pub const PADDING: [Property; 4] =
        [Property::Padding(0), Property::Padding(1), Property::Padding(2), Property::Padding(3)];
    pub const COLORS: [Property; 3] = [Property::Fill, Property::Border, Property::Text];
}

impl Element {
    /// `None` if the element has no such property.
    pub fn property(&self, property: Property) -> Option<Value> {
        match property {
            Property::Padding(side) => Some(Value::Distance(self.padding[side])),
            Property::Gap => self.layout.gap().map(Value::Distance),
            Property::Radius => Some(Value::Distance(self.style.radius as f64)),
            Property::Fill => Some(Value::Color(self.style.fill)),
            Property::Border => Some(Value::Color(self.style.border)),
            Property::Text => self.text.as_ref().map(|text| Value::Color(text.color)),
        }
    }

    pub fn set_property(&mut self, property: Property, value: Value) {
        match (property, value) {
            (Property::Padding(side), Value::Distance(value)) => self.padding[side] = value,
            (Property::Gap, Value::Distance(value)) => *self.layout.gap_mut().expect("the layout has a gap") = value,
            (Property::Radius, Value::Distance(value)) => self.style.radius = value as f32,
            (Property::Fill, Value::Color(value)) => self.style.fill = value,
            (Property::Border, Value::Color(value)) => self.style.border = value,
            (Property::Text, Value::Color(value)) => self.text.as_mut().expect("the element has a text").color = value,
            _ => panic!("{property:?} cannot be {value:?}"),
        }
    }

    /// Drops the links of properties that no longer have the value of their variable.
    pub fn unlink_changed(&mut self, variables: &BTreeMap<VariableId, Variable>) {
        let mut links = std::mem::take(&mut self.links);
        links.retain(|property, id| {
            let value = self.property(*property);
            variables.get(id).is_some_and(|variable| value.is_some_and(|value| value.is_same(variable.value)))
        });
        self.links = links;
    }
}

impl Document {
    pub fn add_variable(&mut self, variable: Variable) -> VariableId {
        let id = self.variables.last_key_value().map_or(0, |(id, _)| id + 1);
        self.variables.insert(id, variable);
        id
    }

    /// Changes a variable and every property that is linked to it.
    pub fn set_variable(&mut self, id: VariableId, variable: Variable) {
        let value = variable.value;
        let old = self.variables.insert(id, variable).expect("the variable exists");
        if old.value == value {
            return;
        }
        for (node, property) in self.uses(id) {
            self.element_mut(node).set_property(property, value);
        }
    }

    /// Elements keep the value they had.
    pub fn remove_variable(&mut self, id: VariableId) {
        for (node, property) in self.uses(id) {
            self.element_mut(node).links.remove(&property);
        }
        self.variables.remove(&id);
    }

    pub fn uses(&self, id: VariableId) -> Vec<(u32, Property)> {
        let links = self.elements.iter().flat_map(|(node, element)| element.links.iter().map(|link| (*node, link)));
        links.filter(|(_, (_, linked))| **linked == id).map(|(node, (property, _))| (node, *property)).collect()
    }
}
