# Playground

```sh
cargo run --release -p playground
```

![The Design card of a selected element](figures/showcase.png)

Click an element to select it, then pick what to edit from the bar above it or press its key. Only
one card is open at a time.

| Key | |
|---|---|
| `D` | Design: fixed, fit or fill (`2fr`), what it sticks to, how children are placed and clipped, colours, opacity, backdrop blur |
| `X` | Extras: size limits, constraints, material. With several elements selected: connect them |
| `T` or double-click | Edit text in place |
| `I` `Space` | Solver, menu |
| `E` | Outliner: select, drag to reorder, double-click to rename. Its other tabs hold variables and accessibility |
| `Esc` / `Enter` | Close or select the parent / go inside |
| Arrows, `Alt` + arrows | Next element, reorder |
| `Cmd C` `Cmd V` `Cmd D` | Copy, paste, duplicate the selection |
| `A` `Delete` `0` `V` | Add, delete, fit, show the constraints of the selection |

Drag a selected element within its row, column or grid to reorder it, or outside to take it out. Drop
it on a container to put it in. Hold `Cmd` to put it into the innermost element under the pointer.

Pasting puts the copies into the selected element, or on the canvas if nothing is selected. If a text, the
original or a copy of it is selected, they go beside it. Duplicating always puts them beside the originals.
Constraints between copied elements are copied too, those to anything else are not.

While resizing, an edge snaps where the element fits its content, and where it fills its container. It
then keeps following that size instead of a fixed one.

Click a size in the label below an element to type an exact one.

Drag the round handles inside the corners to round them.

Inside a free container, Position in the Design card says what an element sticks to on each axis: the
start, the middle, the end or both sides. It then lies on the container's padding, and follows when the
container or its padding changes. Dragging the element keeps it at a distance from there, and snaps back
to the padding. Selecting an element together with its free container and choosing
Connect, Align does the same.

In Design, drag the marks in gaps and padding on the canvas to change them. A padding mark changes only
its side; hold `Alt` to change the opposite side too, or `Shift` for all four. Both are also in the card,
where the button beside the padding shows a field for each side. Clicking it again uses the left padding
on every side.

Variables are named colours and distances. In Design, click the diamond beside a fill, border, text
colour, gap, padding or corner radius to use one, or to make one from the current value. Changing a variable in the
outliner changes everything that uses it. Changing the value on an element detaches it.

Taking an element out of its parent removes the constraints between the two, and those to anything it
leaves behind there. Its other constraints stay. Moving it in the outliner changes only the parent.
