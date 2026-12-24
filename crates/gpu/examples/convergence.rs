//! Compares both solvers: `cargo run --release --example convergence [scene name]`

use layout_engine::cpu::{Settings, State, solve};
use layout_engine::lower::{FixedWidthShaper, lower};
use layout_engine::plan::Plan;
use layout_engine::scenes::scenes;
use layout_gpu::solver::{GpuSolver, Pipelines};
use std::time::Instant;

fn main() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).expect("a GPU adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).expect("a GPU device");
    let pipelines = Pipelines::new(&device);
    println!("{}\n", adapter.get_info().name);
    println!(
        "{:<16}{:>7}{:>7}{:>8}{:>9} |{:>6}{:>9}{:>11} |{:>6}{:>9}{:>11} |{:>12}",
        "scene", "nodes", "rows", "levels", "plan ms", "cpu", "ms", "violation", "gpu", "ms", "violation", "difference"
    );
    // The first solve on a device also pays for its start-up.
    let warm_up = lower(&scenes()[0].1, &FixedWidthShaper).problem;
    let plan = Plan::new(&warm_up);
    GpuSolver::new(&device, &pipelines, &warm_up, &plan, Settings::REST, &warm_up.initial).solve(&device, &queue, &pipelines);

    let filter = std::env::args().nth(1).unwrap_or_default();
    for (name, document) in scenes().into_iter().filter(|(name, _)| name.contains(&filter)) {
        let problem = lower(&document, &FixedWidthShaper).problem;
        let start = Instant::now();
        let plan = Plan::new(&problem);
        let planning = start.elapsed();

        let start = Instant::now();
        let reference = solve(&problem, &plan, &mut State::new(&problem), Settings::REST);
        let cpu_time = start.elapsed();

        let mut solver = GpuSolver::new(&device, &pipelines, &problem, &plan, Settings::REST, &problem.initial);
        let start = Instant::now();
        let report = solver.solve(&device, &queue, &pipelines);
        let gpu_time = start.elapsed();
        let geometry = solver.read_geometry(&device, &queue);

        let elements = document.elements.len() * 4;
        let difference =
            (0..elements).map(|v| (geometry[v] - reference.x[v]).abs()).fold(0.0, f64::max);
        let steps = |count: usize, converged: bool| format!("{count}{}", if converged { "" } else { "!" });
        println!(
            "{:<16}{:>7}{:>7}{:>8}{:>9.2} |{:>6}{:>9.2}{:>11.5} |{:>6}{:>9.2}{:>11.5} |{:>9.4} px",
            name,
            problem.nodes.len(),
            problem.rows.len(),
            plan.depth(),
            planning.as_secs_f64() * 1e3,
            steps(reference.steps.len(), reference.converged),
            cpu_time.as_secs_f64() * 1e3,
            reference.steps.last().expect("a step").violation,
            steps(report.steps.len(), report.converged),
            gpu_time.as_secs_f64() * 1e3,
            report.steps.last().expect("a step").violation,
            difference,
        );
    }
    println!("\nSteps marked ! did not converge.");
}
