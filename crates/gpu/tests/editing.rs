//! Property test: a document that is edited step by step always has the layout it would have if it was
//! compiled from scratch, and parts that an edit does not touch are not solved again.

use layout_engine::constraint::{Axis, Constraint, NodeId, Relation, Rule, Strength, anchor};
use layout_engine::cpu::{Settings, State, solve};
use layout_engine::document::{Document, Element, Extent};
use layout_engine::lower::{FixedWidthShaper, lower_part};
use layout_engine::parts::Parts;
use layout_engine::plan::Plan;
use layout_engine::scenes::board;
use layout_gpu::solver::{GpuSolver, Pipelines, Solved};
use std::collections::BTreeSet;

pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) % limit as u64) as usize
    }
}

/// Changes something about a random card. Every kind of edit changes the structure in another way.
pub fn edit(document: &mut Document, random: &mut Random) {
    let root = document.roots[random.next(document.roots.len())];
    let children = document.element(root).children.clone();
    match random.next(9) {
        0 if document.element(root).text.is_none() => {
            document.add(Some(root), Element { size: [Extent::px(60.0), Extent::px(24.0)], ..Element::new("New") });
        }
        1 => {
            let element = Element { size: [Extent::px(80.0); 2], ..Element::new("New card") };
            document.add(None, element);
        }
        2 if document.roots.len() > 4 => document.remove(root),
        3 if !children.is_empty() => document.remove(children[random.next(children.len())]),
        4 if !children.is_empty() => document.reparent(children[0], None, None),
        5 => {
            let other = document.roots[random.next(document.roots.len())];
            if other != root && !document.element(other).children.is_empty() {
                // Contents that overflow can rest in more than one place, so there is nothing to compare.
                document.element_mut(root).size[0] = Extent::CONTENT;
                document.reparent(root, Some(other), None);
                document.constraints.retain(|_, constraint| !constraint.rule.nodes().contains(&root));
            }
        }
        6 => {
            let width = 260.0 + random.next(100) as f64;
            document.element_mut(root).size[0] = if random.next(3) == 0 { Extent::CONTENT } else { Extent::px(width) };
        }
        7 if !children.is_empty() => {
            let extent = &mut document.element_mut(children[random.next(children.len())]).size[0];
            *extent = if *extent == Extent::HUG { Extent::CONTENT } else { Extent::HUG };
        }
        _ => {
            // Joins two cards into one part, or separates those joined first.
            let other = document.roots[random.next(document.roots.len())];
            let is_free = |id: NodeId| document.constraints.values().all(|c| !c.rule.nodes().contains(&id));
            if other != root && is_free(root) {
                let [a, b] = [root, other].map(|id| anchor(id, Axis::Y, 0.0));
                let rule = Rule::Place { a, b, offset: 40.0, relation: Relation::AtLeast };
                document.constrain(Constraint { rule, strength: Strength::Required });
            } else {
                document.constraints.pop_first();
            }
        }
    }
}

pub fn keys(parts: &Parts) -> Vec<NodeId> {
    parts.parts.keys().copied().collect()
}

/// Compares the geometry of all parts with a document that is compiled and solved from scratch.
pub fn assert_up_to_date(document: &Document, parts: &Parts, solved: &[(Vec<f64>, Vec<f64>)], when: &str) {
    for (key, (geometry, _)) in keys(parts).iter().zip(solved) {
        let lowered = &parts.parts[key].lowered;
        let is_own = |constraint: &&Constraint| parts.key_of(document, constraint.rule.nodes()[0]) == *key;
        let constraints: Vec<Constraint> = document.constraints.values().filter(is_own).copied().collect();
        let fresh = lower_part(document, &lowered.roots, &constraints, &FixedWidthShaper);
        assert!(*lowered == fresh, "{when}: part {key} is out of date");
        let problem = &fresh.problem;
        let reference = solve(problem, &Plan::new(problem), &mut State::new(problem), Settings::REST);
        for (node, id) in problem.nodes.iter().enumerate().filter(|(_, id)| document.elements.contains_key(id)) {
            for v in node * 4..node * 4 + 4 {
                let difference = (geometry[v] - reference.x[v]).abs();
                assert!(difference < 0.01, "{when}: element {id} is off by {difference} px");
            }
        }
    }
}

#[test]
fn editing_matches_starting_over() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).expect("a GPU adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).expect("a GPU device");
    let pipelines = Pipelines::new(&device);
    for seed in 0..8 {
        let mut random = Random(seed);
        let mut document = board(12);
        let mut parts = Parts::default();
        let mut solver = GpuSolver::new(&device, &pipelines, Settings::REST);
        let mut before = Document::default();
        for step in 0..60 {
            let edited = document.changed_roots(&before);
            let changes = parts.update(&document, &edited, &FixedWidthShaper);
            solver.apply(&device, &queue, &pipelines, &parts, &changes);
            let Solved { report, geometry: solved } = solver.solve(&device, &queue, &pipelines);
            assert!(report.converged, "seed {seed}, step {step}: did not converge");
            for key in &report.solved {
                let is_touched = changes.added.contains(key) || changes.revalued.contains(key);
                assert!(is_touched, "seed {seed}, step {step}: part {key} was solved again");
            }
            for (key, (x, forces)) in report.solved.iter().zip(solved) {
                let part = parts.parts.get_mut(key).expect("solved parts exist");
                (part.state.x, part.geometry, part.forces) = (x.clone(), x, forces);
            }

            assert_up_to_date(&document, &parts, &solver.read(&device, &queue, &keys(&parts)), &format!("seed {seed}, step {step}"));
            before = document.clone();
            edit(&mut document, &mut random);
        }
    }
}

/// The solver only hears of edits after it has finished, and must not miss any of them.
#[test]
fn edits_during_a_solve_are_not_lost() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).expect("a GPU adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).expect("a GPU device");
    let pipelines = Pipelines::new(&device);
    for seed in 0..8 {
        let mut random = Random(seed);
        let mut document = board(12);
        let mut parts = Parts::default();
        let mut solver = GpuSolver::new(&device, &pipelines, Settings::REST);
        let mut waiting = parts.update(&document, &BTreeSet::new(), &FixedWidthShaper);
        for _ in 0..20 {
            solver.apply(&device, &queue, &pipelines, &parts, &std::mem::take(&mut waiting));
            solver.start(&device, &queue, &pipelines);
            for _ in 0..3 {
                let before = document.clone();
                edit(&mut document, &mut random);
                waiting.extend(parts.update(&document, &document.changed_roots(&before), &FixedWidthShaper));
            }
            let Solved { report, geometry } = solver.finish(&device, &queue, &pipelines);
            for (key, (x, forces)) in report.solved.iter().zip(geometry).filter(|(key, _)| !waiting.removed.contains(key)) {
                let part = parts.parts.get_mut(key).expect("only removed parts are gone");
                (part.state.x, part.geometry, part.forces) = (x.clone(), x, forces);
            }
        }
        solver.apply(&device, &queue, &pipelines, &parts, &waiting);
        assert!(solver.solve(&device, &queue, &pipelines).report.converged, "seed {seed}: did not converge");
        assert_up_to_date(&document, &parts, &solver.read(&device, &queue, &keys(&parts)), &format!("seed {seed}"));
    }
}
