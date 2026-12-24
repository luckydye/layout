//! Turns the row structure into a schedule both solvers execute.
//!
//! Each solver step factorises `rows^T * stiffness * rows`. The elimination order is chosen so that
//! many variables are eliminated at once; everything inside one level is independent, so a chain of
//! n elements needs about log(n) levels. The plan depends on structure only, never on values.

use crate::problem::{NONE, Problem, Row};
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

/// Sums longer than this are split into partial sums that run in parallel.
pub const LONGEST_SUM: usize = 12;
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

pub fn first_variable(row: &Row) -> u32 {
    active_terms(row).next().expect("a row measures something").0
}

/// Eliminates independent low-degree variables in rounds. Returns `(variable, level, later neighbours)`,
/// with variables renumbered by `local` to `0..count`.
pub fn eliminate(problem: &Problem, rows: &[u32], local: &[u32], count: usize) -> Vec<(u32, usize, Vec<u32>)> {
    let mut neighbours = vec![BTreeSet::new(); count];
    for row in rows.iter().map(|r| &problem.rows[*r as usize]) {
        for (a, _) in active_terms(row) {
            for (b, _) in active_terms(row) {
                if a != b {
                    neighbours[local[a as usize] as usize].insert(local[b as usize]);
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
        for (v, _) in active_terms(row) {
            join(first_variable(row), v);
        }
        if row.alternatives != NONE {
            join(first_variable(row), first_variable(&problem.rows[row.alternatives as usize]));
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

pub fn active_terms(row: &Row) -> impl Iterator<Item = (u32, f64)> + Clone + use<> {
    std::iter::zip(row.variables, row.coefficients).filter(|(_, coefficient)| *coefficient != 0.0)
}

/// Everything the schedule of an island depends on. Islands with equal shapes differ only in numbering.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct Shape {
    pub variables: usize,
    /// Variables, bits of the coefficients and first alternative of every row, counted from the island's first.
    pub rows: Vec<([u32; 4], [u32; 4], u32)>,
}

pub fn shape_of(row: &Row, local_rows: &[u32], local_variables: &[u32]) -> ([u32; 4], [u32; 4], u32) {
    let variable = |i: usize| if row.coefficients[i] == 0.0 { NONE } else { local_variables[row.variables[i] as usize] };
    let alternatives = if row.alternatives == NONE { NONE } else { local_rows[row.alternatives as usize] };
    (std::array::from_fn(variable), row.coefficients.map(|c| (c as f32).to_bits()), alternatives)
}

/// How much of each table of a plan is filled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Extents {
    pub entries: usize,
    pub partials: usize,
    pub assembly: usize,
    pub updates: usize,
    pub substitutions: usize,
    pub terms: usize,
}

impl Plan {
    pub fn new(problem: &Problem) -> Plan {
        let (variable_island, island_count) = find_islands(problem);
        let row_island: Vec<u32> = problem
            .rows
            .iter()
            .map(|row| variable_island[first_variable(row) as usize])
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

        // Numbers within the island, or within all islands that are not compact.
        let mut local_rows = vec![0; problem.rows.len()];
        let mut local_variables = vec![0; problem.initial.len()];
        let (mut wide_rows, mut wide_variables) = (vec![], vec![]);
        for island in &plan.islands {
            let (rows, variables) = (&plan.row_order[island.rows.clone()], &plan.variable_order[island.variables.clone()]);
            let (first_row, first_variable) = if island.is_compact { (0, 0) } else { (wide_rows.len(), wide_variables.len()) };
            (first_row as u32..).zip(rows).for_each(|(i, row)| local_rows[*row as usize] = i);
            (first_variable as u32..).zip(variables).for_each(|(i, v)| local_variables[*v as usize] = i);
            if !island.is_compact {
                wide_rows.extend_from_slice(rows);
                wide_variables.extend_from_slice(variables);
            }
        }

        // Compact islands are contiguous, all others are interleaved level by level.
        (plan.factor_levels, plan.substitution_levels) =
            plan.schedule(problem, &wide_rows, &wide_variables, &local_variables);
        let mut planned: HashMap<Shape, (usize, Range<Extents>)> = HashMap::new();
        for i in (0..island_count).filter(|i| row_starts[i + 1] - row_starts[*i] <= COMPACT_ROWS) {
            let rows = plan.row_order[plan.islands[i].rows.clone()].to_vec();
            let variables = plan.variable_order[plan.islands[i].variables.clone()].to_vec();
            let shape = Shape {
                variables: variables.len(),
                rows: rows.iter().map(|r| shape_of(&problem.rows[*r as usize], &local_rows, &local_variables)).collect(),
            };
            if let Some((source, tables)) = planned.get(&shape) {
                plan.repeat(*source, tables.clone(), i, &local_rows, &local_variables);
                continue;
            }
            let start = plan.extents();
            let (factor, substitution) = plan.schedule(problem, &rows, &variables, &local_variables);
            (plan.islands[i].factor_levels, plan.islands[i].substitution_levels) = (factor, substitution);
            planned.insert(shape, (i, start..plan.extents()));
        }
        plan
    }

    pub fn extents(&self) -> Extents {
        Extents {
            entries: self.entries.len(),
            partials: self.partials.len(),
            assembly: self.assembly.len(),
            updates: self.updates.len(),
            substitutions: self.substitutions.len(),
            terms: self.terms.len(),
        }
    }

    /// Appends the schedule of the compact island `source`, found in `tables`, for `target` of the same shape.
    pub fn repeat(
        &mut self,
        source: usize,
        tables: Range<Extents>,
        target: usize,
        local_rows: &[u32],
        local_variables: &[u32],
    ) {
        let (from, to, end) = (tables.start, self.extents(), tables.end);
        let shift = |range: &Range<usize>, from: usize, to: usize| range.start - from + to..range.end - from + to;
        let entry_at = |entry: u32| (entry as usize - from.entries + to.entries) as u32;
        let (first_row, first_variable) = (self.islands[target].rows.start, self.islands[target].variables.start);
        let (row_order, variable_order) = (&self.row_order, &self.variable_order);
        let row_at = |row: u32| row_order[first_row + local_rows[row as usize] as usize];
        let variable_at = |v: u32| variable_order[first_variable + local_variables[v as usize] as usize];

        for i in from.entries..end.entries {
            let entry = &self.entries[i];
            self.entries.push(Entry {
                island: target as u32,
                partials: shift(&entry.partials, from.partials, to.partials),
                assembly: shift(&entry.assembly, from.assembly, to.assembly),
                updates: shift(&entry.updates, from.updates, to.updates),
                variable: entry.variable.map(variable_at),
                is_force: entry.is_force,
            });
        }
        for i in from.substitutions..end.substitutions {
            let substitution = &self.substitutions[i];
            self.substitutions.push(Substitution {
                variable: variable_at(substitution.variable),
                diagonal: entry_at(substitution.diagonal),
                force: entry_at(substitution.force),
                terms: shift(&substitution.terms, from.terms, to.terms),
            });
        }
        self.partials.extend_from_within(from.partials..end.partials);
        self.partials[to.partials..].iter_mut().for_each(|entry| *entry = entry_at(*entry));
        self.assembly.extend_from_within(from.assembly..end.assembly);
        self.assembly[to.assembly..].iter_mut().for_each(|a| a.row = row_at(a.row));
        self.updates.extend_from_within(from.updates..end.updates);
        self.updates[to.updates..].iter_mut().flatten().for_each(|entry| *entry = entry_at(*entry));
        self.terms.extend_from_within(from.terms..end.terms);
        self.terms[to.terms..].iter_mut().for_each(|[entry, v]| (*entry, *v) = (entry_at(*entry), variable_at(*v)));

        let shift_all = |levels: &[Range<usize>], from, to| levels.iter().map(|level| shift(level, from, to)).collect();
        let factor = shift_all(&self.islands[source].factor_levels, from.entries, to.entries);
        let substitution = shift_all(&self.islands[source].substitution_levels, from.substitutions, to.substitutions);
        (self.islands[target].factor_levels, self.islands[target].substitution_levels) = (factor, substitution);
    }

    /// Appends the schedule for these rows and variables, and returns its factor and substitution levels.
    /// `local` holds the position of each variable in `names`.
    pub fn schedule(
        &mut self,
        problem: &Problem,
        rows: &[u32],
        names: &[u32],
        local: &[u32],
    ) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
        let first_update = self.updates.len();
        let (mut factor_levels, mut substitution_levels) = (vec![], vec![]);
        let order = eliminate(problem, rows, local, names.len());
        let mut rank = vec![0; order.len()];
        for (position, (v, _, _)) in order.iter().enumerate() {
            rank[*v as usize] = position;
        }

        // Columns are contiguous: diagonal, right-hand side, then the later neighbours.
        let mut diagonal = vec![0u32; order.len()];
        let mut variables = vec![];
        for (v, _, later) in &order {
            diagonal[*v as usize] = variables.len() as u32;
            let name = Some(names[*v as usize]);
            variables.extend([(name, false), (name, true)]);
            variables.extend(later.iter().map(|_| (None, false)));
        }
        let entry_of = |later: u32, v: u32| {
            let place = order[rank[v as usize]].2.binary_search(&later).expect("neighbours have an entry");
            diagonal[v as usize] + 2 + place as u32
        };

        let mut assembly = vec![vec![]; variables.len()];
        for row in rows {
            let terms = active_terms(&problem.rows[*row as usize]).map(|(v, coefficient)| (local[v as usize], coefficient));
            for (a, ca) in terms.clone() {
                let row = *row;
                assembly[diagonal[a as usize] as usize + 1].push(Assembly { row, coefficient: ca });
                for (b, cb) in terms.clone() {
                    let entry = match rank[a as usize].cmp(&rank[b as usize]) {
                        std::cmp::Ordering::Equal => diagonal[a as usize],
                        std::cmp::Ordering::Greater => entry_of(a, b),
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
                let left = entry_of(*a, *v);
                updates[diagonal[*a as usize] as usize].push([left, left, pivot]);
                updates[diagonal[*a as usize] as usize + 1].push([pivot + 1, left, pivot]);
                for b in later.iter().filter(|b| rank[**b as usize] < rank[*a as usize]) {
                    updates[entry_of(*a, *b) as usize].push([left, entry_of(*b, *v), pivot]);
                }
            }
        }

        // Entries move behind the partial sums they need, so references are renumbered at the end.
        let mut position = vec![0u32; variables.len()];
        let mut column = 0;
        for group in order.chunk_by(|a, b| a.1 == b.1) {
            let owners = group.iter().flat_map(|(v, _, later)| std::iter::repeat_n(names[*v as usize], later.len() + 2));
            let mut waiting = vec![];
            let mut leaves = vec![];
            for (old, owner) in (column..).zip(owners) {
                let island = self.variable_island[owner as usize];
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
                let start = self.entries.len();
                for (island, assembly, updates, is_force) in leaves {
                    self.push_entry(island, assembly, updates, &[], None, is_force);
                }
                factor_levels.push(start..self.entries.len());
                for (.., parts) in &mut waiting {
                    parts.iter_mut().for_each(|part| *part += start);
                }
                while waiting.iter().any(|(.., parts)| parts.len() > LONGEST_SUM) {
                    let start = self.entries.len();
                    for (_, island, _, _, parts) in waiting.iter_mut().filter(|(.., parts)| parts.len() > LONGEST_SUM) {
                        let groups = std::mem::take(parts);
                        for group in groups.chunks(LONGEST_SUM) {
                            parts.push(self.entries.len());
                            self.push_entry(*island, vec![], vec![], group, None, false);
                        }
                    }
                    factor_levels.push(start..self.entries.len());
                }
            }
            let start = self.entries.len();
            for (old, island, assembly, updates, parts) in waiting {
                position[old] = self.entries.len() as u32;
                let (variable, is_force) = variables[old];
                self.push_entry(island, assembly, updates, &parts, variable, is_force);
            }
            factor_levels.push(start..self.entries.len());
        }
        for entry in self.updates[first_update..].iter_mut().flatten() {
            *entry = position[*entry as usize];
        }

        for group in order.chunk_by(|a, b| a.1 == b.1).rev() {
            let start = self.substitutions.len();
            for (v, _, later) in group {
                let first = self.terms.len();
                self.terms.extend(later.iter().map(|n| [position[entry_of(*n, *v) as usize], names[*n as usize]]));
                self.substitutions.push(Substitution {
                    variable: names[*v as usize],
                    diagonal: position[diagonal[*v as usize] as usize],
                    force: position[diagonal[*v as usize] as usize + 1],
                    terms: first..self.terms.len(),
                });
            }
            substitution_levels.push(start..self.substitutions.len());
        }
        (factor_levels, substitution_levels)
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
