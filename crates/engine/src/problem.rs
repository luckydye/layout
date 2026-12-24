//! The solver input: a convex energy over element edges, written as linear rows.
//!
//! Variables are `node * 4 + [left, top, right, bottom]`. A row measures
//! `error = sum(coefficient * variable) - target` and answers with the force
//! `clamp(-error / compliance, force_min, force_max)`. The layout is where all forces balance.

use crate::constraint::{Anchor, Axis, Constraint, NodeId, Relation, Rule, Strength};
use std::collections::HashMap;

/// Keeps contradictory required constraints solvable: the violation is shared instead of diverging.
pub const REQUIRED_COMPLIANCE: f64 = 1e-8;
pub const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    pub variables: [u32; 4],
    /// Hold single precision values, so that solvers can represent them and their products exactly.
    pub coefficients: [f64; 4],
    pub target: f64,
    pub compliance: f64,
    pub force_min: f64,
    pub force_max: f64,
    /// First row of a four-way separation, of which only the least violated row acts.
    pub alternatives: u32,
}

impl Row {
    pub fn has_structure_of(&self, other: &Row) -> bool {
        self.variables == other.variables
            && self.coefficients == other.coefficients
            && self.alternatives == other.alternatives
    }

    pub fn measure(&self, x: &[f64]) -> f64 {
        (0..4).map(|i| self.coefficients[i] * x[self.variables[i] as usize]).sum()
    }
}

/// Line breaking for text and wrapping containers. It moves row targets, not variables.
#[derive(Clone, Debug, PartialEq)]
pub struct Flow {
    pub node: u32,
    /// Left, top, right and bottom.
    pub padding: [f64; 4],
    pub gap: [f64; 2],
    pub items: std::ops::Range<usize>,
    /// Receives the content height including padding.
    pub height_row: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlowItem {
    /// The node that is placed, or `NONE` for a word of text.
    pub node: u32,
    /// Size of a word. Ignored when `node` is set.
    pub size: [f64; 2],
    pub forced_break: bool,
    /// First of two rows (x, then y) that receive the position, or `NONE` for a word.
    pub position_rows: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Problem {
    /// Dense index of every document node and generated guide.
    pub index: HashMap<NodeId, usize>,
    pub nodes: Vec<NodeId>,
    pub initial: Vec<f64>,
    pub mass: Vec<f64>,
    pub damping: Vec<f64>,
    pub rows: Vec<Row>,
    /// The constraint each row came from.
    pub row_constraint: Vec<usize>,
    pub constraints: Vec<Constraint>,
    pub flows: Vec<Flow>,
    pub flow_items: Vec<FlowItem>,
}

impl Problem {
    pub fn edges(&self, node: NodeId, axis: Axis) -> [u32; 2] {
        let base = self.index[&node] as u32 * 4 + axis as u32;
        [base, base + 2]
    }

    pub fn add_node(&mut self, id: NodeId, rect: [f64; 4], mass: f64, damping: f64) {
        assert!(self.index.insert(id, self.nodes.len()).is_none(), "node {id} added twice");
        self.nodes.push(id);
        self.initial.extend(rect);
        self.mass.extend([mass; 4]);
        self.damping.extend([damping; 4]);
    }

    /// Appends the rows of a constraint and returns the index of the first one.
    pub fn add(&mut self, constraint: Constraint) -> u32 {
        let first = self.rows.len() as u32;
        let source = self.constraints.len();
        self.constraints.push(constraint);
        let strength = constraint.strength;
        let along = |a: Anchor, sign: f64| {
            let [low, high] = self.edges(a.node, a.axis);
            [(low, sign * (1.0 - a.at)), (high, sign * a.at)]
        };
        let extent = |node: NodeId, axis: Axis, scale: f64| {
            let [low, high] = self.edges(node, axis);
            [(low, -scale), (high, scale)]
        };
        let rows = match constraint.rule {
            Rule::Place { a, b, offset, relation } => {
                vec![make_row(&[along(a, 1.0), along(b, -1.0)].concat(), offset, relation, strength)]
            }
            Rule::Pin { a, value, relation } => vec![make_row(&along(a, 1.0), value, relation, strength)],
            Rule::Extent { node, axis, value, relation } => {
                vec![make_row(&extent(node, axis, 1.0), value, relation, strength)]
            }
            Rule::Proportion { a, b, ratio, offset, relation } => {
                let terms = [extent(a.0, a.1, 1.0), extent(b.0, b.1, -ratio)].concat();
                vec![make_row(&terms, offset, relation, strength)]
            }
            Rule::EqualGap { a, b, c, axis } => {
                let ([_, a_end], [b_start, b_end], [c_start, _]) =
                    (self.edges(a, axis), self.edges(b, axis), self.edges(c, axis));
                let terms = [(b_start, 1.0), (a_end, -1.0), (c_start, -1.0), (b_end, 1.0)];
                vec![make_row(&terms, 0.0, Relation::Equal, strength)]
            }
            Rule::Center { first, last, container, axis, offset } => {
                let ([start, _], [_, end], [low, high]) =
                    (self.edges(first, axis), self.edges(last, axis), self.edges(container, axis));
                let terms = [(start, 0.5), (end, 0.5), (low, -0.5), (high, -0.5)];
                vec![make_row(&terms, offset, Relation::Equal, strength)]
            }
            Rule::Separate { a, b, gap } => Axis::BOTH
                .iter()
                .flat_map(|axis| {
                    let ([a0, a1], [b0, b1]) = (self.edges(a, *axis), self.edges(b, *axis));
                    [[(b0, 1.0), (a1, -1.0)], [(a0, 1.0), (b1, -1.0)]]
                })
                .map(|terms| Row {
                    alternatives: first,
                    ..make_row(&terms, gap, Relation::AtLeast, strength)
                })
                .collect(),
        };
        self.row_constraint.extend(rows.iter().map(|_| source));
        self.rows.extend(rows);
        first
    }
}

pub fn make_row(terms: &[(u32, f64)], target: f64, relation: Relation, strength: Strength) -> Row {
    let sign = if relation == Relation::AtMost { -1.0 } else { 1.0 };
    let (compliance, limit) = match strength {
        Strength::Required => (REQUIRED_COMPLIANCE, f64::INFINITY),
        Strength::Yielding { force } => (REQUIRED_COMPLIANCE, force),
        Strength::Elastic { compliance } => (compliance, f64::INFINITY),
    };
    assert!(compliance > 0.0 && target.is_finite(), "invalid constraint: {strength:?}, target {target}");
    let mut row = Row {
        variables: [0; 4],
        coefficients: [0.0; 4],
        target: sign * target,
        compliance,
        force_min: if relation == Relation::Equal { -limit } else { 0.0 },
        force_max: limit,
        alternatives: NONE,
    };
    for (slot, (variable, coefficient)) in terms.iter().enumerate() {
        row.variables[slot] = *variable;
        row.coefficients[slot] = (sign * coefficient) as f32 as f64;
    }
    row
}

impl Problem {
    /// Whether a plan and solver built for `other` can be reused with the values of `self`.
    pub fn has_structure_of(&self, other: &Problem) -> bool {
        self.nodes == other.nodes
            && self.mass == other.mass
            && self.damping == other.damping
            && self.rows.len() == other.rows.len()
            && self.rows.iter().zip(&other.rows).all(|(a, b)| a.has_structure_of(b))
            && self.flows.len() == other.flows.len()
            && self.flow_items.len() == other.flow_items.len()
    }
}
