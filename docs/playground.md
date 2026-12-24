# Playground

```sh
cargo run --release -p playground
```

![The Design card of a selected element](figures/editing.png)

Click an element to select it, then pick what to edit from the bar above it or press its key. Only
one card is open at a time.

| Key | |
|---|---|
| `D` | Design: fixed, fit or fill (`2fr`), what it sticks to, how children are placed and clipped, colours, opacity, backdrop blur |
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

Inside a free container, Position in the Design card says what an element sticks to on each axis: the
start, the middle, the end or both sides. It then follows when the container is resized. The number is
the distance from the container's padding, so 0 lies on the padding. Dragging the element changes the
distance and snaps to the padding. Selecting an element together with its free container and choosing
Connect, Align does the same.

In Design, drag the marks in gaps and padding on the canvas to change them.

Taking an element out of its parent removes the constraints between the two, and those to anything it
leaves behind there. Its other constraints stay. Moving it in the outliner changes only the parent.
