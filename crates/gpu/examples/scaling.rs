//! Solve time against element count: `cargo run --release --example scaling -- board 1000`
//! Solves from the estimate, then after each of a few edits. Edits compile only the parts they touch.

use layout_engine::constraint::NodeId;
use layout_engine::cpu::{self, Settings};
use layout_engine::document::{Document, Element, Extent, Preferred};
use layout_engine::lower::{FIRST_GUIDE, FixedWidthShaper};
use layout_engine::parts::{Changes, Parts};
use layout_engine::scenes::{board, chain};
use layout_gpu::solver::{GpuSolver, Pipelines, Report};
use std::collections::BTreeSet;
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

    let shaper = FixedWidthShaper;
    let mut parts = Parts::default();
    let (compile_ms, changes) = milliseconds(|| parts.update(&document, &BTreeSet::new(), &shaper));
    let mut solver = GpuSolver::new(&device, &pipelines, Settings::REST);
    solver.apply(&device, &queue, &pipelines, &parts, &changes);
    let everything: Vec<NodeId> = parts.parts.keys().copied().collect();
    // The first submission waits for shader compilation and uploads.
    solver.read(&device, &queue, &everything);
    let rows: usize = parts.parts.values().map(|part| part.lowered.problem.rows.len()).sum();
    println!("{kind} {count}: {} elements, {rows} rows, {} parts, {} plans", document.elements.len(), parts.parts.len(), parts.plans.len());

    let mut solve = |label: &str, parts: &mut Parts, changes: &Changes, compile_ms: f64| {
        let (upload_ms, _) = milliseconds(|| solver.apply(&device, &queue, &pipelines, parts, changes));
        let (gpu_ms, report) = milliseconds(|| solver.solve(&device, &queue, &pipelines));
        let (read_ms, solved) = milliseconds(|| solver.read(&device, &queue, &report.solved));
        let mut reference = Report { converged: true, ..Report::default() };
        let mut difference: f64 = 0.0;
        let mut cpu_ms = 0.0;
        for (key, (x, _)) in report.solved.iter().zip(solved) {
            let part = parts.parts.get_mut(key).expect("the solver has the same parts");
            let problem = &part.lowered.problem;
            let (part_ms, solution) = milliseconds(|| cpu::solve(problem, &part.plan, &mut part.state, Settings::REST));
            cpu_ms += part_ms;
            reference.include(&solution.steps, solution.converged);
            let is_element = |v: &usize| problem.nodes[v / 4] < FIRST_GUIDE;
            let differences = (0..x.len()).filter(is_element).map(|v| (x[v] - solution.x[v]).abs());
            difference = differences.fold(difference, f64::max);
        }
        let state = |report: &Report| {
            format!("{} steps{}", report.steps.len(), if report.converged { "" } else { ", not converged" })
        };
        println!(
            "  {label:<12} compile {compile_ms:>6.2} ms   upload {upload_ms:>5.2} ms   gpu {gpu_ms:>6.2} ms ({})   read {read_ms:>5.2} ms   cpu {cpu_ms:>7.1} ms ({})   difference {difference:.4} px",
            state(&report), state(&reference),
        );
    };
    // Already uploaded.
    solve("load", &mut parts, &Changes::default(), compile_ms);

    let before = document.clone();
    widen_roots(&mut document, 1);
    let (compile_ms, changes) = milliseconds(|| parts.update(&document, &document.changed_roots(&before), &shaper));
    solve("resize one", &mut parts, &changes, compile_ms);

    let before = document.clone();
    widen_roots(&mut document, usize::MAX);
    let (compile_ms, changes) = milliseconds(|| parts.update(&document, &document.changed_roots(&before), &shaper));
    solve("resize all", &mut parts, &changes, compile_ms);

    let before = document.clone();
    let element = Element { size: [Extent::px(60.0), Extent::px(24.0)], ..Element::new("New") };
    let added = document.add(Some(document.roots[0]), element);
    let (compile_ms, changes) = milliseconds(|| parts.update(&document, &document.changed_roots(&before), &shaper));
    solve("add one", &mut parts, &changes, compile_ms);

    let before = document.clone();
    document.remove(added);
    let (compile_ms, changes) = milliseconds(|| parts.update(&document, &document.changed_roots(&before), &shaper));
    solve("delete one", &mut parts, &changes, compile_ms);
}
