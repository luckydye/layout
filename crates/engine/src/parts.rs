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
    /// Where the last solve ended, or the start if there was none. This is what is on the screen.
    pub geometry: Vec<f64>,
    pub forces: Vec<f64>,
    /// Whether the state goes back to an earlier layout, and with it to the edits that led there.
    pub is_warm: bool,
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
        let mut places: HashMap<NodeId, [f64; 4]> = HashMap::new();
        for part in old.values() {
            for (node, id) in part.lowered.problem.nodes.iter().enumerate().filter(|(_, id)| **id < FIRST_GUIDE) {
                places.insert(*id, std::array::from_fn(|edge| part.geometry[node * 4 + edge]));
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
            let mut is_warm = false;
            for (node, id) in lowered.problem.nodes.iter().enumerate() {
                if let Some(place) = places.get(id) {
                    x[node * 4..node * 4 + 4].copy_from_slice(place);
                    is_warm = true;
                }
            }
            let geometry = x.clone();
            let state = State::at(&lowered.problem, x);
            let part = Part { geometry, forces: vec![0.0; lowered.problem.rows.len()], plan: plan.clone(), state, lowered, is_warm };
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
