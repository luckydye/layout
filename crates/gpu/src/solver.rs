//! Uploads problems with their plans, and records solver steps. Every part of a document has its own
//! ranges in the buffers, so that it can come and go without touching the others.

use crate::arena::Arena;
use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use layout_engine::constraint::NodeId;
use layout_engine::cpu::Step;
use layout_engine::parts::{Changes, Parts};
use layout_engine::plan::Plan;
use layout_engine::problem::{NONE, Problem, Row};
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Arc, OnceLock};
use wgpu::util::DeviceExt;

/// Pixels. Row targets are single precision, so settling further has no meaning.
pub const TOLERANCE: f32 = 1e-3;
pub const TRACE_STEPS: usize = 256;
/// Per chunk: one sum per probed length, then errors, movement and state changes.
pub const SUMS: usize = 19;
pub const RANGE_STRIDE: usize = 256;

/// An unevaluated sum of two single precision numbers, about 48 bits.
pub type Wide = [f32; 2];

pub fn widen(value: f64) -> Wide {
    let high = value as f32;
    [high, (value - high as f64) as f32]
}

pub fn narrow(value: Wide) -> f64 {
    value[0] as f64 + value[1] as f64
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Config {
    pub softening: f32,
    pub tolerance: f32,
    pub round_tolerance: f32,
    pub regularisation: f32,
    pub zero: u32,
    pub assembly_at: u32,
    pub updates_at: u32,
    pub partials_at: u32,
    pub substitutions_at: u32,
    pub terms_at: u32,
    pub chunks_at: u32,
    pub row_order_at: u32,
    pub variable_order_at: u32,
    pub islands_at: u32,
    pub variable_island_at: u32,
    pub items_at: u32,
    pub inverses_at: u32,
    pub sums_at: u32,
    pub flow_order_at: u32,
    pub awake_at: u32,
    pub levels_at: u32,
    pub max_steps: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GpuRow {
    pub variables: [u32; 4],
    pub coefficients: [f32; 4],
    pub compliance: f32,
    pub force_min: f32,
    pub force_max: f32,
    pub alternatives: u32,
    pub inverse: Wide,
    pub goal: f32,
    pub pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct RowState {
    pub remembered: Wide,
    pub force: Wide,
    pub error: Wide,
    pub slope: Wide,
    pub flow_goal: f32,
    pub stiffness: f32,
    pub is_selected: u32,
    pub pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Body {
    pub x: Wide,
    pub change: Wide,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Control {
    pub done: u32,
    pub step: u32,
    pub unsettled: u32,
    pub failed: u32,
    pub trace: [[f32; 2]; TRACE_STEPS],
}

/// Solver progress of one island, stored behind the control block.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct IslandState {
    pub done: u32,
    pub starts_round: u32,
    pub step: u32,
    pub length: f32,
    pub low: f32,
    pub high: f32,
}

impl IslandState {
    pub const ASLEEP: IslandState = IslandState { done: 1, starts_round: 0, step: 0, length: 1.0, low: 0.0, high: 1.0 };
    pub const AWAKE: IslandState = IslandState { done: 0, starts_round: 1, step: 0, length: 1.0, low: 0.0, high: 1.0 };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Begin,
    Settle,
    BreakLines,
    Measure,
    Factorise,
    Substitute,
    FindSlopes,
    AcceptExact,
    Probe,
    Narrow,
    MoveBodies,
    Conclude,
    Advance,
}

impl Phase {
    /// Entry point and how many scheduled items one workgroup takes.
    pub const ALL: [(Phase, &'static str, usize); 13] = [
        (Phase::Begin, "begin", 64),
        (Phase::Settle, "settle", 1),
        (Phase::BreakLines, "break_lines", 16),
        (Phase::Measure, "measure", 1),
        (Phase::Factorise, "factorise", 64),
        (Phase::Substitute, "substitute", 64),
        (Phase::FindSlopes, "find_slopes", 1),
        (Phase::AcceptExact, "accept_exact", 64),
        (Phase::Probe, "probe", 1),
        (Phase::Narrow, "narrow", 1),
        (Phase::MoveBodies, "move_bodies", 1),
        (Phase::Conclude, "conclude", 64),
        (Phase::Advance, "advance", 1),
    ];
}

/// Compiled once per device and shared by every problem.
pub struct Pipelines {
    pub layout: wgpu::BindGroupLayout,
    pub phases: Vec<wgpu::ComputePipeline>,
}

impl Pipelines {
    pub fn new(device: &wgpu::Device) -> Pipelines {
        let source = wgpu::include_wgsl!("solver.wgsl");
        // SAFETY: every index comes from the plan and problem that sized the buffers, every loop has a
        // bound, and nothing divides integers. The checks would take a fifth of the solve.
        let module = unsafe { device.create_shader_module_trusted(source, wgpu::ShaderRuntimeChecks::unchecked()) };
        let entries: Vec<_> = (0..10)
            .map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: match binding {
                        0 | 1 => wgpu::BufferBindingType::Uniform,
                        2 | 4 | 7 => wgpu::BufferBindingType::Storage { read_only: true },
                        _ => wgpu::BufferBindingType::Storage { read_only: false },
                    },
                    has_dynamic_offset: binding == 0,
                    min_binding_size: None,
                },
                count: None,
            })
            .collect();
        let layout = device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("solver"), entries: &entries });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("solver"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let phases = Phase::ALL
            .iter()
            .map(|(_, name, _)| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(name),
                    layout: Some(&pipeline_layout),
                    module: &module,
                    entry_point: Some(name),
                    compilation_options: Default::default(),
                    cache: None,
                })
            })
            .collect();
        Pipelines { layout, phases }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Buffer {
    Rows,
    RowStates,
    Plan,
    Values,
    Bodies,
    Flows,
    FlowPositions,
    Control,
}

impl Buffer {
    /// In the order of their bindings, which start at 2.
    pub const ALL: [Buffer; 8] = [
        Buffer::Rows,
        Buffer::RowStates,
        Buffer::Plan,
        Buffer::Values,
        Buffer::Bodies,
        Buffer::Flows,
        Buffer::FlowPositions,
        Buffer::Control,
    ];
}

/// What a part has a number of. Each kind is numbered across all parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Rows,
    Variables,
    Flows,
    FlowItems,
    Entries,
    Assembly,
    Updates,
    Partials,
    Substitutions,
    Terms,
    Chunks,
    Islands,
    Levels,
}

pub const KINDS: usize = 13;

/// A table inside a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Table {
    Rows,
    RowStates,
    /// Must stay the first table of the plan, because the shader looks for it there.
    Entries,
    Assembly,
    Updates,
    Partials,
    Substitutions,
    Terms,
    Chunks,
    RowOrder,
    VariableOrder,
    Islands,
    VariableIsland,
    FlowOrder,
    Awake,
    Levels,
    /// Must stay the first table of the values.
    Values,
    Inverses,
    Sums,
    Bodies,
    Flows,
    FlowItems,
    FlowPositions,
    /// Pairs of edges like the flow positions, whose buffer it shares. Written by the host to animate.
    Shown,
    IslandStates,
}

pub const TABLES: usize = 25;

impl Table {
    /// Buffer, what it has one record for, and words per record.
    pub const ALL: [(Table, Buffer, Kind, usize); TABLES] = [
        (Table::Rows, Buffer::Rows, Kind::Rows, size_of::<GpuRow>() / 4),
        (Table::RowStates, Buffer::RowStates, Kind::Rows, size_of::<RowState>() / 4),
        (Table::Entries, Buffer::Plan, Kind::Entries, 9),
        (Table::Assembly, Buffer::Plan, Kind::Assembly, 3),
        (Table::Updates, Buffer::Plan, Kind::Updates, 3),
        (Table::Partials, Buffer::Plan, Kind::Partials, 1),
        (Table::Substitutions, Buffer::Plan, Kind::Substitutions, 4),
        (Table::Terms, Buffer::Plan, Kind::Terms, 2),
        (Table::Chunks, Buffer::Plan, Kind::Chunks, 5),
        (Table::RowOrder, Buffer::Plan, Kind::Rows, 1),
        (Table::VariableOrder, Buffer::Plan, Kind::Variables, 1),
        (Table::Islands, Buffer::Plan, Kind::Islands, 13),
        (Table::VariableIsland, Buffer::Plan, Kind::Variables, 1),
        (Table::FlowOrder, Buffer::Plan, Kind::Flows, 1),
        (Table::Awake, Buffer::Plan, Kind::Islands, 1),
        (Table::Levels, Buffer::Plan, Kind::Levels, 2),
        (Table::Values, Buffer::Values, Kind::Entries, 2),
        (Table::Inverses, Buffer::Values, Kind::Variables, 2),
        (Table::Sums, Buffer::Values, Kind::Chunks, SUMS * 2),
        (Table::Bodies, Buffer::Bodies, Kind::Variables, size_of::<Body>() / 4),
        (Table::Flows, Buffer::Flows, Kind::Flows, FLOW_WORDS),
        (Table::FlowItems, Buffer::Flows, Kind::FlowItems, FLOW_ITEM_WORDS),
        (Table::FlowPositions, Buffer::FlowPositions, Kind::FlowItems, 2),
        (Table::Shown, Buffer::FlowPositions, Kind::Variables, 1),
        (Table::IslandStates, Buffer::Control, Kind::Islands, size_of::<IslandState>() / 4),
    ];
}

/// Where every table starts and how long every buffer is, in words.
pub fn arrange_tables(arenas: &[Arena; KINDS]) -> ([usize; TABLES], [usize; 8]) {
    let mut sizes = [0; 8];
    sizes[Buffer::Control as usize] = size_of::<Control>() / 4;
    let starts = Table::ALL.map(|(_, buffer, kind, words)| {
        let size = &mut sizes[buffer as usize];
        let start = *size;
        *size += arenas[kind as usize].capacity * words;
        start
    });
    (starts, sizes)
}

/// The ranges of one part, by `Kind`, and what has been uploaded for it.
#[derive(Clone, Debug)]
pub struct Slot {
    pub ranges: [Range<usize>; KINDS],
    pub rows: Vec<GpuRow>,
    pub row_island: Vec<u32>,
    pub flows: Vec<u32>,
    pub flow_items: Vec<u32>,
    /// Which islands take part in the next solve.
    pub is_awake: Vec<bool>,
    pub is_compact: Vec<bool>,
    /// See `wide_phases`.
    pub phases: Vec<(Phase, Range<usize>)>,
}

impl Slot {
    pub fn base(&self, kind: Kind) -> u32 {
        self.ranges[kind as usize].start as u32
    }

    /// Whether an island is awake that is too large for one workgroup.
    pub fn is_wide_awake(&self) -> bool {
        self.is_awake.iter().zip(&self.is_compact).any(|(is_awake, is_compact)| *is_awake && !is_compact)
    }
}

/// A part to upload, with the geometry it starts from.
#[derive(Clone, Copy)]
pub struct Upload<'a> {
    pub key: NodeId,
    pub problem: &'a Problem,
    pub plan: &'a Plan,
    pub x: &'a [f64],
}

pub struct GpuSolver {
    pub slots: BTreeMap<NodeId, Slot>,
    pub arenas: [Arena; KINDS],
    pub table_starts: [usize; TABLES],
    pub buffers: Vec<wgpu::Buffer>,
    pub config: Config,
    pub config_buffer: wgpu::Buffer,
    pub bind_group: wgpu::BindGroup,
    pub flight: Option<Flight>,
}

pub fn gpu_rows(rows: &[Row], softening: f32, first_variable: u32, first_row: u32) -> Vec<GpuRow> {
    let limit = |force: f64| force.clamp(-1e30, 1e30) as f32;
    rows.iter()
        .map(|row| GpuRow {
            variables: row.variables.map(|v| v + first_variable),
            coefficients: row.coefficients.map(|c| c as f32),
            compliance: row.compliance as f32,
            force_min: limit(row.force_min),
            force_max: limit(row.force_max),
            alternatives: shift(row.alternatives, first_row),
            inverse: widen(1.0 / (row.compliance as f32 as f64 + softening as f64)),
            goal: row.target as f32,
            pad: 0.0,
        })
        .collect()
}

pub fn shift(index: u32, first: u32) -> u32 {
    if index == NONE { NONE } else { index + first }
}

pub const FLOW_WORDS: usize = 10;
pub const FLOW_ITEM_WORDS: usize = 5;

/// The words of all flows and of all their items, numbered for `ranges`.
pub fn flow_words(problem: &Problem, ranges: &[Range<usize>; KINDS]) -> (Vec<u32>, Vec<u32>) {
    let bits = |value: f64| (value as f32).to_bits();
    let first = |kind: Kind| ranges[kind as usize].start as u32;
    let (node, row, item) = (first(Kind::Variables) / 4, first(Kind::Rows), first(Kind::FlowItems));
    let flows = problem.flows.iter().flat_map(|flow| {
        let [gap_x, gap_y] = flow.gap.map(bits);
        let items = [flow.items.start as u32 + item, flow.items.end as u32 + item];
        let [left, top, right, bottom] = flow.padding.map(bits);
        [flow.node + node, left, top, right, bottom, gap_x, gap_y, items[0], items[1], flow.height_row + row]
    });
    let items = problem.flow_items.iter().flat_map(|item| {
        let [width, height] = item.size.map(bits);
        [shift(item.node, node), width, height, item.forced_break as u32, shift(item.position_rows, row)]
    });
    (flows.collect(), items.collect())
}

/// Appends the plan of a part to its tables, numbered for `ranges`.
pub fn plan_words(plan: &Plan, ranges: &[Range<usize>; KINDS], words: &mut [Vec<u32>; TABLES]) {
    let first = |kind: Kind| ranges[kind as usize].start as u32;
    let within = |range: &Range<usize>, kind: Kind| [range.start as u32 + first(kind), range.end as u32 + first(kind)];
    let mut table = |table: Table, content: &mut dyn FnMut(&mut Vec<u32>)| content(&mut words[table as usize]);
    table(Table::Entries, &mut |out| {
        out.extend(plan.entries.iter().flat_map(|entry| {
            let [a, a_end] = within(&entry.assembly, Kind::Assembly);
            let [u, u_end] = within(&entry.updates, Kind::Updates);
            let [p, p_end] = within(&entry.partials, Kind::Partials);
            let variable = shift(entry.variable.unwrap_or(NONE), first(Kind::Variables));
            [a, a_end, u, u_end, p, p_end, variable, entry.is_force as u32, entry.island + first(Kind::Islands)]
        }))
    });
    table(Table::Assembly, &mut |out| {
        out.extend(plan.assembly.iter().flat_map(|a| {
            let [high, low] = widen(a.coefficient).map(f32::to_bits);
            [a.row + first(Kind::Rows), high, low]
        }))
    });
    table(Table::Updates, &mut |out| {
        out.extend(plan.updates.iter().flat_map(|[left, right, pivot]| {
            let variable = plan.entries[*pivot as usize].variable.expect("pivots are diagonal entries");
            [left + first(Kind::Entries), right + first(Kind::Entries), variable + first(Kind::Variables)]
        }))
    });
    table(Table::Partials, &mut |out| out.extend(plan.partials.iter().map(|entry| entry + first(Kind::Entries))));
    table(Table::Substitutions, &mut |out| {
        out.extend(plan.substitutions.iter().flat_map(|s| {
            let [terms, end] = within(&s.terms, Kind::Terms);
            [s.variable + first(Kind::Variables), s.force + first(Kind::Entries), terms, end]
        }))
    });
    table(Table::Terms, &mut |out| {
        out.extend(plan.terms.iter().flat_map(|[entry, v]| [entry + first(Kind::Entries), v + first(Kind::Variables)]))
    });
    table(Table::Chunks, &mut |out| {
        out.extend(plan.chunks.iter().flat_map(|chunk| {
            let ([row, row_end], [v, v_end]) = (within(&chunk.rows, Kind::Rows), within(&chunk.variables, Kind::Variables));
            [chunk.island + first(Kind::Islands), row, row_end, v, v_end]
        }))
    });
    table(Table::RowOrder, &mut |out| out.extend(plan.row_order.iter().map(|row| row + first(Kind::Rows))));
    table(Table::VariableOrder, &mut |out| out.extend(plan.variable_order.iter().map(|v| v + first(Kind::Variables))));
    table(Table::VariableIsland, &mut |out| out.extend(plan.variable_island.iter().map(|i| i + first(Kind::Islands))));
    table(Table::FlowOrder, &mut |out| out.extend(plan.flow_order.iter().map(|flow| flow + first(Kind::Flows))));
    let mut level = 0;
    table(Table::Islands, &mut |out| {
        for island in &plan.islands {
            out.extend(within(&island.chunks, Kind::Chunks));
            out.push(island.is_compact as u32);
            out.extend(within(&island.rows, Kind::Rows));
            out.extend(within(&island.variables, Kind::Variables));
            out.extend(within(&island.flows, Kind::Flows));
            for levels in [&island.factor_levels, &island.substitution_levels] {
                out.extend(within(&(level..level + levels.len()), Kind::Levels));
                level += levels.len();
            }
        }
    });
    table(Table::Levels, &mut |out| {
        for island in &plan.islands {
            out.extend(island.factor_levels.iter().flat_map(|level| within(level, Kind::Entries)));
            out.extend(island.substitution_levels.iter().flat_map(|level| within(level, Kind::Substitutions)));
        }
    });
}

/// How much of each kind a part needs.
pub fn count_kinds(problem: &Problem, plan: &Plan) -> [usize; KINDS] {
    let levels = plan.islands.iter().map(|island| island.factor_levels.len() + island.substitution_levels.len()).sum();
    [
        problem.rows.len(),
        problem.initial.len(),
        problem.flows.len(),
        problem.flow_items.len(),
        plan.entries.len(),
        plan.assembly.len(),
        plan.updates.len(),
        plan.partials.len(),
        plan.substitutions.len(),
        plan.terms.len(),
        plan.chunks.len(),
        plan.islands.len(),
        levels,
    ]
}

/// The dispatches for the islands of a part that are not compact, as `(phase, range)`. Together they
/// make one step.
pub fn wide_phases(plan: &Plan, ranges: &[Range<usize>; KINDS]) -> Vec<(Phase, Range<usize>)> {
    if plan.islands.iter().all(|island| island.is_compact) {
        return vec![];
    }
    let all = |kind: Kind| ranges[kind as usize].clone();
    let within = |range: &Range<usize>, kind: Kind| all(kind).start + range.start..all(kind).start + range.end;
    let mut phases = vec![
        (Phase::BreakLines, all(Kind::Flows)),
        (Phase::Measure, all(Kind::Chunks)),
    ];
    phases.extend(plan.factor_levels.iter().map(|level| (Phase::Factorise, within(level, Kind::Entries))));
    phases.extend(plan.substitution_levels.iter().map(|level| (Phase::Substitute, within(level, Kind::Substitutions))));
    phases.extend([(Phase::FindSlopes, all(Kind::Chunks)), (Phase::AcceptExact, all(Kind::Islands))]);
    for _ in 0..4 {
        phases.extend([(Phase::Probe, all(Kind::Chunks)), (Phase::Narrow, all(Kind::Islands))]);
    }
    phases.extend([(Phase::MoveBodies, all(Kind::Chunks)), (Phase::Conclude, all(Kind::Islands))]);
    phases
}

pub fn bodies_at(x: &[f64]) -> Vec<Body> {
    x.iter().map(|x| Body { x: widen(*x), ..Body::zeroed() }).collect()
}

pub fn create_buffers(device: &wgpu::Device, sizes: [usize; 8]) -> Vec<wgpu::Buffer> {
    let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
    let create = |buffer: Buffer| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("{buffer:?}")),
            // Bindings must not be empty, and hold at least one element.
            size: (sizes[buffer as usize] * 4).max(size_of::<GpuRow>()) as u64,
            usage,
            mapped_at_creation: false,
        })
    };
    Buffer::ALL.map(create).to_vec()
}

pub fn create_ranges(device: &wgpu::Device, contents: &[u8]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("ranges"),
        contents,
        usage: wgpu::BufferUsages::UNIFORM,
    })
}

pub fn bind(
    device: &wgpu::Device,
    pipelines: &Pipelines,
    ranges: &wgpu::Buffer,
    config: &wgpu::Buffer,
    buffers: &[wgpu::Buffer],
) -> wgpu::BindGroup {
    let range = wgpu::BufferBinding { buffer: ranges, offset: 0, size: wgpu::BufferSize::new(8) };
    let resources = [wgpu::BindingResource::Buffer(range), config.as_entire_binding()]
        .into_iter()
        .chain(buffers.iter().map(|buffer| buffer.as_entire_binding()));
    let entries: Vec<_> =
        (0..).zip(resources).map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource }).collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("solver"),
        layout: &pipelines.layout,
        entries: &entries,
    })
}

impl GpuSolver {
    /// Starts without any parts.
    pub fn new(device: &wgpu::Device, pipelines: &Pipelines, settings: layout_engine::cpu::Settings) -> GpuSolver {
        let arenas: [Arena; KINDS] = Default::default();
        let (table_starts, sizes) = arrange_tables(&arenas);
        let config = Config {
            softening: settings.softening as f32,
            tolerance: (settings.tolerance as f32).max(TOLERANCE),
            round_tolerance: settings.round_tolerance as f32,
            regularisation: layout_engine::cpu::REGULARISATION as f32,
            max_steps: settings.max_steps as u32,
            ..Config::zeroed()
        };
        let config_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("config"),
            contents: bytes_of(&config),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let buffers = create_buffers(device, sizes);
        let bind_group = bind(device, pipelines, &create_ranges(device, &[0; 16]), &config_buffer, &buffers);
        GpuSolver { slots: BTreeMap::new(), arenas, table_starts, buffers, config, config_buffer, bind_group, flight: None }
    }

    /// Uploads what an edit changed.
    pub fn apply(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipelines: &Pipelines,
        parts: &Parts,
        changes: &Changes,
    ) {
        for key in &changes.revalued {
            let problem = &parts.parts[key].lowered.problem;
            self.update(queue, *key, problem, &[0..problem.rows.len()]);
        }
        let upload = |key: &NodeId| {
            let part = &parts.parts[key];
            Upload { key: *key, problem: &part.lowered.problem, plan: &part.plan, x: &part.state.x }
        };
        let added: Vec<Upload> = changes.added.iter().map(upload).collect();
        if !(changes.removed.is_empty() && added.is_empty()) {
            let removed: Vec<NodeId> = changes.removed.iter().copied().collect();
            self.edit(device, queue, pipelines, &removed, &added);
        }
    }

    /// Replaces parts. The others keep their place, geometry and remembered forces.
    pub fn edit(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipelines: &Pipelines,
        removed: &[NodeId],
        added: &[Upload],
    ) {
        self.assert_idle();
        for key in removed {
            let slot = self.slots.remove(key).expect("only uploaded parts can be removed");
            for (arena, range) in self.arenas.iter_mut().zip(slot.ranges) {
                arena.release(range);
            }
        }
        let counts: Vec<[usize; KINDS]> = added.iter().map(|part| count_kinds(part.problem, part.plan)).collect();
        // All new parts lie next to each other, so that each table is written once.
        let totals: [usize; KINDS] = std::array::from_fn(|kind| counts.iter().map(|count| count[kind]).sum());
        if self.arenas.iter().zip(totals).any(|(arena, total)| arena.find(total).is_none()) {
            self.grow(device, queue, pipelines, totals);
        }
        let whole: [Range<usize>; KINDS] = std::array::from_fn(|kind| self.arenas[kind].allocate(totals[kind]));
        let mut next: [usize; KINDS] = std::array::from_fn(|kind| whole[kind].start);
        let mut words: [Vec<u32>; TABLES] = Default::default();
        for (part, count) in added.iter().zip(counts) {
            assert_eq!(part.x.len(), part.problem.initial.len(), "geometry belongs to another problem");
            let ranges: [Range<usize>; KINDS] = std::array::from_fn(|kind| next[kind]..next[kind] + count[kind]);
            next = std::array::from_fn(|kind| ranges[kind].end);
            plan_words(part.plan, &ranges, &mut words);
            let first = |kind: Kind| ranges[kind as usize].start as u32;
            let rows = gpu_rows(&part.problem.rows, self.config.softening, first(Kind::Variables), first(Kind::Rows));
            let (flows, flow_items) = flow_words(part.problem, &ranges);
            words[Table::Rows as usize].extend_from_slice(cast_slice(&rows));
            words[Table::Bodies as usize].extend_from_slice(cast_slice(&bodies_at(part.x)));
            words[Table::Flows as usize].extend_from_slice(&flows);
            words[Table::FlowItems as usize].extend_from_slice(&flow_items);
            let phases = wide_phases(part.plan, &ranges);
            let slot = Slot {
                ranges,
                rows,
                row_island: part.plan.row_island.clone(),
                flows,
                flow_items,
                is_awake: vec![true; part.plan.islands.len()],
                is_compact: part.plan.islands.iter().map(|island| island.is_compact).collect(),
                phases,
            };
            assert!(self.slots.insert(part.key, slot).is_none(), "part {} is uploaded twice", part.key);
        }
        for ((table, _, kind, _), words) in Table::ALL.iter().zip(&words).filter(|(_, words)| !words.is_empty()) {
            self.write(queue, *table, whole[*kind as usize].start, words);
        }
        // Nothing is remembered from the parts that were here before.
        let mut encoder = device.create_command_encoder(&Default::default());
        let rows = whole[Kind::Rows as usize].clone();
        let size = size_of::<RowState>();
        encoder.clear_buffer(self.buffer(Buffer::RowStates), (rows.start * size) as u64, Some((rows.len() * size) as u64));
        queue.submit([encoder.finish()]);
    }

    pub fn buffer(&self, buffer: Buffer) -> &wgpu::Buffer {
        &self.buffers[buffer as usize]
    }

    /// Overwrites a table from the given record on.
    pub fn write(&self, queue: &wgpu::Queue, table: Table, first: usize, words: &[u32]) {
        let (_, buffer, _, size) = Table::ALL[table as usize];
        let start = self.table_starts[table as usize] + first * size;
        queue.write_buffer(self.buffer(buffer), start as u64 * 4, cast_slice(words));
    }

    /// Makes room for `more` of each kind and some edits after that. Everything keeps its number.
    pub fn grow(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, pipelines: &Pipelines, more: [usize; KINDS]) {
        let (old_starts, old_buffers) = (self.table_starts, std::mem::take(&mut self.buffers));
        let old_capacities = self.arenas.each_ref().map(|arena| arena.capacity);
        for (arena, more) in self.arenas.iter_mut().zip(more) {
            // Four edges belong to every node, so ranges of variables must start at a multiple of four.
            arena.grow(((arena.capacity + more) * 5 / 4 + 256).next_multiple_of(4));
        }
        let sizes;
        (self.table_starts, sizes) = arrange_tables(&self.arenas);
        self.buffers = create_buffers(device, sizes);
        let mut encoder = device.create_command_encoder(&Default::default());
        for ((_, buffer, kind, words), (old, new)) in Table::ALL.iter().zip(old_starts.iter().zip(&self.table_starts)) {
            let size = old_capacities[*kind as usize] * words;
            if size > 0 {
                let buffer = *buffer as usize;
                let [old, new, size] = [*old, *new, size].map(|words| words as u64 * 4);
                encoder.copy_buffer_to_buffer(&old_buffers[buffer], old, &self.buffers[buffer], new, size);
            }
        }
        queue.submit([encoder.finish()]);

        let start = |table: Table| self.table_starts[table as usize] as u32;
        self.config = Config {
            assembly_at: start(Table::Assembly),
            updates_at: start(Table::Updates),
            partials_at: start(Table::Partials),
            substitutions_at: start(Table::Substitutions),
            terms_at: start(Table::Terms),
            chunks_at: start(Table::Chunks),
            row_order_at: start(Table::RowOrder),
            variable_order_at: start(Table::VariableOrder),
            islands_at: start(Table::Islands),
            variable_island_at: start(Table::VariableIsland),
            items_at: start(Table::FlowItems),
            // Values are pairs of words.
            inverses_at: start(Table::Inverses) / 2,
            sums_at: start(Table::Sums) / 2,
            flow_order_at: start(Table::FlowOrder),
            awake_at: start(Table::Awake),
            levels_at: start(Table::Levels),
            ..self.config
        };
        queue.write_buffer(&self.config_buffer, 0, bytes_of(&self.config));
        // The phases of compact islands do not use their range.
        self.bind_group = bind(device, pipelines, &create_ranges(device, &[0; 16]), &self.config_buffer, &self.buffers);
    }

    /// Records the phases as `(phase, items, uniform offset)`.
    pub fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &Pipelines,
        bind_group: &wgpu::BindGroup,
        phases: &[(Phase, usize, u32)],
        repeat: usize,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        for _ in 0..repeat {
            for (phase, items, offset) in phases.iter().filter(|(_, items, _)| *items > 0) {
                let (_, _, workgroup) = Phase::ALL[*phase as usize];
                pass.set_pipeline(&pipelines.phases[*phase as usize]);
                pass.set_bind_group(0, bind_group, &[*offset]);
                pass.dispatch_workgroups(items.div_ceil(workgroup) as u32, 1, 1);
            }
        }
    }

    /// Uploads the given rows of a part that has the same structure, and all its line breaking input.
    /// Wakes the islands whose values differ from the last upload.
    pub fn update(&mut self, queue: &wgpu::Queue, key: NodeId, problem: &Problem, rows: &[Range<usize>]) {
        self.assert_idle();
        let mut slot = self.slots.remove(&key).expect("the part has been uploaded");
        assert_eq!(problem.rows.len(), slot.rows.len(), "the structure changed, replace the part");
        let [first_variable, first_row] = [Kind::Variables, Kind::Rows].map(|kind| slot.base(kind));
        for range in rows {
            let new = gpu_rows(&problem.rows[range.clone()], self.config.softening, first_variable, first_row);
            let old = &mut slot.rows[range.clone()];
            let changed: Vec<usize> = (0..new.len()).filter(|i| bytes_of(&new[*i]) != bytes_of(&old[*i])).collect();
            for run in changed.chunk_by(|a, b| b - a < 64) {
                let (first, last) = (run[0], run[run.len() - 1]);
                let place = first_row as usize + range.start + first;
                self.write(queue, Table::Rows, place, cast_slice(&new[first..=last]));
            }
            for row in changed {
                slot.is_awake[slot.row_island[range.start + row] as usize] = true;
            }
            old.copy_from_slice(&new);
        }
        let (flows, flow_items) = flow_words(problem, &slot.ranges);
        if flows != slot.flows || flow_items != slot.flow_items {
            self.write(queue, Table::Flows, slot.base(Kind::Flows) as usize, &flows);
            self.write(queue, Table::FlowItems, slot.base(Kind::FlowItems) as usize, &flow_items);
            for (i, flow) in problem.flows.iter().enumerate() {
                let head = i * FLOW_WORDS..(i + 1) * FLOW_WORDS;
                let items = flow.items.start * FLOW_ITEM_WORDS..flow.items.end * FLOW_ITEM_WORDS;
                if flows[head.clone()] != slot.flows[head] || flow_items[items.clone()] != slot.flow_items[items] {
                    slot.is_awake[slot.row_island[flow.height_row as usize] as usize] = true;
                }
            }
            (slot.flows, slot.flow_items) = (flows, flow_items);
        }
        self.slots.insert(key, slot);
    }

    /// Uploads which compact islands to solve and returns their number.
    pub fn wake_islands(&mut self, queue: &wgpu::Queue) -> usize {
        let is_awake = |slot: &Slot, i: usize, is_compact: bool| slot.is_awake[i] && slot.is_compact[i] == is_compact;
        let list: Vec<u32> = self
            .slots
            .values()
            .flat_map(|slot| (0..slot.is_awake.len()).filter(|i| is_awake(slot, *i, true)).map(|i| slot.base(Kind::Islands) + i as u32))
            .collect();
        self.write(queue, Table::Awake, 0, &list);
        for slot in self.slots.values().filter(|slot| slot.is_wide_awake()) {
            let states: Vec<IslandState> = (0..slot.is_awake.len())
                .map(|i| if is_awake(slot, i, false) { IslandState::AWAKE } else { IslandState::ASLEEP })
                .collect();
            self.write(queue, Table::IslandStates, slot.base(Kind::Islands) as usize, cast_slice(&states));
        }
        list.len()
    }

    /// Starts to solve all awake islands. Remembered forces carry over from the last solve.
    /// Nothing can be changed until `advance` returned the result, so it always belongs to the last upload.
    pub fn start(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, pipelines: &Pipelines) {
        self.assert_idle();
        let compact = self.wake_islands(queue);
        let mut ranges: Vec<u8> = vec![];
        let mut place = |phase: Phase, range: Range<usize>| {
            let offset = ranges.len();
            ranges.extend(bytes_of(&[range.start as u32, range.len() as u32]));
            ranges.resize(offset + RANGE_STRIDE, 0);
            (phase, range.len(), offset as u32)
        };
        let mut step = vec![];
        for slot in self.slots.values().filter(|slot| slot.is_wide_awake()) {
            step.extend(slot.phases.iter().map(|(phase, range)| place(*phase, range.clone())));
        }
        let has_wide = !step.is_empty();
        step.push(place(Phase::Advance, 0..1));

        let mut encoder = device.create_command_encoder(&Default::default());
        let begin = [(Phase::Begin, TRACE_STEPS, 0), (Phase::Settle, compact, 0)];
        self.encode(&mut encoder, pipelines, &self.bind_group, &begin, 1);
        let wide = has_wide.then(|| {
            let bind_group = bind(device, pipelines, &create_ranges(device, &ranges), &self.config_buffer, &self.buffers);
            WideSteps { bind_group, step, encoded: 0 }
        });
        let solved = self.slots.iter().filter(|(_, slot)| slot.is_awake.contains(&true)).map(|(key, _)| *key).collect();
        self.slots.values_mut().for_each(|slot| slot.is_awake.fill(false));
        self.submit(device, queue, pipelines, encoder, wide, solved);
    }

    /// Adds steps for the wide islands, and asks for the state after them.
    pub fn submit(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipelines: &Pipelines,
        mut encoder: wgpu::CommandEncoder,
        mut wide: Option<WideSteps>,
        solved: Vec<NodeId>,
    ) {
        if let Some(wide) = &mut wide {
            // Every batch doubles the steps so far, because each one costs the host a round trip.
            let steps = wide.encoded.max(FIRST_STEPS).min(self.config.max_steps as usize - wide.encoded);
            self.encode(&mut encoder, pipelines, &wide.bind_group, &wide.step, steps);
            wide.encoded += steps;
        }
        let control = Readback::new(device, &mut encoder, self.buffer(Buffer::Control), size_of::<Control>(), &[0..1]);
        let geometry = self.copy_geometry(device, &mut encoder, &solved);
        queue.submit([encoder.finish()]);
        control.request();
        geometry.iter().flatten().for_each(Readback::request);
        self.flight = Some(Flight { wide, solved, control, geometry });
    }

    /// Continues what `start` began, without waiting for the GPU. Returns the result once it is there.
    pub fn advance(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, pipelines: &Pipelines) -> Option<Solved> {
        device.poll(wgpu::PollType::Poll).expect("the device works");
        let flight = self.flight.take().expect("a solve was started");
        if !(flight.control.is_ready() && flight.geometry.iter().flatten().all(Readback::is_ready)) {
            self.flight = Some(flight);
            return None;
        }
        let control: Control = flight.control.values()[0];
        let max_steps = self.config.max_steps as usize;
        let is_over = |wide: &WideSteps| control.done == 1 || wide.encoded == max_steps;
        if !flight.wide.as_ref().is_none_or(is_over) {
            let encoder = device.create_command_encoder(&Default::default());
            self.submit(device, queue, pipelines, encoder, flight.wide, flight.solved);
            return None;
        }
        // Every solve takes at least one step, and steps after the last one stay zero.
        let is_used = |[movement, violation]: &[f32; 2]| *movement > 0.0 || *violation > 0.0;
        let count = control.trace.iter().rposition(is_used).map_or(1, |last| last + 1);
        let steps = control.trace[..count]
            .iter()
            .map(|[movement, violation]| Step { movement: *movement as f64, violation: *violation as f64 })
            .collect();
        let converged = control.failed == 0 && (flight.wide.is_none() || control.done == 1);
        let geometry = self.split_geometry(&flight.geometry, &flight.solved);
        Some(Solved { report: Report { steps, converged, solved: flight.solved }, geometry })
    }

    pub fn is_solving(&self) -> bool {
        self.flight.is_some()
    }

    pub fn assert_idle(&self) {
        assert!(!self.is_solving(), "the GPU still works with what this would change");
    }

    /// Solves and waits for the result, which browsers do not allow.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn solve(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, pipelines: &Pipelines) -> Solved {
        self.start(device, queue, pipelines);
        self.finish(device, queue, pipelines)
    }

    /// Waits for the result of `start`, which browsers do not allow.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn finish(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, pipelines: &Pipelines) -> Solved {
        // Every round either ends the solve or adds steps, up to their maximum.
        for _ in 0..=self.config.max_steps {
            device.poll(wgpu::PollType::wait_indefinitely()).expect("the device works");
            if let Some(solved) = self.advance(device, queue, pipelines) {
                return solved;
            }
        }
        panic!("the solve did not end");
    }

    /// Replaces the geometry of a part, for example with the result of the reference solver.
    pub fn write_geometry(
        &mut self,
        queue: &wgpu::Queue,
        key: NodeId,
        x: &[f64],
        flow_positions: &[[f64; 2]],
    ) {
        self.assert_idle();
        let slot = self.slots.get_mut(&key).expect("the part has been uploaded");
        slot.is_awake.fill(true);
        let [variables, items] = [Kind::Variables, Kind::FlowItems].map(|kind| slot.ranges[kind as usize].clone());
        assert_eq!(x.len(), variables.len(), "geometry belongs to another problem");
        self.write(queue, Table::Bodies, variables.start, cast_slice(&bodies_at(x)));
        let positions: Vec<[f32; 2]> = flow_positions.iter().map(|p| p.map(|v| v as f32)).collect();
        self.write(queue, Table::FlowPositions, items.start, cast_slice(&positions));
    }

    /// Sets what is drawn of these parts while animating. The solver does not look at it.
    pub fn write_shown(&self, queue: &wgpu::Queue, parts: &Parts, keys: impl Iterator<Item = NodeId>) {
        let place = |key: NodeId| (self.slots[&key].ranges[Kind::Variables as usize].clone(), &parts.parts[&key].shown);
        let mut places: Vec<(Range<usize>, &Vec<f64>)> = keys.map(place).collect();
        places.sort_unstable_by_key(|(range, _)| range.start);
        // Every write has a cost of its own, so parts that lie next to each other share one.
        for run in places.chunk_by(|(a, _), (b, _)| a.end == b.start) {
            let mut words: Vec<u32> = vec![];
            for (range, shown) in run {
                assert_eq!(shown.len(), range.len(), "geometry belongs to another problem");
                words.extend(shown.iter().map(|x| (*x as f32).to_bits()));
            }
            self.write(queue, Table::Shown, run[0].0.start, &words);
        }
    }

    /// Where the renderer finds what `write_shown` wrote, in pairs.
    pub fn shown_at(&self) -> u32 {
        self.table_starts[Table::Shown as usize] as u32 / 2
    }

    /// Copies the bodies and row states of the given parts, if there are any.
    pub fn copy_geometry(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        keys: &[NodeId],
    ) -> Option<[Readback; 2]> {
        let mut copy = |buffer: Buffer, kind: Kind, size: usize| {
            let ranges: Vec<_> = keys.iter().map(|key| self.slots[key].ranges[kind as usize].clone()).collect();
            Readback::new(device, encoder, self.buffer(buffer), size, &ranges)
        };
        (!keys.is_empty()).then(|| {
            [
                copy(Buffer::Bodies, Kind::Variables, size_of::<Body>()),
                copy(Buffer::RowStates, Kind::Rows, size_of::<RowState>()),
            ]
        })
    }

    /// Geometry and row forces of each part.
    pub fn split_geometry(&self, copies: &Option<[Readback; 2]>, keys: &[NodeId]) -> Vec<(Vec<f64>, Vec<f64>)> {
        let Some([bodies, states]) = copies else { return vec![] };
        let (bodies, states) = (bodies.values::<Body>(), states.values::<RowState>());
        let mut x = bodies.iter().map(|body| narrow(body.x));
        let mut forces = states.iter().map(|row| narrow(row.force));
        let part = |key: &NodeId| {
            let count = |kind: Kind| self.slots[key].ranges[kind as usize].len();
            (x.by_ref().take(count(Kind::Variables)).collect(), forces.by_ref().take(count(Kind::Rows)).collect())
        };
        keys.iter().map(part).collect()
    }

    /// Geometry and row forces of the given parts. Waits for them, which browsers do not allow.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read(&self, device: &wgpu::Device, queue: &wgpu::Queue, keys: &[NodeId]) -> Vec<(Vec<f64>, Vec<f64>)> {
        let mut encoder = device.create_command_encoder(&Default::default());
        let copies = self.copy_geometry(device, &mut encoder, keys);
        queue.submit([encoder.finish()]);
        copies.iter().flatten().for_each(Readback::request);
        device.poll(wgpu::PollType::wait_indefinitely()).expect("the device works");
        self.split_geometry(&copies, keys)
    }
}

/// Steps of the first batch. Small edits settle in them, and the ones left over do nothing.
pub const FIRST_STEPS: usize = 16;

/// What the islands that are too large for one workgroup need to continue.
pub struct WideSteps {
    pub bind_group: wgpu::BindGroup,
    pub step: Vec<(Phase, usize, u32)>,
    pub encoded: usize,
}

/// A solve that the GPU is working on.
pub struct Flight {
    pub wide: Option<WideSteps>,
    pub solved: Vec<NodeId>,
    pub control: Readback,
    pub geometry: Option<[Readback; 2]>,
}

/// The result of a solve.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Solved {
    pub report: Report,
    /// Geometry and row forces of every part in `report.solved`.
    pub geometry: Vec<(Vec<f64>, Vec<f64>)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub steps: Vec<Step>,
    pub converged: bool,
    /// Parts that were not asleep.
    pub solved: Vec<NodeId>,
}

impl Report {
    /// Adds what another solver did at the same time.
    pub fn include(&mut self, steps: &[Step], converged: bool) {
        self.converged &= converged;
        self.steps.resize(self.steps.len().max(steps.len()), Step { movement: 0.0, violation: 0.0 });
        for (all, step) in self.steps.iter_mut().zip(steps) {
            all.movement = all.movement.max(step.movement);
            all.violation = all.violation.max(step.violation);
        }
    }
}

/// Records on their way from the GPU.
pub struct Readback {
    pub staging: wgpu::Buffer,
    pub arrival: Arc<OnceLock<Result<(), wgpu::BufferAsyncError>>>,
}

impl Readback {
    /// Copies records of `size` bytes, one range after the other. There must be at least one.
    pub fn new(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::Buffer,
        size: usize,
        ranges: &[Range<usize>],
    ) -> Readback {
        let bytes = |count: usize| (count * size) as u64;
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: bytes(ranges.iter().map(|range| range.len()).sum()),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut at = 0;
        for run in ranges.chunk_by(|a, b| a.end == b.start) {
            let (start, end) = (run[0].start, run[run.len() - 1].end);
            encoder.copy_buffer_to_buffer(source, bytes(start), &staging, bytes(at), bytes(end - start));
            at += end - start;
        }
        Readback { staging, arrival: Arc::default() }
    }

    /// Call after the copy was submitted.
    pub fn request(&self) {
        let arrival = self.arrival.clone();
        self.staging.slice(..).map_async(wgpu::MapMode::Read, move |result| {
            arrival.set(result).expect("a buffer is mapped once");
        });
    }

    pub fn is_ready(&self) -> bool {
        self.arrival.get().is_some()
    }

    /// Panics if the records have not arrived.
    pub fn values<T: Pod>(&self) -> Vec<T> {
        self.arrival.get().expect("the records are there").as_ref().expect("the GPU could read them back");
        let view = self.staging.slice(..).get_mapped_range().expect("buffer is mapped");
        view.chunks_exact(size_of::<T>()).map(bytemuck::pod_read_unaligned).collect()
    }
}
