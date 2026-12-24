//! Every example scene resolves to the same geometry on the GPU and in the reference solver, although
//! the GPU starts from the estimate and the reference from nothing.

use layout_engine::cpu::{Settings, State, solve};
use layout_engine::estimate::estimate;
use layout_engine::lower::{FixedWidthShaper, lower};
use layout_engine::plan::Plan;
use layout_engine::scenes::scenes;
use layout_gpu::solver::{GpuSolver, Pipelines, Solved, Upload};

#[test]
fn gpu_matches_reference() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).expect("a GPU adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).expect("a GPU device");
    let pipelines = Pipelines::new(&device);
    let lopsided = scenes().into_iter().map(|(name, mut document)| {
        for id in document.elements.keys().copied().collect::<Vec<_>>() {
            let element = document.element_mut(id);
            element.padding[0] += 5.0;
            element.padding[3] += 3.0;
        }
        (name, document)
    });
    for (name, document) in scenes().into_iter().chain(lopsided) {
        let lowered = lower(&document, &FixedWidthShaper);
        let start = estimate(&document, &lowered);
        let problem = lowered.problem;
        let plan = Plan::new(&problem);
        let reference = solve(&problem, &plan, &mut State::new(&problem), Settings::REST);
        assert!(reference.converged, "{name}: the reference did not converge");

        let mut solver = GpuSolver::new(&device, &pipelines, Settings::REST);
        let upload = Upload { key: 0, problem: &problem, plan: &plan, x: &start };
        solver.edit(&device, &queue, &pipelines, &[], &[upload]);
        let Solved { report, geometry } = solver.solve(&device, &queue, &pipelines);
        assert!(report.converged, "{name}: the GPU did not converge");
        let (geometry, _) = &geometry[0];
        for id in document.elements.keys() {
            let base = problem.index[id] * 4;
            for v in base..base + 4 {
                let difference = (geometry[v] - reference.x[v]).abs();
                assert!(difference < 0.01, "{name}: element {id} differs by {difference} px");
            }
        }
    }
}
