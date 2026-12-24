# Layout

**A layout engine designed for editing, like Figma's auto layout.** A research prototype.

![A design made of rows, columns, grids and free constraints, resolved by the engine](docs/figures/showcase.png)

Most layout engines are built to lay out a finished document. In an editor the document never is:
every pointer move is a new layout, elements are dragged in and out of containers, and people mix
strict structure with free placement. This project asks:

> Can one constraint model cover both auto layout and free placement, and can it be solved fast enough
> on the GPU to follow the pointer in documents of any size?

**What we found so far**

- One model is enough for rows, columns, wrapping, grids, free placement and text. They all compile to
  the same kind of constraint, and can be mixed in one design.
- The cost of an edit follows what it touches, not the document. Resizing one card takes about 1 ms on
  a board of 7,000 elements, and on one of 28,000.
- A GPU can solve this without giving up accuracy: it agrees with a double precision reference to
  0.0002 px in all nine example scenes.
- Overflow is not solved yet. Where content does not fit, results can differ from CSS
  ([open problems](#open-problems)).

## Try it

Needs Rust 1.95 or newer and a GPU that [wgpu](https://wgpu.rs) supports.

```sh
cargo run --release -p playground
```

Click an element, drag its edges, pull it out of its parent. The [playground guide](docs/playground.md)
lists all shortcuts.

## Method

**Three structures.** The element tree says what elements are, the constraint graph where they belong,
and the render graph how they are painted. An element can be aligned to something outside its parent.

**Everything is a constraint.** The four edges of an element are the unknowns $x$. A constraint is one
or more linear rows with an error $e = c \cdot x - t$, a compliance $\alpha$ (how soft it is) and force
limits (when it gives way). It pushes back with

$$f = \mathrm{clamp}(-e / \alpha,\ f_{min},\ f_{max})$$

and the layout is where all forces balance. "Fill the container", "hug the content" and "stay inside"
differ only in how strongly they push, so conflicts have a defined winner instead of an error.

**The solver.** Nearly rigid rows next to soft ones make the system very stiff. An augmented Lagrangian
method handles this: rigid rows are softened by $\sigma$ and remember their force $\lambda$ from round
to round,

$$f = \mathrm{clamp}\left(\frac{\sigma\lambda - e}{\alpha + \sigma},\ f_{min},\ f_{max}\right)$$

Each round is minimised by Newton steps with a sparse direct factorisation and a line search. Lines of
text and wrapping containers are broken again at the start of a round.

**On the GPU**

- The elimination order is chosen so that independent variables are eliminated together. A chain of
  1,000 elements needs 42 levels instead of thousands of sequential steps.
- Parts of the document that share no constraint are *islands*. Each converges on its own and sleeps
  until an edit touches it. Small ones are solved from start to finish in a single workgroup.
- WGSL has no f64, so sensitive values are pairs of f32.
- The renderer and hit testing read the solver's geometry directly.

**Made for editing**

- An edit compiles and uploads only the constraints around the element.
- The factorisation schedule depends on structure only, so dragging and resizing reuse it. Islands of
  equal structure, such as cards on a board, are planned once.
- New documents start from a rough two-pass layout. It saves most of the steps.

## Results

Apple M5, macOS 27, single runs of the two example programs below. Expect some variation between runs.

**Editing.** A board of cards, each a small nested layout. "Compile" is CPU work, "solve" includes
submitting to and waiting for the GPU.

| Edit | Elements | Compile | Upload | Solve | Reference solver on the CPU |
|---|--:|--:|--:|--:|--:|
| Resize one card | 7,000 | 0.03 ms | 0.13 ms | 0.7 ms | 9.5 ms |
| | 28,000 | 0.03 ms | 0.22 ms | 0.7 ms | 30.1 ms |
| Resize every card | 7,000 | 6.4 ms | 2.0 ms | 3.0 ms | 14.6 ms |
| | 28,000 | 23.1 ms | 3.1 ms | 11.0 ms | 71.4 ms |

**Solving from scratch.** Steps and time until every edge has settled.

| Scene | Rows | CPU | GPU | Largest difference |
|---|--:|--:|--:|--:|
| Showcase (above) | 852 | 18 steps, 3.4 ms | 15 steps, 4.2 ms | < 0.0001 px |
| Application | 533 | 43 steps, 3.3 ms | 38 steps, 5.2 ms | 0.0002 px |
| Chain of 1,000 | 8,015 | 6 steps, 2.4 ms | 6 steps, 5.5 ms | < 0.0001 px |
| Board of 1,000 cards | 65,000 | 10 steps, 53.7 ms | 8 steps, 4.5 ms | < 0.0001 px |

The GPU pays off with many independent parts. A single small design is still faster on the CPU. The
reference solver is written for clarity and runs on one thread, so it is no measure of what a tuned CPU
engine can do.

```sh
cargo run --release -p layout-gpu --example convergence           # every scene on both solvers
cargo run --release -p layout-gpu --example scaling -- board 1000 # edits by document size
cargo test --release --no-fail-fast                               # GPU against CPU, engine against CSS
```

## Open problems

- **Overflow.** `matches_css_flexbox` compares 300 random nested layouts with
  [Taffy](https://github.com/DioxusLabs/taffy) and **currently fails**. Many of them do not fit
  their container, and nearly all differ somewhere. With a single level of nesting, about four in five
  match. We know of two causes: the solver can stop while forces are still building up, and elements may
  get smaller than their padding.
- **Structural edits.** Adding, removing or moving elements compiles and plans the whole document again
  on the CPU. That takes longer than the solve on large documents.
- **More than one answer.** "Never overlap" moves elements in the direction that needs the least
  movement, so the result depends on where they start.
- **No comparison with a conventional engine's speed yet.** Only results are compared so far.
- **Missing.** Growing and shrinking inside wrapping containers, bidirectional text, hyphenation, and a
  nested accessibility tree (focusable elements are exposed as a flat list).

## Related work

- [Cassowary](https://doi.org/10.1145/504704.504705) (Badros, Borning, Stuckey, 2001) solves linear
  constraints for user interfaces incrementally with the simplex method.
- [XPBD](https://doi.org/10.1145/2994258.2994272) (Macklin, Müller, Chentanez, 2016) describes the
  stiffness of simulated constraints by compliance, as we do for layout.
- [Augmented Vertex Block Descent](https://graphics.cs.utah.edu/research/projects/avbd/) (Giles, Diaz,
  Yuksel, 2025) uses an augmented Lagrangian for hard constraints in physics on the GPU.
- [Taffy](https://github.com/DioxusLabs/taffy) implements CSS layout in Rust. We test against it.

## Repository

| | |
|---|---|
| [`crates/engine`](crates/engine) | Document model, constraints, planning and the reference solver. No GPU or window needed |
| [`crates/gpu`](crates/gpu) | WebGPU solver, renderer and hit testing |
| [`crates/playground`](crates/playground) | The editor |
| [`docs/vision.md`](docs/vision.md) | What the project set out to do |
| [`docs/history`](docs/history) | The first experiment, a single row solved in the browser |
