//! Uploads a problem and its plan, and records solver steps.

use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use layout_engine::cpu::Step;
use layout_engine::plan::{Entry, Plan};
use layout_engine::problem::{NONE, Problem, Row};
use std::ops::Range;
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
    pub time_step: f32,
    pub regularisation: f32,
    pub variables: u32,
    pub islands: u32,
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
    pub row_island_at: u32,
    pub variable_island_at: u32,
    pub items_at: u32,
    pub inverses_at: u32,
    pub sums_at: u32,
    pub flow_order_at: u32,
    pub awake_at: u32,
    pub levels_at: u32,
    pub max_steps: u32,
    pub pad: [u32; 2],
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
    pub previous: Wide,
    pub change: Wide,
    pub goal: Wide,
    pub mass: f32,
    pub damping: f32,
    pub weight: f32,
    pub pad: f32,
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
    BeginBodies,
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
    pub const ALL: [(Phase, &'static str, usize); 14] = [
        (Phase::Begin, "begin", 64),
        (Phase::Settle, "settle", 1),
        (Phase::BeginBodies, "begin_bodies", 64),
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

pub struct GpuSolver {
    /// The values last uploaded, to find out what an update changes.
    pub uploaded_rows: Vec<GpuRow>,
    pub uploaded_flows: Vec<u32>,
    pub row_island: Vec<u32>,
    /// Islands that take part in the next solve.
    pub is_awake: Vec<bool>,
    pub is_compact: Vec<bool>,
    pub plan: wgpu::Buffer,
    pub staging: wgpu::Buffer,
    pub config: Config,
    pub config_buffer: wgpu::Buffer,
    pub rows: wgpu::Buffer,
    pub row_states: wgpu::Buffer,
    /// Resolved geometry: four `Body` per node, in the order left, top, right, bottom.
    pub bodies: wgpu::Buffer,
    pub flows: wgpu::Buffer,
    pub flow_positions: wgpu::Buffer,
    pub control: wgpu::Buffer,
    pub bind_group: wgpu::BindGroup,
    /// `(phase, items, uniform offset)` to start the islands that are not compact, then for one step.
    pub schedule: Vec<(Phase, usize, u32)>,
    pub variable_count: usize,
    pub row_count: usize,
    pub flow_item_count: usize,
}

pub fn gpu_rows(rows: &[Row], softening: f32) -> Vec<GpuRow> {
    let limit = |force: f64| force.clamp(-1e30, 1e30) as f32;
    rows.iter()
        .map(|row| GpuRow {
            variables: row.variables,
            coefficients: row.coefficients.map(|c| c as f32),
            compliance: row.compliance as f32,
            force_min: limit(row.force_min),
            force_max: limit(row.force_max),
            alternatives: row.alternatives,
            inverse: widen(1.0 / (row.compliance as f32 as f64 + softening as f64)),
            goal: row.target as f32,
            pad: 0.0,
        })
        .collect()
}

/// Seven words per flow, then five words per item. Returns the tape and where the items start.
pub fn flow_tape(problem: &Problem) -> (Vec<u32>, u32) {
    let bits = |value: f64| (value as f32).to_bits();
    let mut tape = vec![];
    for flow in &problem.flows {
        tape.extend([flow.node, bits(flow.padding), bits(flow.gap[0]), bits(flow.gap[1])]);
        tape.extend([flow.items.start as u32, flow.items.end as u32, flow.height_row]);
    }
    let items_at = tape.len() as u32;
    for item in &problem.flow_items {
        let [width, height] = item.size.map(bits);
        tape.extend([item.node, width, height, item.forced_break as u32, item.position_rows]);
    }
    (tape, items_at)
}

pub fn resting_bodies(problem: &Problem, x: &[f64]) -> Vec<Body> {
    (0..x.len())
        .map(|v| Body {
            x: widen(x[v]),
            previous: widen(x[v]),
            mass: problem.mass[v] as f32,
            damping: problem.damping[v] as f32,
            ..Body::zeroed()
        })
        .collect()
}

/// Appends a table and returns where it starts.
pub fn append(tape: &mut Vec<u32>, words: impl Iterator<Item = u32>) -> u32 {
    let at = tape.len() as u32;
    tape.extend(words);
    at
}

impl GpuSolver {
    pub fn new(
        device: &wgpu::Device,
        pipelines: &Pipelines,
        problem: &Problem,
        plan: &Plan,
        settings: layout_engine::cpu::Settings,
        x: &[f64],
    ) -> GpuSolver {
        assert_eq!(x.len(), problem.initial.len(), "geometry belongs to another problem");
        let (variables, rows) = (problem.initial.len(), problem.rows.len());
        let inverses_at = plan.entries.len();
        let sums_at = inverses_at + variables;

        let mut tape: Vec<u32> = plan
            .entries
            .iter()
            .flat_map(|entry| {
                let Entry { island, assembly: a, updates: u, partials: p, variable, is_force } = entry;
                let [a, u, p] = [a, u, p].map(|range| [range.start as u32, range.end as u32]);
                [a[0], a[1], u[0], u[1], p[0], p[1], variable.unwrap_or(NONE), *is_force as u32, *island]
            })
            .collect();
        let inverse_of = |pivot: u32| {
            let variable = plan.entries[pivot as usize].variable.expect("pivots are diagonal entries");
            inverses_at as u32 + variable
        };
        let (flow_words, items_at) = flow_tape(problem);
        let mut levels = vec![];
        let mut island_words = vec![];
        for island in &plan.islands {
            let mut range = |range: &Range<usize>| island_words.extend([range.start as u32, range.end as u32]);
            range(&island.chunks);
            let factor = levels.len();
            levels.extend_from_slice(&island.factor_levels);
            let substitution = levels.len();
            levels.extend_from_slice(&island.substitution_levels);
            let schedules = [factor..substitution, substitution..levels.len()];
            [&island.rows, &island.variables, &island.flows].into_iter().chain(&schedules).for_each(range);
        }
        // Word 2 of each island tells whether it is compact.
        let island_words: Vec<u32> = island_words
            .chunks_exact(12)
            .zip(&plan.islands)
            .flat_map(|(words, island)| [&words[..2], &[island.is_compact as u32], &words[2..]].concat())
            .collect();
        let config = Config {
            softening: settings.softening as f32,
            tolerance: (settings.tolerance as f32).max(TOLERANCE),
            round_tolerance: settings.round_tolerance as f32,
            time_step: settings.time_step.map_or(0.0, |dt| dt as f32),
            regularisation: layout_engine::cpu::REGULARISATION as f32,
            variables: variables as u32,
            islands: plan.islands.len() as u32,
            zero: 0,
            assembly_at: append(&mut tape, plan.assembly.iter().flat_map(|a| {
                let [high, low] = widen(a.coefficient).map(f32::to_bits);
                [a.row, high, low]
            })),
            updates_at: append(&mut tape, plan.updates.iter().flat_map(|[l, r, pivot]| [*l, *r, inverse_of(*pivot)])),
            partials_at: append(&mut tape, plan.partials.iter().copied()),
            substitutions_at: append(
                &mut tape,
                plan
                    .substitutions
                    .iter()
                    .flat_map(|s| [s.variable, s.force, s.terms.start as u32, s.terms.end as u32]),
            ),
            terms_at: append(&mut tape, plan.terms.iter().flatten().copied()),
            chunks_at: append(&mut tape, plan.chunks.iter().flat_map(|c| {
                let [rows, variables] = [&c.rows, &c.variables].map(|range| [range.start as u32, range.end as u32]);
                [c.island, rows[0], rows[1], variables[0], variables[1]]
            })),
            row_order_at: append(&mut tape, plan.row_order.iter().copied()),
            variable_order_at: append(&mut tape, plan.variable_order.iter().copied()),
            islands_at: append(&mut tape, island_words.into_iter()),
            levels_at: append(&mut tape, levels.iter().flat_map(|level| [level.start as u32, level.end as u32])),
            flow_order_at: append(&mut tape, plan.flow_order.iter().copied()),
            awake_at: append(&mut tape, plan.islands.iter().map(|_| 0)),
            max_steps: settings.max_steps as u32,
            row_island_at: append(&mut tape, plan.row_island.iter().copied()),
            variable_island_at: append(&mut tape, plan.variable_island.iter().copied()),
            items_at,
            inverses_at: inverses_at as u32,
            sums_at: sums_at as u32,
            pad: [0; 2],
        };

        let (chunks, islands) = (plan.chunks.len(), plan.islands.len());
        let mut schedule = vec![];
        let mut ranges: Vec<u8> = vec![];
        let mut schedule_phase = |phase, start: usize, items: usize| {
            let offset = ranges.len();
            ranges.extend(bytes_of(&[start as u32, items as u32]));
            ranges.resize(offset + RANGE_STRIDE, 0);
            schedule.push((phase, items, offset as u32));
        };
        schedule_phase(Phase::BeginBodies, 0, variables);
        if !problem.flows.is_empty() {
            schedule_phase(Phase::BreakLines, 0, problem.flows.len());
        }
        schedule_phase(Phase::Measure, 0, chunks);
        for level in &plan.factor_levels {
            schedule_phase(Phase::Factorise, level.start, level.len());
        }
        for level in &plan.substitution_levels {
            schedule_phase(Phase::Substitute, level.start, level.len());
        }
        schedule_phase(Phase::FindSlopes, 0, chunks);
        schedule_phase(Phase::AcceptExact, 0, islands);
        for _ in 0..4 {
            schedule_phase(Phase::Probe, 0, chunks);
            schedule_phase(Phase::Narrow, 0, islands);
        }
        schedule_phase(Phase::MoveBodies, 0, chunks);
        schedule_phase(Phase::Conclude, 0, islands);
        schedule_phase(Phase::Advance, 0, 1);

        let bodies = resting_bodies(problem, x);

        let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
        let upload = |label, contents: &[u8], usage| {
            // Bindings must not be empty, so documents without text still get one element.
            let contents = if contents.is_empty() { &[0; 16] } else { contents };
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage })
        };
        let reserve = |label, size: usize| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size.max(16) as u64,
                usage: storage,
                mapped_at_creation: false,
            })
        };
        let range_buffer = upload("ranges", &ranges, wgpu::BufferUsages::UNIFORM);
        let config_buffer =
            upload("config", bytes_of(&config), wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST);
        let uploaded_rows = gpu_rows(&problem.rows, config.softening);
        let rows_buffer = upload("rows", cast_slice(&uploaded_rows), storage);
        let row_states = reserve("row states", rows * size_of::<RowState>());
        let plan_buffer = upload("plan", cast_slice(&tape), storage);
        let values = reserve("factor", (sums_at + chunks * SUMS) * size_of::<Wide>());
        let bodies = upload("geometry", cast_slice(&bodies), storage);
        let flows = upload("flows", cast_slice(&flow_words), storage);
        let flow_positions = reserve("flow positions", problem.flow_items.len() * 8);
        let control = reserve("control", size_of::<Control>() + islands * size_of::<IslandState>());

        let range_binding = wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer: &range_buffer,
            offset: 0,
            size: wgpu::BufferSize::new(8),
        });
        let buffers = [
            &config_buffer,
            &rows_buffer,
            &row_states,
            &plan_buffer,
            &values,
            &bodies,
            &flows,
            &flow_positions,
            &control,
        ];
        let mut entries = vec![wgpu::BindGroupEntry { binding: 0, resource: range_binding }];
        entries.extend(buffers.iter().enumerate().map(|(i, buffer)| wgpu::BindGroupEntry {
            binding: i as u32 + 1,
            resource: buffer.as_entire_binding(),
        }));
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("solver"),
            layout: &pipelines.layout,
            entries: &entries,
        });
        GpuSolver {
            uploaded_rows,
            uploaded_flows: flow_words,
            row_island: plan.row_island.clone(),
            is_awake: vec![true; islands],
            is_compact: plan.islands.iter().map(|island| island.is_compact).collect(),
            plan: plan_buffer,
            staging: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("progress"),
                size: size_of::<Control>() as u64,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            config,
            config_buffer,
            rows: rows_buffer,
            row_states,
            bodies,
            flows,
            flow_positions,
            control,
            bind_group,
            schedule,
            variable_count: variables,
            row_count: rows,
            flow_item_count: problem.flow_items.len(),
        }
    }

    pub fn encode_schedule(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &Pipelines,
        schedule: &[(Phase, usize, u32)],
        repeat: usize,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        for _ in 0..repeat {
            for (phase, items, offset) in schedule.iter().filter(|(_, items, _)| *items > 0) {
                let (_, _, workgroup) = Phase::ALL[*phase as usize];
                pass.set_pipeline(&pipelines.phases[*phase as usize]);
                pass.set_bind_group(0, &self.bind_group, &[*offset]);
                pass.dispatch_workgroups(items.div_ceil(workgroup) as u32, 1, 1);
            }
        }
    }

    pub fn set_time_step(&mut self, queue: &wgpu::Queue, time_step: Option<f64>) {
        self.config.time_step = time_step.map_or(0.0, |dt| dt as f32);
        queue.write_buffer(&self.config_buffer, 0, bytes_of(&self.config));
    }

    /// Uploads the given rows of a problem that has the same structure, and all line breaking input.
    /// Wakes the islands whose values differ from the last upload.
    pub fn update(&mut self, queue: &wgpu::Queue, problem: &Problem, rows: &[Range<usize>]) {
        assert_eq!(problem.rows.len(), self.row_count, "the structure changed, create a new solver");
        for range in rows {
            let new = gpu_rows(&problem.rows[range.clone()], self.config.softening);
            let old = &mut self.uploaded_rows[range.clone()];
            let changed: Vec<usize> = (0..new.len()).filter(|i| bytes_of(&new[*i]) != bytes_of(&old[*i])).collect();
            for run in changed.chunk_by(|a, b| b - a < 64) {
                let (first, last) = (run[0], run[run.len() - 1]);
                let offset = (range.start + first) * size_of::<GpuRow>();
                queue.write_buffer(&self.rows, offset as u64, cast_slice(&new[first..=last]));
            }
            for row in changed {
                self.is_awake[self.row_island[range.start + row] as usize] = true;
            }
            old.copy_from_slice(&new);
        }
        let flows = flow_tape(problem).0;
        if flows != self.uploaded_flows {
            queue.write_buffer(&self.flows, 0, cast_slice(&flows));
            let items_at = self.config.items_at as usize;
            for (i, flow) in problem.flows.iter().enumerate() {
                let head = i * 7..i * 7 + 7;
                let items = items_at + flow.items.start * 5..items_at + flow.items.end * 5;
                if [head, items].into_iter().any(|words| flows[words.clone()] != self.uploaded_flows[words]) {
                    self.is_awake[self.row_island[flow.height_row as usize] as usize] = true;
                }
            }
            self.uploaded_flows = flows;
        }
    }

    /// Uploads which islands to solve. Returns how many are compact and whether there are others.
    pub fn wake_islands(&mut self, queue: &wgpu::Queue) -> (usize, bool) {
        if self.config.time_step > 0.0 {
            self.is_awake.fill(true);
        }
        let awake = (0..self.is_awake.len()).filter(|i| self.is_awake[*i]);
        let (compact, others): (Vec<usize>, Vec<usize>) = awake.partition(|i| self.is_compact[*i]);
        let list: Vec<u32> = compact.iter().map(|i| *i as u32).collect();
        queue.write_buffer(&self.plan, self.config.awake_at as u64 * 4, cast_slice(&list));
        let states: Vec<IslandState> = self
            .is_awake
            .iter()
            .zip(&self.is_compact)
            .map(|(awake, compact)| if *awake && !compact { IslandState::AWAKE } else { IslandState::ASLEEP })
            .collect();
        if !others.is_empty() {
            queue.write_buffer(&self.control, size_of::<Control>() as u64, cast_slice(&states));
        }
        self.is_awake.fill(false);
        (compact.len(), !others.is_empty())
    }

    /// Solves all awake islands. Remembered forces and velocity carry over from the last solve.
    pub fn solve(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, pipelines: &Pipelines) -> Report {
        let (compact, has_others) = self.wake_islands(queue);
        let max_steps = self.config.max_steps as usize;
        let mut encoder = device.create_command_encoder(&Default::default());
        // Neither phase uses its range, so any offset will do.
        let start = [(Phase::Begin, TRACE_STEPS, 0), (Phase::Settle, compact, 0)];
        self.encode_schedule(&mut encoder, pipelines, &start, 1);
        if has_others {
            self.encode_schedule(&mut encoder, pipelines, &self.schedule[..1], 1);
        }
        let mut encoded = 0;
        // Small edits settle in the first batch. Long solves should not wait for the CPU often.
        let mut batch = 4;
        loop {
            if has_others {
                let steps = batch.min(max_steps - encoded);
                batch *= 2;
                self.encode_schedule(&mut encoder, pipelines, &self.schedule[1..], steps);
                encoded += steps;
            }
            let size = size_of::<Control>() as u64;
            encoder.copy_buffer_to_buffer(&self.control, 0, &self.staging, 0, size);
            queue.submit([encoder.finish()]);
            let control: Control = map(device, &self.staging)[0];
            if !has_others || control.done == 1 || encoded == max_steps {
                // Every solve takes at least one step, and steps after the last one stay zero.
                let is_used = |[movement, violation]: &[f32; 2]| *movement > 0.0 || *violation > 0.0;
                let count = control.trace.iter().rposition(is_used).map_or(1, |last| last + 1);
                let steps = control.trace[..count]
                    .iter()
                    .map(|[movement, violation]| Step { movement: *movement as f64, violation: *violation as f64 })
                    .collect();
                return Report { steps, converged: control.failed == 0 && (!has_others || control.done == 1) };
            }
            encoder = device.create_command_encoder(&Default::default());
        }
    }

    /// Replaces the geometry, for example with the result of the reference solver.
    pub fn write_geometry(&mut self, queue: &wgpu::Queue, problem: &Problem, x: &[f64], flow_positions: &[[f64; 2]]) {
        assert_eq!(x.len(), self.variable_count, "geometry belongs to another problem");
        self.is_awake.fill(true);
        queue.write_buffer(&self.bodies, 0, cast_slice(&resting_bodies(problem, x)));
        let positions: Vec<[f32; 2]> = flow_positions.iter().map(|p| p.map(|v| v as f32)).collect();
        queue.write_buffer(&self.flow_positions, 0, cast_slice(&positions));
    }

    pub fn read_geometry(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<f64> {
        read::<Body>(device, queue, &self.bodies, self.variable_count).iter().map(|body| narrow(body.x)).collect()
    }

    pub fn read_forces(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<f64> {
        read::<RowState>(device, queue, &self.row_states, self.row_count).iter().map(|row| narrow(row.force)).collect()
    }

    pub fn read_flow_positions(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<[f64; 2]> {
        read::<[f32; 2]>(device, queue, &self.flow_positions, self.flow_item_count)
            .iter()
            .map(|position| position.map(f64::from))
            .collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub steps: Vec<Step>,
    pub converged: bool,
}

/// Copies a buffer to the CPU and waits for it.
pub fn read<T: Pod>(device: &wgpu::Device, queue: &wgpu::Queue, source: &wgpu::Buffer, count: usize) -> Vec<T> {
    if count == 0 {
        return vec![];
    }
    let size = (count * size_of::<T>()) as u64;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(source, 0, &staging, 0, size);
    queue.submit([encoder.finish()]);
    map(device, &staging)
}

/// Waits for the GPU and copies a mappable buffer.
pub fn map<T: Pod>(device: &wgpu::Device, staging: &wgpu::Buffer) -> Vec<T> {
    staging.slice(..).map_async(wgpu::MapMode::Read, |result| result.expect("readback failed"));
    device.poll(wgpu::PollType::wait_indefinitely()).expect("device lost during readback");
    let view = staging.slice(..).get_mapped_range().expect("buffer is mapped");
    let values = view.chunks_exact(size_of::<T>()).map(bytemuck::pod_read_unaligned).collect();
    drop(view);
    staging.unmap();
    values
}
