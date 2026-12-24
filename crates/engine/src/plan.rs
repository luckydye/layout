//! Turns the row structure into a schedule both solvers execute.
//!
//! Each solver step factorises `rows^T * stiffness * rows`. The elimination order is chosen so that
//! many variables are eliminated at once; everything inside one level is independent, so a chain of
//! n elements needs about log(n) levels. The plan depends on structure only, never on values.

use crate::problem::{NONE, Problem};
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

/// Sums longer than this are split into partial sums that run in parallel.
pub const LONGEST_SUM: usize = 64;
/// Fewest rows or variables per chunk. Large islands use larger chunks to keep their number low.
pub const SMALLEST_CHUNK: usize = 128;

/// Islands with at most this many rows are solved start to finish by one GPU workgroup.
pub const COMPACT_ROWS: usize = 3_000;

/// A part of the document that shares no constraint with the rest. Islands settle independently.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Island {
    pub is_compact: bool,
    pub chunks: Range<usize>,
    /// Into `Plan::row_order`.
    pub rows: Range<usize>,
    /// Into `Plan::variable_order`.
    pub variables: Range<usize>,
    /// Into `Plan::flow_order`.
    pub flows: Range<usize>,
    /// Own schedule of a compact island. Other islands share the one in `Plan`.
    pub factor_levels: Vec<Range<usize>>,
    pub substitution_levels: Vec<Range<usize>>,
}

/// A slice of an island's rows and variables that one worker sums up.
#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    pub island: u32,
    /// Into `Plan::row_order`.
    pub rows: Range<usize>,
    /// Into `Plan::variable_order`.
    pub variables: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub island: u32,
    /// Partial sums to add, as indices into `Plan::partials`.
    pub partials: Range<usize>,
    pub assembly: Range<usize>,
    pub updates: Range<usize>,
    /// Set on diagonal entries and on right-hand-side entries, but not on their partial sums.
    pub variable: Option<u32>,
    pub is_force: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Assembly {
    pub row: u32,
    pub coefficient: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Substitution {
    pub variable: u32,
    pub diagonal: u32,
    pub force: u32,
    pub terms: Range<usize>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub islands: Vec<Island>,
    pub chunks: Vec<Chunk>,
    pub row_order: Vec<u32>,
    pub variable_order: Vec<u32>,
    pub flow_order: Vec<u32>,
    pub row_island: Vec<u32>,
    pub variable_island: Vec<u32>,
    /// Entry indices.
    pub partials: Vec<u32>,
    /// Factor entries, grouped by level. Forward substitution is part of them.
    pub entries: Vec<Entry>,
    pub assembly: Vec<Assembly>,
    /// `[left entry, right entry, diagonal entry]`, subtracting `left * right / diagonal`.
    pub updates: Vec<[u32; 3]>,
    /// Schedule of all islands that are not compact.
    pub factor_levels: Vec<Range<usize>>,
    pub substitutions: Vec<Substitution>,
    /// `[entry, variable]`.
    pub terms: Vec<[u32; 2]>,
    /// In execution order, so the last eliminated variable comes first.
    pub substitution_levels: Vec<Range<usize>>,
}

/// Eliminates independent low-degree variables in rounds. Returns `(variable, level, later neighbours)`.
pub fn eliminate(problem: &Problem) -> Vec<(u32, usize, Vec<u32>)> {
    let count = problem.initial.len();
    let mut neighbours = vec![BTreeSet::new(); count];
    for row in &problem.rows {
        for (a, _) in active_terms(&row.variables, &row.coefficients) {
            for (b, _) in active_terms(&row.variables, &row.coefficients) {
                if a != b {
                    neighbours[a as usize].insert(b);
                }
            }
        }
    }
    let mut order = Vec::with_capacity(count);
    let mut level = vec![0; count];
    let mut remaining: Vec<u32> = (0..count as u32).collect();
    while !remaining.is_empty() {
        remaining.sort_by_key(|v| (neighbours[*v as usize].len(), *v));
        let limit = neighbours[remaining[0] as usize].len() + 2;
        let mut blocked = vec![false; count];
        let mut chosen = vec![false; count];
        for v in &remaining {
            if neighbours[*v as usize].len() > limit {
                break;
            }
            if blocked[*v as usize] {
                continue;
            }
            chosen[*v as usize] = true;
            for n in &neighbours[*v as usize] {
                blocked[*n as usize] = true;
            }
        }
        for v in remaining.iter().filter(|v| chosen[**v as usize]) {
            let later: Vec<u32> = std::mem::take(&mut neighbours[*v as usize]).into_iter().collect();
            for a in &later {
                let set = &mut neighbours[*a as usize];
                set.remove(v);
                set.extend(later.iter().filter(|b| *b != a));
                level[*a as usize] = level[*a as usize].max(level[*v as usize] + 1);
            }
            order.push((*v, level[*v as usize], later));
        }
        remaining.retain(|v| !chosen[*v as usize]);
    }
    order.sort_by_key(|(v, level, _)| (*level, *v));
    order
}

pub fn find_root(parents: &mut [u32], mut v: u32) -> u32 {
    while parents[v as usize] != v {
        parents[v as usize] = parents[parents[v as usize] as usize];
        v = parents[v as usize];
    }
    v
}

/// Numbers the island of every variable and returns the island count.
pub fn find_islands(problem: &Problem) -> (Vec<u32>, usize) {
    let mut parents: Vec<u32> = (0..problem.initial.len() as u32).collect();
    let mut join = |a: u32, b: u32| {
        let (a, b) = (find_root(&mut parents, a), find_root(&mut parents, b));
        parents[a as usize] = b;
    };
    for row in &problem.rows {
        let terms = active_terms(&row.variables, &row.coefficients);
        for (v, _) in &terms {
            join(terms[0].0, *v);
        }
        if row.alternatives != NONE {
            let first = &problem.rows[row.alternatives as usize];
            join(terms[0].0, active_terms(&first.variables, &first.coefficients)[0].0);
        }
    }
    for flow in &problem.flows {
        let placed = problem.flow_items[flow.items.clone()].iter().map(|item| item.node).filter(|node| *node != NONE);
        for node in placed.chain([flow.node]) {
            for edge in 0..4 {
                join(flow.node * 4, node * 4 + edge);
            }
        }
    }
    let mut numbers = HashMap::new();
    let islands = (0..parents.len() as u32)
        .map(|v| {
            let next = numbers.len() as u32;
            *numbers.entry(find_root(&mut parents, v)).or_insert(next)
        })
        .collect();
    (islands, numbers.len())
}

/// Sorts `0..owners.len()` by owner. Returns the order and where each owner's part starts.
pub fn group_by_island(owners: &[u32], count: usize) -> (Vec<u32>, Vec<usize>) {
    let mut starts = vec![0; count + 1];
    for owner in owners {
        starts[*owner as usize + 1] += 1;
    }
    for i in 0..count {
        starts[i + 1] += starts[i];
    }
    let mut next = starts.clone();
    let mut order = vec![0; owners.len()];
    for (i, owner) in owners.iter().enumerate() {
        order[next[*owner as usize]] = i as u32;
        next[*owner as usize] += 1;
    }
    (order, starts)
}

pub fn active_terms(variables: &[u32; 4], coefficients: &[f64; 4]) -> Vec<(u32, f64)> {
    (0..4).filter(|i| coefficients[*i] != 0.0).map(|i| (variables[i], coefficients[i])).collect()
}

impl Plan {
    pub fn new(problem: &Problem) -> Plan {
        let (variable_island, island_count) = find_islands(problem);
        let row_island: Vec<u32> = problem
            .rows
            .iter()
            .map(|row| variable_island[active_terms(&row.variables, &row.coefficients)[0].0 as usize])
            .collect();
        let (row_order, row_starts) = group_by_island(&row_island, island_count);
        let (variable_order, variable_starts) = group_by_island(&variable_island, island_count);
        let flow_island: Vec<u32> = problem.flows.iter().map(|flow| variable_island[flow.node as usize * 4]).collect();
        let (flow_order, flow_starts) = group_by_island(&flow_island, island_count);
        let mut plan = Plan { row_order, variable_order, flow_order, row_island, variable_island, ..Plan::default() };
        for i in 0..island_count {
            let (rows, variables) = (row_starts[i]..row_starts[i + 1], variable_starts[i]..variable_starts[i + 1]);
            let longest = rows.len().max(variables.len());
            let size = SMALLEST_CHUNK.max((longest as f64).sqrt() as usize);
            let first = plan.chunks.len();
            for at in (0..longest).step_by(size) {
                let slice = |range: &Range<usize>| {
                    (range.start + at).min(range.end)..(range.start + at + size).min(range.end)
                };
                plan.chunks.push(Chunk { island: i as u32, rows: slice(&rows), variables: slice(&variables) });
            }
            plan.islands.push(Island {
                is_compact: rows.len() <= COMPACT_ROWS,
                chunks: first..plan.chunks.len(),
                rows,
                variables,
                flows: flow_starts[i]..flow_starts[i + 1],
                ..Island::default()
            });
        }

        // Compact islands are contiguous, all others are interleaved level by level.
        let mut order = eliminate(problem);
        let group_of = |v: u32, level: usize| {
            let island = plan.variable_island[v as usize];
            if plan.islands[island as usize].is_compact { (Some(island), level) } else { (None, level) }
        };
        let mut groups: Vec<_> = order.iter().map(|(v, level, _)| group_of(*v, *level)).collect();
        order.sort_by_key(|(v, level, _)| (group_of(*v, *level), *v));
        groups.sort();
        let groups: Vec<(Option<u32>, usize)> = groups.chunk_by(|a, b| a == b).map(|run| (run[0].0, run.len())).collect();
        let mut rank = vec![0; order.len()];
        for (position, (v, _, _)) in order.iter().enumerate() {
            rank[*v as usize] = position;
        }

        // Columns are contiguous: diagonal, right-hand side, then the later neighbours.
        let mut lookup = HashMap::new();
        let mut diagonal = vec![0u32; order.len()];
        let mut variables = vec![];
        for (v, _, later) in &order {
            diagonal[*v as usize] = variables.len() as u32;
            variables.extend([(Some(*v), false), (Some(*v), true)]);
            for n in later {
                lookup.insert((*n, *v), variables.len() as u32);
                variables.push((None, false));
            }
        }

        let mut assembly = vec![vec![]; variables.len()];
        for (r, row) in problem.rows.iter().enumerate() {
            let terms = active_terms(&row.variables, &row.coefficients);
            for (a, ca) in &terms {
                let row = r as u32;
                assembly[diagonal[*a as usize] as usize + 1].push(Assembly { row, coefficient: *ca });
                for (b, cb) in &terms {
                    let entry = match rank[*a as usize].cmp(&rank[*b as usize]) {
                        std::cmp::Ordering::Equal => diagonal[*a as usize],
                        std::cmp::Ordering::Greater => lookup[&(*a, *b)],
                        std::cmp::Ordering::Less => continue,
                    };
                    assembly[entry as usize].push(Assembly { row, coefficient: ca * cb });
                }
            }
        }

        let mut updates = vec![vec![]; variables.len()];
        for (v, _, later) in &order {
            let pivot = diagonal[*v as usize];
            for a in later {
                let left = lookup[&(*a, *v)];
                updates[diagonal[*a as usize] as usize].push([left, left, pivot]);
                updates[diagonal[*a as usize] as usize + 1].push([pivot + 1, left, pivot]);
                for b in later.iter().filter(|b| rank[**b as usize] < rank[*a as usize]) {
                    updates[lookup[&(*a, *b)] as usize].push([left, lookup[&(*b, *v)], pivot]);
                }
            }
        }

        // Entries move behind the partial sums they need, so references are renumbered at the end.
        let mut position = vec![0u32; variables.len()];
        let mut column = 0;
        let mut remaining = &order[..];
        for (compact, length) in &groups {
            let (group, rest) = remaining.split_at(*length);
            remaining = rest;
            let mut levels = vec![];
            let owners = group.iter().flat_map(|(v, _, later)| std::iter::repeat_n(*v, later.len() + 2));
            let mut waiting = vec![];
            let mut leaves = vec![];
            for (old, owner) in (column..).zip(owners) {
                let island = plan.variable_island[owner as usize];
                let (assembly, updates) = (std::mem::take(&mut assembly[old]), std::mem::take(&mut updates[old]));
                let is_long = assembly.len().max(updates.len()) > LONGEST_SUM;
                let mut parts = vec![];
                if is_long {
                    let count = assembly.len().max(updates.len()).div_ceil(LONGEST_SUM);
                    let part = |length: usize, i: usize| (i * LONGEST_SUM).min(length)..((i + 1) * LONGEST_SUM).min(length);
                    for i in 0..count {
                        parts.push(leaves.len());
                        let (a, u) = (part(assembly.len(), i), part(updates.len(), i));
                        leaves.push((island, assembly[a].to_vec(), updates[u].to_vec(), variables[old].1));
                    }
                    waiting.push((old, island, vec![], vec![], parts));
                } else {
                    waiting.push((old, island, assembly, updates, parts));
                }
                column += 1;
            }
            if !leaves.is_empty() {
                let start = plan.entries.len();
                for (island, assembly, updates, is_force) in leaves {
                    plan.push_entry(island, assembly, updates, &[], None, is_force);
                }
                levels.push(start..plan.entries.len());
                for (.., parts) in &mut waiting {
                    parts.iter_mut().for_each(|part| *part += start);
                }
                while waiting.iter().any(|(.., parts)| parts.len() > LONGEST_SUM) {
                    let start = plan.entries.len();
                    for (_, island, _, _, parts) in waiting.iter_mut().filter(|(.., parts)| parts.len() > LONGEST_SUM) {
                        let groups = std::mem::take(parts);
                        for group in groups.chunks(LONGEST_SUM) {
                            parts.push(plan.entries.len());
                            plan.push_entry(*island, vec![], vec![], group, None, false);
                        }
                    }
                    levels.push(start..plan.entries.len());
                }
            }
            let start = plan.entries.len();
            for (old, island, assembly, updates, parts) in waiting {
                position[old] = plan.entries.len() as u32;
                let (variable, is_force) = variables[old];
                plan.push_entry(island, assembly, updates, &parts, variable, is_force);
            }
            levels.push(start..plan.entries.len());
            match compact {
                Some(island) => plan.islands[*island as usize].factor_levels.extend(levels),
                None => plan.factor_levels.extend(levels),
            }
        }
        for entry in plan.updates.iter_mut().flatten() {
            *entry = position[*entry as usize];
        }

        let mut remaining = &order[..];
        for (compact, length) in groups.iter().rev() {
            let (rest, group) = remaining.split_at(remaining.len() - length);
            remaining = rest;
            let start = plan.substitutions.len();
            for (v, _, later) in group {
                let first = plan.terms.len();
                plan.terms.extend(later.iter().map(|n| [position[lookup[&(*n, *v)] as usize], *n]));
                plan.substitutions.push(Substitution {
                    variable: *v,
                    diagonal: position[diagonal[*v as usize] as usize],
                    force: position[diagonal[*v as usize] as usize + 1],
                    terms: first..plan.terms.len(),
                });
            }
            let level = start..plan.substitutions.len();
            match compact {
                Some(island) => plan.islands[*island as usize].substitution_levels.push(level),
                None => plan.substitution_levels.push(level),
            }
        }
        plan
    }

    /// Longest dependency chain of any island.
    pub fn depth(&self) -> usize {
        let compact = self.islands.iter().map(|island| island.factor_levels.len()).max().unwrap_or(0);
        compact.max(self.factor_levels.len())
    }

    pub fn push_entry(
        &mut self,
        island: u32,
        assembly: Vec<Assembly>,
        updates: Vec<[u32; 3]>,
        partials: &[usize],
        variable: Option<u32>,
        is_force: bool,
    ) {
        let (a, u, p) = (self.assembly.len(), self.updates.len(), self.partials.len());
        self.assembly.extend(assembly);
        self.updates.extend(updates);
        self.partials.extend(partials.iter().map(|part| *part as u32));
        self.entries.push(Entry {
            island,
            partials: p..self.partials.len(),
            assembly: a..self.assembly.len(),
            updates: u..self.updates.len(),
            variable,
            is_force,
        });
    }
}
