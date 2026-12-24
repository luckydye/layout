Prototype created
 Material Layout v0.1
Download the WebGPU prototype
The standalone HTML prototype includes:
- GPU compute shader using WGSL.
- Three elements with different material properties.
- Iterative constraint solving.
- Adjustable container width and spacing.
- Adjustable solver iterations.
- Live width and constraint-error diagnostics.
- Stress testing with limited available space.

How to run: Open it in Chrome or Edge with WebGPU enabled. If opening the file directly doesn't work, serve it through localhost.
What we've actually implemented
The first experiment uses a Jacobi-style solver. Each GPU invocation calculates how much an element should expand or compress based on its material properties. Min/max constraints are enforced during solving.

One deliberate simplification: the resolved positions are read back to the CPU for canvas visualization. Eventually, I'd want the renderer to consume GPU-resident layout data directly.
What I'd build next
I would make the next iteration significantly more interesting: move from distributing widths in a row to a general 2D constraint graph.

That means:
- Independent X/Y position and width/height.
- Alignment constraints between arbitrary elements.
- Collision and separation constraints.
- Nested containers.
- Material compliance and stiffness.
That would be the first real test of whether this can become a general-purpose layout engine rather than just a GPU-powered Flexbox implementation.

[IDEA.md]

This is a much stronger architectural foundation. I'd use this as the project's actual specification and treat the previous prototype as a disposable experiment, not the basis of the implementation.

There are three decisions I'd make explicit before building further:
1. The constraint graph is the core of the engine. Flexbox, Grid and canvas positioning should be authoring abstractions that compile into the same underlying constraints.
2. The CPU implementation is the reference solver. We need correctness, deterministic results and measurable convergence before optimizing for WebGPU.
3. GPU residency is a first-class architectural requirement. We shouldn't design a CPU layout engine and later port it to the GPU.
Proposed first implementation milestone
I'd structure the initial codebase like this:
engine/
  core/
    document
    element
    constraint
    material
    geometry

  solver/
    interface
    cpu/
      solver
      constraints
      convergence

  gpu/
    device
    buffers
    pipelines
    shaders/

  renderer/
    webgpu/
    geometry
    camera

  adapters/
    flex/
    grid/
    canvas/

  examples/
    material-playground/
    freeform-canvas/
    document-layout/


First concrete deliverable
A small interactive 2D constraint playground with:
- Arbitrary rectangular elements.
- Independent parent-child and spatial relationships.
- Hard and soft constraints.
- Rigid, elastic and fluid materials.
- Alignment, distance, containment and collision constraints.
- CPU reference solver.
- WebGPU solver producing equivalent results.
- Live visualization of constraints, forces/corrections and convergence.
One particularly important design choice: I'd keep the solver independent of rendering and interaction. It should be possible to use this engine without a browser, DOM or canvas.

That gives us a potentially reusable layout engine rather than a UI framework with an unusual layout algorithm.

I'd make this the foundation and build the actual engine around it.