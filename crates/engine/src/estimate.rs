//! A rough layout in two passes over the tree, for the solver to start from. It never decides the
//! result: the solver still balances every constraint. A close start only saves most of its steps.

use crate::constraint::{Anchor, Axis, NodeId, Relation, Rule};
use crate::cpu::break_lines;
use crate::document::{Align, Document, Element, Hold, Justify, Layout, Preferred, Track};
use crate::lower::{Lowered, assign_cells, count_rows, is_filled, main_axis};
use crate::problem::{FlowItem, NONE};
use std::collections::HashMap;

pub struct Estimate<'a> {
    pub document: &'a Document,
    pub lowered: &'a Lowered,
    /// Authored rules that place or size an element, by element and axis.
    pub rules: HashMap<(NodeId, Axis), Vec<Rule>>,
    /// Size that the content of each node asks for.
    pub natural: Vec<[f64; 2]>,
    /// Which nodes have their place on each axis already.
    pub is_placed: Vec<[bool; 2]>,
    /// One value per variable of the problem.
    pub x: Vec<f64>,
}

/// Where every variable of the problem should start.
pub fn estimate(document: &Document, lowered: &Lowered) -> Vec<f64> {
    let mut rules: HashMap<(NodeId, Axis), Vec<Rule>> = HashMap::new();
    for constraint in &lowered.problem.constraints[lowered.generated..] {
        if let Rule::Proportion { a: (id, axis), relation: Relation::Equal, .. }
        | Rule::Place { a: Anchor { node: id, axis, .. }, relation: Relation::Equal, .. } = constraint.rule
        {
            rules.entry((id, axis)).or_default().push(constraint.rule);
        }
    }
    let count = lowered.problem.nodes.len();
    let x = lowered.problem.initial.clone();
    let mut estimate =
        Estimate { document, lowered, rules, natural: vec![[0.0; 2]; count], is_placed: vec![[false; 2]; count], x };
    // Heights follow from widths, because text wraps.
    for axis in Axis::BOTH {
        for root in &lowered.roots {
            let size = estimate.measure(*root, axis);
            estimate.arrange(*root, axis, [document.element(*root).position[axis as usize], size]);
        }
    }
    estimate.x
}

/// Shares out what `sizes` leave of `available`, by expansion or compliance, within `limits`.
/// Returns the space given and taken per unit, which is what a share guide measures.
pub fn distribute(
    sizes: &mut [f64],
    limits: &[[f64; 2]],
    flexibility: impl Fn(usize, bool) -> f64,
    available: f64,
) -> [f64; 2] {
    let preferred = sizes.to_vec();
    let grows = available > preferred.iter().sum::<f64>();
    let mut flexible: Vec<usize> = (0..sizes.len()).filter(|i| flexibility(*i, grows) > 0.0).collect();
    let mut unit = 0.0;
    // Every round but the last removes at least one size, which stays at its limit.
    while !flexible.is_empty() {
        let fixed: f64 = (0..sizes.len()).filter(|i| !flexible.contains(i)).map(|i| sizes[i]).sum();
        let wanted: f64 = flexible.iter().map(|i| preferred[*i]).sum();
        unit = (available - fixed - wanted) / flexible.iter().map(|i| flexibility(*i, grows)).sum::<f64>();
        for i in &flexible {
            sizes[*i] = preferred[*i] + unit * flexibility(*i, grows);
        }
        let count = flexible.len();
        flexible.retain(|i| (limits[*i][0]..=limits[*i][1]).contains(&sizes[*i]));
        if flexible.len() == count {
            break;
        }
        for (size, [min, max]) in sizes.iter_mut().zip(limits) {
            *size = size.clamp(*min, *max);
        }
    }
    [unit.max(0.0), (-unit).max(0.0)]
}

impl Estimate<'_> {
    pub fn node(&self, id: NodeId) -> usize {
        self.lowered.problem.index[&id]
    }

    pub fn put(&mut self, id: NodeId, axis: Axis, [start, size]: [f64; 2]) {
        let (node, axis) = (self.node(id), axis as usize);
        self.x[node * 4 + axis] = start;
        self.x[node * 4 + axis + 2] = start + size;
        self.is_placed[node][axis] = true;
    }

    /// Start and size of an element that has its place already.
    pub fn span(&self, id: NodeId, axis: Axis) -> Option<[f64; 2]> {
        let (node, axis) = (self.node(id), axis as usize);
        let start = self.x[node * 4 + axis];
        self.is_placed[node][axis].then(|| [start, self.x[node * 4 + axis + 2] - start])
    }

    pub fn size_of(&self, item: &FlowItem) -> [f64; 2] {
        if item.node == NONE { item.size } else { self.natural[item.node as usize] }
    }

    /// Breaks the text or wrapping children of `id` at its width. Returns where the items go, from
    /// the corner of the element, and its height.
    pub fn flow(&self, id: NodeId) -> (Vec<[f64; 2]>, f64) {
        let flow = &self.lowered.problem.flows[self.lowered.blocks[&id].flows.start];
        let [_, width] = self.span(id, Axis::X).expect("widths come before heights");
        let mut places = vec![];
        let place = |_, position| places.push(position);
        let height = break_lines(&self.lowered.problem, flow, width, |item| self.size_of(item), place);
        (places, height)
    }

    /// Tracks of a grid on one axis with the size of their content, and the first and last track of
    /// every child.
    pub fn tracks(&self, element: &Element, axis: Axis) -> (Vec<Track>, Vec<f64>, Vec<[usize; 2]>) {
        let Layout::Grid { columns, rows, .. } = &element.layout else { panic!("'{}' is not a grid", element.name) };
        let cells = assign_cells(self.document, element, columns.len());
        let mut tracks = if axis == Axis::X { columns.clone() } else { rows.clone() };
        if axis == Axis::Y {
            tracks.resize(count_rows(&cells, rows), Track::Content);
        }
        let spans: Vec<[usize; 2]> = cells
            .iter()
            .map(|cell| match axis {
                Axis::X => [cell.column, cell.column + cell.column_span - 1],
                Axis::Y => [cell.row, cell.row + cell.row_span - 1],
            })
            .collect();
        let mut sizes: Vec<f64> =
            tracks.iter().map(|track| if let Track::Px(size) = track { *size } else { 0.0 }).collect();
        for ([first, last], child) in spans.iter().zip(&element.children) {
            if first == last && !matches!(tracks[*first], Track::Px(_)) {
                sizes[*first] = sizes[*first].max(self.natural[self.node(*child)][axis as usize]);
            }
        }
        (tracks, sizes, spans)
    }

    pub fn measure(&mut self, id: NodeId, axis: Axis) -> f64 {
        let element = self.document.element(id);
        let sizes: Vec<f64> = element.children.iter().map(|child| self.measure(*child, axis)).collect();
        let with_gaps = |sizes: &[f64], gap: f64| sizes.iter().sum::<f64>() + gap * (sizes.len() - 1) as f64;
        let widest = || sizes.iter().copied().fold(0.0, f64::max);
        let [before, after] = element.paddings(axis);
        let padding = before + after;
        let content = match &element.layout {
            _ if element.text.is_some() && axis == Axis::X => {
                let block = &self.lowered.blocks[&id];
                let items = &self.lowered.problem.flow_items[block.flow_items.clone()];
                let space = self.lowered.problem.flows[block.flows.start].gap[0];
                let lines = items.chunk_by(|_, next| !next.forced_break);
                let widths = lines.map(|line| with_gaps(&line.iter().map(|word| word.size[0]).collect::<Vec<_>>(), space));
                widths.fold(0.0, f64::max) + padding
            }
            _ if element.text.is_some() => self.flow(id).1,
            _ if element.children.is_empty() => padding,
            Layout::Wrap { .. } if axis == Axis::Y => self.flow(id).1,
            Layout::Row { gap, .. } | Layout::Column { gap, .. } if main_axis(&element.layout) == Some(axis) => {
                with_gaps(&sizes, *gap) + padding
            }
            Layout::Row { .. } | Layout::Column { .. } | Layout::Wrap { .. } => widest() + padding,
            Layout::Grid { gap, .. } => with_gaps(&self.tracks(element, axis).1, *gap) + padding,
            Layout::Free => {
                let ends = element.children.iter().zip(&sizes).map(|(child, size)| {
                    let child = self.document.element(*child);
                    size + match child.hold[axis as usize] {
                        Hold::Position => child.position[axis as usize],
                        Hold::Start(distance) | Hold::End(distance) => before + distance,
                        Hold::Center(distance) => before + 2.0 * distance.abs(),
                        Hold::Stretch([start, end]) => before + start + end,
                    }
                });
                ends.fold(0.0, f64::max) + after
            }
        };
        let extent = element.size[axis as usize];
        let size = match extent.preferred {
            Preferred::Px(value) => value,
            Preferred::Content | Preferred::Hug => content,
            Preferred::Any => 0.0,
        };
        let (node, size) = (self.node(id), size.clamp(extent.min, extent.max));
        self.natural[node][axis as usize] = size;
        size
    }

    /// Where authored rules put a child that has no size or position of its own. Rules about
    /// elements that have no place yet are left to the solver.
    pub fn follow_rules(&self, id: NodeId, axis: Axis, [mut start, mut size]: [f64; 2]) -> [f64; 2] {
        let element = self.document.element(id);
        let mut places = vec![];
        for rule in self.rules.get(&(id, axis)).into_iter().flatten() {
            match *rule {
                Rule::Proportion { b: (b, along), ratio, offset, .. }
                    if element.size[axis as usize].preferred == Preferred::Any =>
                {
                    size = self.span(b, along).map_or(size, |[_, whole]| ratio * whole + offset);
                }
                Rule::Place { a, b, offset, .. } if element.material.stiffness == 0.0 => {
                    places.extend(self.span(b.node, b.axis).map(|[low, whole]| (a.at, low + whole * b.at + offset)));
                }
                _ => {}
            }
        }
        match places[..] {
            [(at, value)] => start = value - at * size,
            [(a, first), (b, second), ..] if a != b => {
                size = (second - first) / (b - a);
                start = first - a * size;
            }
            _ => {}
        }
        [start, size.max(0.0)]
    }

    pub fn arrange(&mut self, id: NodeId, axis: Axis, span: [f64; 2]) {
        self.put(id, axis, span);
        let document = self.document;
        let element = document.element(id);
        if element.children.is_empty() {
            return;
        }
        let children: Vec<&Element> = element.children.iter().map(|child| document.element(*child)).collect();
        let [before, after] = element.paddings(axis);
        if element.layout == Layout::Free {
            let mut order: Vec<usize> = (0..children.len()).collect();
            // Loose children may follow the others.
            order.sort_by_key(|i| children[*i].material.stiffness == 0.0);
            for i in order {
                let child = element.children[i];
                let size = self.natural[self.node(child)][axis as usize];
                let (low, high) = (span[0] + before, span[0] + span[1] - after);
                let span = match children[i].hold[axis as usize] {
                    Hold::Position => [span[0] + children[i].position[axis as usize], size],
                    Hold::Start(distance) => [low + distance, size],
                    Hold::Center(distance) => [(low + high - size) / 2.0 + distance, size],
                    Hold::End(distance) => [high - distance - size, size],
                    Hold::Stretch([start, end]) => [low + start, high - end - low - start],
                };
                let span = self.follow_rules(child, axis, span);
                self.arrange(child, axis, span);
            }
            return;
        }

        let (start, size) = (span[0] + before, span[1] - before - after);
        let natural = |child: &NodeId| [0.0, self.natural[self.node(*child)][axis as usize]];
        let mut sizes: Vec<f64> =
            element.children.iter().map(|child| self.follow_rules(*child, axis, natural(child))[1]).collect();
        // Start and size of every child, from the inside of the padding.
        let spans: Vec<[f64; 2]> = match &element.layout {
            Layout::Free => unreachable!("arranged above"),
            Layout::Row { gap, justify, .. } | Layout::Column { gap, justify, .. }
                if main_axis(&element.layout) == Some(axis) =>
            {
                for (size, child) in sizes.iter_mut().zip(&children) {
                    if child.text.is_none() && is_filled(document, child, axis) {
                        *size = 0.0;
                    }
                }
                let extents: Vec<_> = children.iter().map(|child| child.size[axis as usize]).collect();
                let limits: Vec<_> = extents.iter().map(|extent| [extent.min, extent.max]).collect();
                let flexibility = |i: usize, grows| {
                    let material = children[i].material;
                    if grows { material.expansion } else { material.compliance }
                };
                let gaps = gap * (sizes.len() - 1) as f64;
                let unit = distribute(&mut sizes, &limits, flexibility, size - gaps);
                let guide = self.node(self.lowered.shares[&id].0) * 4;
                self.x[guide..guide + 4].copy_from_slice(&[0.0, 0.0, unit[0], unit[1]]);

                let free = size - gaps - sizes.iter().sum::<f64>();
                let (mut at, between) = match justify {
                    Justify::Start => (0.0, *gap),
                    Justify::Center => (free / 2.0, *gap),
                    Justify::End => (free, *gap),
                    Justify::SpaceBetween => (0.0, gap + free.max(0.0) / (sizes.len() - 1).max(1) as f64),
                };
                let place = |size: f64| {
                    let span = [at, size];
                    at += size + between;
                    span
                };
                sizes.into_iter().map(place).collect()
            }
            Layout::Row { align, .. } | Layout::Column { align, .. } => {
                let place = |(own, child): (f64, &&Element)| {
                    let preferred = child.size[axis as usize].preferred;
                    // Text would rather wrap than stick out.
                    let own = if preferred.is_content() && axis == Axis::X { own.min(size) } else { own };
                    match align {
                        Align::Stretch if preferred == Preferred::Content => [0.0, size],
                        Align::Start | Align::Stretch => [0.0, own],
                        Align::Center => [(size - own) / 2.0, own],
                        Align::End => [size - own, own],
                    }
                };
                sizes.into_iter().zip(&children).map(place).collect()
            }
            Layout::Wrap { .. } => {
                let places = self.flow(id).0;
                places.iter().zip(sizes).map(|(place, size)| [place[axis as usize] - before, size]).collect()
            }
            Layout::Grid { gap, .. } => {
                let (tracks, mut sizes, spans) = self.tracks(element, axis);
                let share = |i: usize| if let Track::Fr(share) = tracks[i] { share } else { 0.0 };
                (0..tracks.len()).filter(|i| share(*i) > 0.0).for_each(|i| sizes[i] = 0.0);
                let limits = vec![[0.0, f64::INFINITY]; tracks.len()];
                let available = size - gap * (tracks.len() - 1) as f64;
                let unit = distribute(&mut sizes, &limits, |i, _| share(i), available);
                let mut at = 0.0;
                let mut starts = vec![];
                for size in &sizes {
                    starts.push(at);
                    at += size + gap;
                }
                // Guide i spans column i and row i. The shares come last, the one for columns first.
                let guides = self.lowered.blocks[&id].guides.clone();
                for (guide, i) in guides.clone().zip(0..tracks.len()) {
                    self.put(guide, axis, [start + starts[i], sizes[i]]);
                }
                if (0..tracks.len()).any(|i| share(i) > 0.0) {
                    let is_share = |track: &Track| matches!(track, Track::Fr(share) if *share > 0.0);
                    let Layout::Grid { rows, .. } = &element.layout else { unreachable!("matched above") };
                    let is_first = axis == Axis::X && rows.iter().any(is_share);
                    let guide = self.node(guides.end - 1 - is_first as NodeId) * 4;
                    self.x[guide..guide + 4].copy_from_slice(&[0.0, 0.0, unit[0], unit[1]]);
                }
                let place = |([first, last], child): (&[usize; 2], &NodeId)| {
                    let whole = starts[*last] + sizes[*last] - starts[*first];
                    let is_hugging = document.element(*child).size[axis as usize].preferred == Preferred::Hug;
                    let natural = self.natural[self.node(*child)][axis as usize];
                    [starts[*first], if is_hugging { natural.min(whole) } else { whole }]
                };
                spans.iter().zip(&element.children).map(place).collect()
            }
        };
        for (child, [at, size]) in element.children.iter().zip(spans) {
            self.arrange(*child, axis, [start + at, size.max(0.0)]);
        }
    }
}
