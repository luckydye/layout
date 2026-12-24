# Layout

**A layout engine designed for editing, like Figma's auto layout.** A research prototype.

![The playground: the outliner, a design with a selected element, and its Design card](docs/figures/showcase.png)

Most layout engines are built to lay out a finished document. In an editor the document never is:
every pointer move is a new layout, elements are dragged in and out of containers, and people mix
strict structure with free placement. This project asks:

> Can one constraint model cover both auto layout and free placement, and can it be solved fast enough
> on the GPU to follow the pointer in documents of any size?

**What we found so far**

- One model is enough for rows, columns, wrapping, grids, free placement and text. They all compile to
  the same kind of constraint, and can be mixed in one design.
- The cost of an edit mostly follows what it touches, not the document. In the playground, resizing a
  card takes about 1 ms on boards of 7,000 and of 28,000 elements. Adding, deleting or moving an element
  takes 2 ms on the first and 6 ms on the second.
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
- The renderer reads the solver's geometry directly.
- Nothing waits for the GPU, so that it can run in a browser. While a solve is running, edits are collected
  and uploaded once it is done. Results for parts that were replaced in the meantime are dropped. What the
  GPU has solved comes back for hit testing and overlays.

**Made for editing**

- A document falls into *parts*: the trees below its top level elements, joined where a constraint
  connects them. An edit compiles, plans, uploads, solves and draws only the parts it touches. This holds
  for changes of structure too, such as adding, deleting and moving elements.
- Every part has its own place in the GPU buffers. It can be replaced while all others keep their
  geometry and forces.
- Changing a value, such as the width of an element, compiles only the constraints around it.
- The factorisation schedule depends on structure only, so dragging and resizing reuse it. Parts of
  equal structure, such as cards on a board, share one.
- Animation happens after solving: what is drawn moves towards the finished layout with mass and damping, so
  it cannot change the result.
- New documents start from a rough two-pass layout. It saves most of the steps.

## Results

Apple M5, macOS 27, single runs of the two example programs below, from before the solver stopped waiting for
the GPU. Expect some variation between runs.

**Editing.** A board of cards, each a small nested layout. "Compile" is CPU work, "solve" includes
submitting to and waiting for the GPU.

| Edit | Elements | Compile | Upload | Solve | Reference solver on the CPU |
|---|--:|--:|--:|--:|--:|
| Resize one card | 7,000 | 0.2 ms | 0.04 ms | 0.8 ms | < 0.1 ms |
| | 28,000 | 0.7 ms | 0.06 ms | 1.3 ms | < 0.1 ms |
| Add an element | 7,000 | 0.2 ms | 0.09 ms | 1.5 ms | 0.1 ms |
| | 28,000 | 0.7 ms | 0.12 ms | 3.3 ms | 0.1 ms |
| Delete an element | 7,000 | 0.2 ms | 0.06 ms | 0.8 ms | < 0.1 ms |
| | 28,000 | 0.6 ms | 0.07 ms | 1.9 ms | < 0.1 ms |
| Resize every card | 7,000 | 7.3 ms | 3.2 ms | 3.1 ms | 15.8 ms |
| | 28,000 | 30.1 ms | 13.3 ms | 16.0 ms | 61.9 ms |

Both solvers only see the parts that changed. For a single card that is so little work that the CPU is
faster, and most of the GPU's time is waiting. What still grows with the document is finding out what
changed, and copying the list of shapes to draw.

**Solving from scratch.** Steps and time until every edge has settled.

| Scene | Rows | CPU | GPU | Largest difference |
|---|--:|--:|--:|--:|
| Showcase (above) | 852 | 18 steps, 2.8 ms | 15 steps, 4.0 ms | < 0.0001 px |
| Application | 533 | 43 steps, 3.6 ms | 38 steps, 5.0 ms | 0.0002 px |
| Chain of 1,000 | 8,015 | 6 steps, 2.3 ms | 6 steps, 4.7 ms | < 0.0001 px |
| Board of 1,000 cards | 65,000 | 10 steps, 48.9 ms | 8 steps, 4 or 12 ms | < 0.0001 px |

The large board takes about 4 ms in some runs and about 12 ms in most. We suspect the clock speed of the
GPU, but have not confirmed it.

The GPU pays off with many independent parts. A single small design is still faster on the CPU. The
reference solver is written for clarity and runs on one thread, so it is no measure of what a tuned CPU
engine can do.

```sh
cargo run --release -p layout-gpu --example convergence           # every scene on both solvers
cargo run --release -p layout-gpu --example scaling -- board 1000 # edits by document size
cargo test --release --no-fail-fast                               # GPU against CPU, edits against starting over, engine against CSS
```

## Multiplayer

Peers exchange changes of the document and solve the layout on their own. The engine has no network and
no merging. It is made to work with a shared data type like [Yjs](https://github.com/yjs/yjs), without a
server that decides:

- `Document::changes_since` turns an edit into changes of single attributes. `Shared` takes the merged ones.
- `Shared::resolve` makes a document of the merged state. Where edits do not fit together, such as two
  elements moved into each other, every peer resolves them in the same way.
- `Parts::restart` ends an edit. It makes the layout depend on the document only, not on earlier edits.
- Peers need the same version of the engine, the same fonts, and a different `Ids::peer` each.

The playground does not connect to others yet.

## Open problems

- **Overflow.** `matches_css_flexbox` compares 300 random nested layouts with
  [Taffy](https://github.com/DioxusLabs/taffy) and **currently fails**. Many of them do not fit
  their container, and nearly all differ somewhere. With a single level of nesting, about four in five
  match. We know of two causes: the solver can stop while forces are still building up, and elements may
  get smaller than their padding. Where everything has room, `matches_css_flexbox_with_room` finds no
  difference.
- **Large trees.** A part is compiled as a whole when its structure changes. With 1,000 cards inside one
  frame instead of side by side, adding an element takes about 50 ms.
- **More than one answer.** "Never overlap" moves elements in the direction that needs the least
  movement, so the result depends on where they start. The same goes for contents that overflow. The start
  follows from the document alone, so equal documents look equal, but the choice can be surprising: a
  dragged element may jump when it is let go.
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
| [`crates/gpu`](crates/gpu) | WebGPU solver and renderer |
| [`crates/playground`](crates/playground) | The editor |
| [`docs/vision.md`](docs/vision.md) | What the project set out to do |
| [`docs/history`](docs/history) | The first experiment, a single row solved in the browser |
