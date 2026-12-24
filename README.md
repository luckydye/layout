# Material Layout

A constraint layout engine that resolves geometry on the GPU. See `IDEA.md` for the vision.

```sh
cargo run --release -p playground                          # interactive editor
cargo run --release -p layout-gpu --example convergence    # GPU against the reference solver
cargo run --release -p layout-gpu --example scaling -- board 5000
cargo test --release                                       # integration tests
```

## Playground

Click an element to select it, then pick what to edit from the bar above it or press its key. Only
one card is open at a time.

| Key | |
|---|---|
| `D` | Design: fixed, fit or fill (`2fr`), how children are placed and clipped, colours, opacity, backdrop blur |
| `X` | Extras: size limits, constraints, material. With several elements selected: connect them |
| `T` or double-click | Edit text in place |
| `I` `Space` | Solver, menu |
| `E` | Outliner: select, drag to reorder, double-click to rename. Its second tab holds accessibility |
| `Esc` / `Enter` | Close or select the parent / go inside |
| Arrows, `Alt` + arrows | Next element, reorder |
| `A` `Delete` `0` `V` | Add, delete, fit, show the constraints of the selection |

Drag a selected element within its row, column or grid to reorder it, or outside to take it out. Drop
it on a container to put it in. Hold `Cmd` to put it into the innermost element under the pointer.

While resizing, an edge snaps where the element fills its container, or fits its content if nothing
stretches it. It then keeps following that size instead of a fixed one.

Click a size in the label below an element to type an exact one.

Drag the round handles inside the corners to round them.

In Design, drag the marks in gaps and padding on the canvas to change them.

## How it works

1. `engine/document` holds the element tree: ownership, semantics and authored intent.
2. `engine/lower` compiles rows, columns, wrapping, grids, freeform positions and text into one
   vocabulary of constraints (`engine/constraint`).
3. `engine/problem` turns each constraint into linear rows with a compliance (how soft it is) and a
   force limit (when it gives way). The layout is where all forces balance.
4. `engine/plan` schedules a sparse factorisation in parallel levels. It depends on structure only,
   so dragging and resizing reuse it. Small islands of equal structure, such as cards on a board, are
   planned once.
5. `engine/cpu` is the reference solver in double precision. `gpu/solver` runs the same plan in WGSL,
   with pairs of f32 because WebGPU has no f64.
   A new document starts from `engine/estimate`, a rough layout in two passes over the tree. It does
   not decide the result, but saves most of the steps.
   Parts of a document that share no constraint are islands: each finds its own step length, stops
   on its own and sleeps until an edit touches it. Small islands are solved from start to finish in
   one workgroup, without waiting for the rest.
   Editing an element compiles and uploads only the constraints around it (`lower::relower`).
6. `gpu/renderer` draws and hit-tests straight from the solver's geometry buffer.

## Limits

- Small documents that form one large island, such as the Application scene, still solve faster on the
  CPU: waiting between passes costs more than the work.
- Structural edits (adding, removing, reparenting, switching between fixed and content size) compile
  the whole document and rebuild the plan on the CPU. On large documents that takes longer than the
  GPU solve.
- "Never overlap" picks the direction that needs the least movement. That problem has several valid
  answers, so the result depends on where elements start. All pairs are listed explicitly.
- Children of a wrapping container do not grow or shrink.
- Text breaks between words only. Bidirectional text and hyphenation are missing.
- Only focusable elements are exposed to screen readers, as a flat list in tab order.
