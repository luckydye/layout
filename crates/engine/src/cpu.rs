//! Reference solver. Double precision, deterministic, and the definition of a correct result.

use crate::plan::Plan;
use crate::problem::{Flow, FlowItem, NONE, Problem, REQUIRED_COMPLIANCE};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub max_steps: usize,
    /// Largest movement in the last step that still counts as settled, in pixels.
    pub tolerance: f64,
    /// Softens rigid rows within one round; the force memory makes up for it across rounds.
    pub softening: f64,
    /// Movement below which a round ends: forces are remembered and lines are broken again.
    pub round_tolerance: f64,
    /// Seconds to advance. `None` solves for the resting layout.
    pub time_step: Option<f64>,
}

impl Settings {
    pub const REST: Settings = Settings { max_steps: 200, tolerance: 1e-6, softening: 1e-3, round_tolerance: 1e-1, time_step: None };
}

/// Curvature added to every variable so unconstrained ones stay where they are.
pub const REGULARISATION: f64 = 1e-9;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub x: Vec<f64>,
    /// Positions one time step earlier.
    pub previous: Vec<f64>,
    /// Force of every row at the end of the last round.
    pub forces: Vec<f64>,
}

impl State {
    pub fn new(problem: &Problem) -> State {
        State { x: problem.initial.clone(), previous: problem.initial.clone(), forces: vec![0.0; problem.rows.len()] }
    }

    /// Starts at rest with the given geometry.
    pub fn at(problem: &Problem, x: Vec<f64>) -> State {
        State { previous: x.clone(), x, ..State::new(problem) }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Step {
    /// Largest change of any edge the step asked for, before the line search shortened it.
    pub movement: f64,
    /// Largest violation of a required constraint before the step.
    pub violation: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Solution {
    pub x: Vec<f64>,
    pub forces: Vec<f64>,
    /// Position of every flow item relative to its container.
    pub flow_positions: Vec<[f64; 2]>,
    pub steps: Vec<Step>,
    pub converged: bool,
}

pub fn row_errors(problem: &Problem, targets: &[f64], x: &[f64]) -> Vec<f64> {
    problem.rows.iter().zip(targets).map(|(row, target)| row.measure(x) - target).collect()
}

/// A separation acts only through its least violated direction.
pub fn is_selected(problem: &Problem, errors: &[f64], row: usize) -> bool {
    let first = problem.rows[row].alternatives;
    if first == NONE {
        return true;
    }
    let group = first as usize..first as usize + 4;
    let best = group.rev().max_by(|a, b| errors[*a].total_cmp(&errors[*b])).expect("four rows");
    best == row
}

/// Breaks the items of a flow into lines within `width`, passes their positions from the corner of the
/// container to `place`, and returns the height including padding.
pub fn break_lines(
    problem: &Problem,
    flow: &Flow,
    width: f64,
    size_of: impl Fn(&FlowItem) -> [f64; 2],
    mut place: impl FnMut(usize, [f64; 2]),
) -> f64 {
    let [start, above, end, below] = flow.padding;
    // The slack keeps content that defines its own container width on one line.
    let available = width - start - end + 0.01;
    let (mut left, mut top, mut line_height) = (0.0, 0.0, 0.0_f64);
    for i in flow.items.clone() {
        let item = &problem.flow_items[i];
        let size = size_of(item);
        if item.forced_break || (left > 0.0 && left + size[0] > available) {
            top += line_height + flow.gap[1];
            left = 0.0;
            line_height = 0.0;
        }
        place(i, [start + left, above + top]);
        left += size[0] + flow.gap[0];
        line_height = line_height.max(size[1]);
    }
    above + top + line_height + below
}

/// Breaks lines at the current container width and writes the resulting row targets.
pub fn flow(problem: &Problem, flow: &Flow, x: &[f64], targets: &mut [f64], positions: &mut [[f64; 2]]) {
    let extent = |node: u32| {
        let base = node as usize * 4;
        [x[base + 2] - x[base], x[base + 3] - x[base + 1]]
    };
    let size_of = |item: &FlowItem| if item.node == NONE { item.size } else { extent(item.node) };
    let height = break_lines(problem, flow, extent(flow.node)[0], size_of, |i, position| {
        positions[i] = position;
        let rows = problem.flow_items[i].position_rows;
        if rows != NONE {
            targets[rows as usize] = position[0];
            targets[rows as usize + 1] = position[1];
        }
    });
    targets[flow.height_row as usize] = height;
}

pub fn solve(problem: &Problem, plan: &Plan, state: &mut State, settings: Settings) -> Solution {
    let count = problem.initial.len();
    assert_eq!(state.x.len(), count, "state belongs to another problem");
    let mut targets: Vec<f64> = problem.rows.iter().map(|row| row.target).collect();
    let mut solution = Solution {
        flow_positions: vec![[0.0; 2]; problem.flow_items.len()],
        ..Solution::default()
    };
    let mut values = vec![0.0; plan.entries.len()];
    let mut change = vec![0.0; count];
    let inertia: Vec<(f64, f64)> = (0..count)
        .map(|v| match settings.time_step {
            None => (0.0, 0.0),
            Some(dt) => {
                let velocity = (state.x[v] - state.previous[v]) * (-problem.damping[v] * dt).exp();
                (problem.mass[v] / (dt * dt), state.x[v] + velocity)
            }
        })
        .collect();
    let start = state.x.clone();

    let respond = |i: usize, error: f64, remembered: f64| {
        let row = &problem.rows[i];
        let force = (remembered * settings.softening - error) / (row.compliance + settings.softening);
        (force.clamp(row.force_min, row.force_max), force > row.force_min && force < row.force_max)
    };
    let mut starts_round = vec![true; plan.islands.len()];
    let mut is_done = vec![false; plan.islands.len()];
    let mut errors = vec![0.0; problem.rows.len()];
    let mut forces = vec![0.0; problem.rows.len()];
    let mut stiffness = vec![0.0; problem.rows.len()];

    while solution.steps.len() < settings.max_steps && !solution.converged {
        let is_first_step = solution.steps.is_empty();
        for line in &problem.flows {
            let island = plan.variable_island[line.node as usize * 4] as usize;
            if starts_round[island] && !is_done[island] {
                flow(problem, line, &state.x, &mut targets, &mut solution.flow_positions);
            }
        }
        for (i, row) in problem.rows.iter().enumerate() {
            if !is_done[plan.row_island[i] as usize] {
                errors[i] = row.measure(&state.x) - targets[i];
            }
        }
        let mut step = Step::default();
        for (i, row) in problem.rows.iter().enumerate() {
            let island = plan.row_island[i] as usize;
            if is_done[island] {
                continue;
            }
            let selected = is_selected(problem, &errors, i);
            if starts_round[island] && !is_first_step {
                state.forces[i] = if selected { respond(i, errors[i], state.forces[i]).0 } else { 0.0 };
            }
            (forces[i], stiffness[i]) = (0.0, 0.0);
            if !selected {
                continue;
            }
            let (force, is_active) = respond(i, errors[i], state.forces[i]);
            forces[i] = force;
            if is_active {
                stiffness[i] = 1.0 / (row.compliance + settings.softening);
            }
            if row.compliance == REQUIRED_COMPLIANCE && row.force_max.is_infinite() {
                let violation = if row.force_min == 0.0 { -errors[i] } else { errors[i].abs() };
                step.violation = step.violation.max(violation);
            }
        }

        for (i, entry) in plan.entries.iter().enumerate() {
            if is_done[entry.island as usize] {
                continue;
            }
            let source = if entry.is_force { &forces } else { &stiffness };
            let mut value = 0.0;
            if let Some(v) = entry.variable {
                let (weight, goal) = inertia[v as usize];
                value += match entry.is_force {
                    true => weight * (goal - state.x[v as usize]),
                    false => weight + REGULARISATION,
                };
            }
            for partial in &plan.partials[entry.partials.clone()] {
                value += values[*partial as usize];
            }
            for a in &plan.assembly[entry.assembly.clone()] {
                value += source[a.row as usize] * a.coefficient;
            }
            for [left, right, pivot] in &plan.updates[entry.updates.clone()] {
                value -= values[*left as usize] * values[*right as usize] / values[*pivot as usize];
            }
            values[i] = value;
        }
        for s in &plan.substitutions {
            if is_done[plan.variable_island[s.variable as usize] as usize] {
                continue;
            }
            let mut value = values[s.force as usize];
            for [entry, v] in &plan.terms[s.terms.clone()] {
                value -= values[*entry as usize] * change[*v as usize];
            }
            change[s.variable as usize] = value / values[s.diagonal as usize];
        }

        for (i, island) in plan.islands.iter().enumerate() {
            if is_done[i] {
                continue;
            }
            let chunks = &plan.chunks[island.chunks.clone()];
            let rows = || chunks.iter().flat_map(|chunk| &plan.row_order[chunk.rows.clone()]).map(|r| *r as usize);
            let variables =
                || chunks.iter().flat_map(|chunk| &plan.variable_order[chunk.variables.clone()]).map(|v| *v as usize);
            // The energy is convex, so its slope along the step only rises: stop where it reaches zero.
            let slopes: Vec<(usize, f64)> = rows()
                .filter(|r| is_selected(problem, &errors, *r))
                .map(|r| (r, problem.rows[r].measure(&change)))
                .collect();
            let slope = |t: f64| {
                let rows: f64 = slopes
                    .iter()
                    .map(|(r, slope)| -respond(*r, errors[*r] + t * slope, state.forces[*r]).0 * slope)
                    .sum();
                let bodies: f64 = variables()
                    .map(|v| {
                        let pull = inertia[v].0 * (state.x[v] + t * change[v] - inertia[v].1);
                        (pull + REGULARISATION * t * change[v]) * change[v]
                    })
                    .sum();
                rows + bodies
            };
            let mut length = 1.0;
            if slope(1.0) > 0.0 {
                let (mut low, mut high) = (0.0, 1.0);
                for _ in 0..50 {
                    length = 0.5 * (low + high);
                    if slope(length) > 0.0 { high = length } else { low = length }
                }
            }
            let mut movement = 0.0_f64;
            for v in variables() {
                state.x[v] += length * change[v];
                movement = movement.max(change[v].abs());
            }
            assert!(movement.is_finite(), "solver diverged");
            step.movement = step.movement.max(movement);
            // A row still pushing away from an error it has already overshot is not at rest.
            let is_balanced = rows().all(|r| forces[r] * errors[r] <= 0.0 || errors[r].abs() <= settings.tolerance);
            is_done[i] = starts_round[i] && !is_first_step && movement <= settings.tolerance && is_balanced;
            starts_round[i] = movement <= settings.round_tolerance;
        }
        solution.steps.push(step);
        solution.converged = is_done.iter().all(|done| *done);
    }
    solution.forces = forces;
    state.previous = start;
    solution.x = state.x.clone();
    solution
}
