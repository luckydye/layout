//! The constraint graph vocabulary. Every layout mode is expressed in these rules.

/// Unique across peers, see `Ids`.
pub type NodeId = u64;
pub type ConstraintId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Axis {
    X = 0,
    Y = 1,
}

impl Axis {
    pub const BOTH: [Axis; 2] = [Axis::X, Axis::Y];

    pub fn cross(self) -> Axis {
        match self {
            Axis::X => Axis::Y,
            Axis::Y => Axis::X,
        }
    }
}

/// A point along one axis of a node: 0 is the left/top edge, 0.5 the centre, 1 the right/bottom edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub node: NodeId,
    pub axis: Axis,
    pub at: f64,
}

pub fn anchor(node: NodeId, axis: Axis, at: f64) -> Anchor {
    Anchor { node, axis, at }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Equal,
    AtLeast,
    AtMost,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Strength {
    /// Holds unless it contradicts another required constraint.
    Required,
    /// Rigid until the given force is reached, then gives way.
    Yielding { force: f64 },
    /// A spring. Compliance is displacement per unit of force.
    Elastic { compliance: f64 },
}

impl Strength {
    /// Maps a material compliance to a strength: no compliance means rigid.
    pub fn from_compliance(compliance: f64) -> Strength {
        assert!(compliance >= 0.0, "compliance must not be negative");
        if compliance == 0.0 { Strength::Required } else { Strength::Elastic { compliance } }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rule {
    /// `a` relates to `b + offset`.
    Place { a: Anchor, b: Anchor, offset: f64, relation: Relation },
    /// `a` relates to a world coordinate.
    Pin { a: Anchor, value: f64, relation: Relation },
    /// The extent of `node` relates to a length.
    Extent { node: NodeId, axis: Axis, value: f64, relation: Relation },
    /// The extent of `a` relates to `ratio * extent of b + offset`. Aspect ratio when `a == b`.
    Proportion { a: (NodeId, Axis), b: (NodeId, Axis), ratio: f64, offset: f64, relation: Relation },
    /// The gap between `a` and `b` equals the gap between `b` and `c`.
    EqualGap { a: NodeId, b: NodeId, c: NodeId, axis: Axis },
    /// The span from `first` to `last` is centred in `container`.
    Center { first: NodeId, last: NodeId, container: NodeId, axis: Axis, offset: f64 },
    /// `a` and `b` do not overlap, along whichever axis needs the least movement.
    Separate { a: NodeId, b: NodeId, gap: f64 },
}

impl Rule {
    pub fn nodes(&self) -> Vec<NodeId> {
        match *self {
            Rule::Place { a, b, .. } => vec![a.node, b.node],
            Rule::Pin { a, .. } => vec![a.node],
            Rule::Extent { node, .. } => vec![node],
            Rule::Proportion { a, b, .. } => vec![a.0, b.0],
            Rule::EqualGap { a, b, c, .. } => vec![a, b, c],
            Rule::Center { first, last, container, .. } => vec![first, last, container],
            Rule::Separate { a, b, .. } => vec![a, b],
        }
    }

    /// The same rule between other nodes.
    pub fn with_nodes(self, other: impl Fn(NodeId) -> NodeId) -> Rule {
        let moved = |a: Anchor| Anchor { node: other(a.node), ..a };
        match self {
            Rule::Place { a, b, offset, relation } => Rule::Place { a: moved(a), b: moved(b), offset, relation },
            Rule::Pin { a, value, relation } => Rule::Pin { a: moved(a), value, relation },
            Rule::Extent { node, axis, value, relation } => Rule::Extent { node: other(node), axis, value, relation },
            Rule::Proportion { a, b, ratio, offset, relation } => {
                Rule::Proportion { a: (other(a.0), a.1), b: (other(b.0), b.1), ratio, offset, relation }
            }
            Rule::EqualGap { a, b, c, axis } => Rule::EqualGap { a: other(a), b: other(b), c: other(c), axis },
            Rule::Center { first, last, container, axis, offset } => {
                Rule::Center { first: other(first), last: other(last), container: other(container), axis, offset }
            }
            Rule::Separate { a, b, gap } => Rule::Separate { a: other(a), b: other(b), gap },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Constraint {
    pub rule: Rule,
    pub strength: Strength,
}
