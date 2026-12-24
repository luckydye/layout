//! Solve time against element count: `cargo run --release --example scaling -- board 1000`
//! Solves from the estimate, then after resizing one root by 10 px, then after resizing all of them.

use layout_engine::cpu::{Settings, State, solve};
use layout_engine::document::{Document, Preferred};
use layout_engine::estimate::estimate;
use layout_engine::lower::{FixedWidthShaper, lower, relower};
use layout_engine::plan::Plan;
use layout_engine::scenes::{board, chain};
use layout_gpu::solver::{GpuSolver, Pipelines};
use std::time::Instant;

pub fn widen_roots(document: &mut Document, count: usize) {
    for root in document.roots.clone().into_iter().take(count) {
        if let Preferred::Px(width) = &mut document.element_mut(root).size[0].preferred {
            *width += 10.0;
        }
    }
}

pub fn milliseconds<T>(work: impl FnOnce() -> T) -> (f64, T) {
    let start = Instant::now();
    let result = work();
    (start.elapsed().as_secs_f64() * 1e3, result)
}

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    let [_, kind, count] = &arguments[..] else { panic!("usage: scaling <board|chain> <count>") };
    let count = count.parse().expect("a count");
    let mut document = match kind.as_str() {
        "board" => board(count),
        "chain" => chain(count),
        _ => panic!("unknown scene {kind}"),
    };
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).expect("a GPU adapter");
    let limits = wgpu::DeviceDescriptor { required_limits: adapter.limits(), ..Default::default() };
    let (device, queue) = pollster::block_on(adapter.request_device(&limits)).expect("a GPU device");
    let pipelines = Pipelines::new(&device);

    let (lower_ms, mut lowered) = milliseconds(|| lower(&document, &FixedWidthShaper));
    let problem = lowered.problem.clone();
    let (plan_ms, plan) = milliseconds(|| Plan::new(&problem));
    let start_at = estimate(&document, &lowered);
    let mut state = State::at(&problem, start_at.clone());
    let mut solver = GpuSolver::new(&device, &pipelines, &problem, &plan, Settings::REST, &start_at);
    // The first submission waits for shader compilation and uploads.
    solver.read_geometry(&device, &queue);
    println!("{kind} {count}: {} elements, {} rows, {} levels, plan {plan_ms:.0} ms", document.elements.len(), problem.rows.len(), plan.depth());

    let everything = || vec![0..problem.rows.len()];
    let mut variants = vec![("cold", problem.clone(), lower_ms, everything())];
    widen_roots(&mut document, 1);
    let (patch_ms, changed) = milliseconds(|| relower(&document, &FixedWidthShaper, &mut lowered, document.roots[0]));
    assert!(lowered == lower(&document, &FixedWidthShaper), "patching must equal lowering again");
    variants.push(("one", lowered.problem.clone(), patch_ms, changed.expect("a resize keeps the structure")));
    widen_roots(&mut document, usize::MAX);
    let (lower_ms, lowered) = milliseconds(|| lower(&document, &FixedWidthShaper));
    variants.push(("all", lowered.problem, lower_ms, everything()));
    for (label, problem, lower_ms, changed) in &variants {
        let (update_ms, _) = milliseconds(|| solver.update(&queue, problem, changed));
        let (gpu_ms, report) = milliseconds(|| solver.solve(&device, &queue, &pipelines));
        let geometry = solver.read_geometry(&device, &queue);
        let (cpu_ms, reference) = milliseconds(|| solve(problem, &plan, &mut state, Settings::REST));
        let difference = (0..document.elements.len() * 4).map(|v| (geometry[v] - reference.x[v]).abs()).fold(0.0, f64::max);
        println!(
            "  {label:<5} lower {lower_ms:>6.2} ms   upload {update_ms:>5.2} ms   gpu {gpu_ms:>8.1} ms ({} steps{})   cpu {cpu_ms:>8.1} ms ({} steps{})   difference {difference:.4} px",
            report.steps.len(), if report.converged { "" } else { ", not converged" },
            reference.steps.len(), if reference.converged { "" } else { ", not converged" },
        );
    }
}
