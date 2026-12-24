//! Keeps a document compiled while it is edited. It falls into parts: trees, joined where an authored
//! constraint connects them. An edit compiles, plans and estimates only the parts it touches.

use crate::constraint::{Constraint, NodeId};
use crate::cpu::State;
use crate::document::Document;
use crate::estimate::estimate;
use crate::lower::{FIRST_GUIDE, Lowered, Shaper, lower_part};
use crate::plan::{Plan, find_root};
use crate::problem::{Problem, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

pub struct Part {
    pub lowered: Lowered,
    pub plan: Arc<Plan>,
    /// Where the next solve starts.
    pub state: State,
    /// Where the last solve ended, or the start if there was none.
    pub geometry: Vec<f64>,
    /// What is on the screen. While animating, it moves towards `geometry`.
    pub shown: Vec<f64>,
    /// How far each edge of `shown` moved in the last time step, relative to its frame.
    pub velocity: Vec<f64>,
    /// Whether it had a place on the screen before it was solved, from which it can move.
    pub is_placed: bool,
    pub forces: Vec<f64>,
    /// Whether the state goes back to an earlier layout, and with it to the edits that led there.
    pub is_warm: bool,
}

/// Force per pixel that pulls what is shown towards the layout.
pub const PULL: f64 = 1.0;
/// Distance in pixels from which on a motion has ended.
pub const ARRIVED: f64 = 0.01;

impl Part {
    /// Moves what is shown towards the layout for `dt` seconds. Returns whether anything moved.
    ///
    /// The layout itself never depends on the motion. The left and top edges of an element move relative to
    /// its parent and the others relative to those, so content travels along with whatever contains it.
    /// `held` is in the hand of the user and does not lag behind.
    pub fn advance(&mut self, document: &Document, dt: f64, held: Option<NodeId>) -> bool {
        if self.shown == self.geometry {
            return false;
        }
        // Guides are not drawn.
        let mut shown = self.geometry.clone();
        let index = &self.lowered.problem.index;
        // Parents come before their children, so the frame has moved already.
        for id in self.lowered.roots.iter().flat_map(|root| document.subtree(*root)) {
            let element = document.element(id);
            let (base, parent) = (index[&id] * 4, element.parent.map(|parent| index[&parent] * 4));
            if held == Some(id) {
                // `shown` starts as the layout, so its edges are there already.
                self.velocity[base..base + 4].fill(0.0);
                continue;
            }
            let inertia = element.material.mass / (dt * dt);
            let decay = (-element.material.damping * dt).exp();
            for edge in 0..4 {
                let v = base + edge;
                let frame = if edge < 2 { parent.map(|parent| parent + edge) } else { Some(v - 2) };
                let relative = |x: &[f64]| x[v] - frame.map_or(0.0, |frame| x[frame]);
                let (from, to) = (relative(&self.shown), relative(&self.geometry));
                let goal = from + self.velocity[v] * decay;
                let now = (inertia * goal + PULL * to) / (inertia + PULL);
                self.velocity[v] = now - from;
                shown[v] = now + frame.map_or(0.0, |frame| shown[frame]);
            }
        }
        self.shown = shown;
        let has_arrived = std::iter::zip(&self.shown, &self.geometry).all(|(a, b)| (a - b).abs() < ARRIVED)
            && self.velocity.iter().all(|velocity| velocity.abs() < ARRIVED);
        if has_arrived {
            self.arrive();
        }
        true
    }

    /// Shows the layout without moving there.
    pub fn arrive(&mut self) {
        self.shown.clone_from(&self.geometry);
        self.velocity.fill(0.0);
        self.is_placed = true;
    }
}

/// Everything a plan is made from.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct Structure {
    pub variables: usize,
    pub rows: Vec<([u32; 4], [u32; 4], u32)>,
    /// Container, placed nodes and height row of every flow.
    pub flows: Vec<(u32, Vec<u32>, u32)>,
}

impl Structure {
    pub fn of(problem: &Problem) -> Structure {
        let row = |row: &Row| (row.variables, row.coefficients.map(|c| (c as f32).to_bits()), row.alternatives);
        let flows = problem.flows.iter().map(|flow| {
            let nodes = problem.flow_items[flow.items.clone()].iter().map(|item| item.node).collect();
            (flow.node, nodes, flow.height_row)
        });
        Structure { variables: problem.initial.len(), rows: problem.rows.iter().map(row).collect(), flows: flows.collect() }
    }
}

/// What an edit did to the parts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changes {
    pub removed: BTreeSet<NodeId>,
    /// Those that are also removed replace the old part.
    pub added: BTreeSet<NodeId>,
    /// Same structure as before, so plan and state still fit.
    pub revalued: BTreeSet<NodeId>,
}

impl Changes {
    /// Adds changes that were made after these.
    pub fn extend(&mut self, later: Changes) {
        for key in later.removed {
            self.revalued.remove(&key);
            // What was added in between never existed for whoever sees only the sum.
            if !self.added.remove(&key) {
                self.removed.insert(key);
            }
        }
        self.added.extend(later.added);
        self.revalued.extend(later.revalued.into_iter().filter(|key| !self.added.contains(key)));
    }
}

#[derive(Default)]
pub struct Parts {
    /// By the smallest of their roots.
    pub parts: BTreeMap<NodeId, Part>,
    /// The part of every root.
    pub keys: HashMap<NodeId, NodeId>,
    /// Equal parts, such as cards on a board, share one plan.
    pub plans: HashMap<Structure, Arc<Plan>>,
}

impl Parts {
    pub fn key_of(&self, document: &Document, id: NodeId) -> NodeId {
        self.keys[&document.root_of(id)]
    }

    pub fn part_of(&self, document: &Document, id: NodeId) -> &Part {
        &self.parts[&self.key_of(document, id)]
    }

    /// Compiles what changed. `edited` are the roots of all elements that differ from the last time.
    pub fn update(&mut self, document: &Document, edited: &BTreeSet<NodeId>, shaper: &dyn Shaper) -> Changes {
        self.keys = join_roots(document);
        let mut groups: BTreeMap<NodeId, (Vec<NodeId>, Vec<Constraint>)> = BTreeMap::new();
        for root in &document.roots {
            groups.entry(self.keys[root]).or_default().0.push(*root);
        }
        for constraint in document.constraints.values() {
            let key = self.key_of(document, constraint.rule.nodes()[0]);
            groups.get_mut(&key).expect("every root has a group").1.push(*constraint);
        }
        groups.values_mut().for_each(|(roots, _)| roots.sort_unstable());

        let is_current = |key: &NodeId, part: &Part| {
            groups.get(key).is_some_and(|(roots, constraints)| {
                let lowered = &part.lowered;
                let authored = &lowered.problem.constraints[lowered.generated..];
                *roots == lowered.roots && constraints == authored && roots.iter().all(|root| !edited.contains(root))
            })
        };
        let mut old: BTreeMap<NodeId, Part> = self.parts.extract_if(.., |key, part| !is_current(key, part)).collect();
        // Elements stay where they are, also when they move to another part.
        let mut places: HashMap<NodeId, [[f64; 4]; 2]> = HashMap::new();
        for part in old.values() {
            for (node, id) in part.lowered.problem.nodes.iter().enumerate().filter(|(_, id)| **id < FIRST_GUIDE) {
                let place = |x: &[f64]| std::array::from_fn(|edge| x[node * 4 + edge]);
                places.insert(*id, [place(&part.geometry), place(&part.shown)]);
            }
        }

        let mut changes = Changes::default();
        for (key, (roots, constraints)) in groups {
            if self.parts.contains_key(&key) {
                continue;
            }
            let lowered = lower_part(document, &roots, &constraints, shaper);
            let structure_fits = |part: &Part| lowered.problem.has_structure_of(&part.lowered.problem);
            if old.get(&key).is_some_and(structure_fits) {
                let part = old.remove(&key).expect("just looked at");
                self.parts.insert(key, Part { lowered, is_warm: true, ..part });
                changes.revalued.insert(key);
                continue;
            }
            let plan = self.plans.entry(Structure::of(&lowered.problem)).or_insert_with(|| Arc::new(Plan::new(&lowered.problem)));
            let mut x = estimate(document, &lowered);
            let mut shown = x.clone();
            let mut is_warm = false;
            for (node, id) in lowered.problem.nodes.iter().enumerate() {
                if let Some([solved, seen]) = places.get(id) {
                    x[node * 4..node * 4 + 4].copy_from_slice(solved);
                    shown[node * 4..node * 4 + 4].copy_from_slice(seen);
                    is_warm = true;
                }
            }
            let geometry = x.clone();
            let state = State::at(&lowered.problem, x);
            let part = Part {
                geometry,
                velocity: vec![0.0; shown.len()],
                shown,
                is_placed: is_warm,
                forces: vec![0.0; lowered.problem.rows.len()],
                plan: plan.clone(),
                state,
                lowered,
                is_warm,
            };
            self.parts.insert(key, part);
            changes.added.insert(key);
        }
        changes.removed = old.into_keys().collect();
        self.plans.retain(|_, plan| Arc::strong_count(plan) > 1);
        changes
    }

    pub fn is_warm(&self) -> bool {
        self.parts.values().any(|part| part.is_warm)
    }

    /// Puts warm parts back to where they would start in a document that was just opened. Some layouts can
    /// rest in more than one place, and this way equal documents always come to rest in the same one.
    pub fn restart(&mut self, document: &Document) -> Changes {
        let mut restarted = BTreeSet::new();
        for (key, part) in self.parts.iter_mut().filter(|(_, part)| part.is_warm) {
            part.state = State::at(&part.lowered.problem, estimate(document, &part.lowered));
            part.is_warm = false;
            restarted.insert(*key);
        }
        Changes { removed: restarted.clone(), added: restarted, revalued: BTreeSet::new() }
    }
}

/// Numbers the part of every root by its smallest root.
pub fn join_roots(document: &Document) -> HashMap<NodeId, NodeId> {
    let mut roots = document.roots.clone();
    roots.sort_unstable();
    let place = |root: NodeId| roots.binary_search(&root).expect("roots are listed") as u32;
    let mut parents: Vec<u32> = (0..roots.len() as u32).collect();
    for constraint in document.constraints.values() {
        let nodes = constraint.rule.nodes();
        let first = place(document.root_of(nodes[0]));
        for node in &nodes[1..] {
            let (a, b) = (find_root(&mut parents, first), find_root(&mut parents, place(document.root_of(*node))));
            parents[a.max(b) as usize] = a.min(b);
        }
    }
    (0..roots.len()).map(|i| (roots[i], roots[find_root(&mut parents, i as u32) as usize])).collect()
}
