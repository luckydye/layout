//! Elements that hug their content keep its size in containers that stretch everything else.

use layout_engine::cpu::{Settings, State, solve};
use layout_engine::document::{Align, Document, Element, Extent, Justify, Layout, Role, Track};
use layout_engine::estimate::estimate;
use layout_engine::lower::{FixedWidthShaper, lower};
use layout_engine::plan::Plan;
use layout_engine::scenes::{row, text};

#[test]
fn hugging_elements_are_not_stretched() {
    let column = Layout::Column { gap: 10.0, justify: Justify::Start, align: Align::Stretch };
    let grid = Layout::Grid { columns: vec![Track::Fr(1.0)], rows: vec![Track::Px(90.0); 2], gap: 10.0 };
    // The size of a stretched and of a hugging child with a content of 90 by 30.
    for (layout, stretched, hugging) in [
        (column, [300.0, 30.0], [90.0, 30.0]),
        (row(10.0, Align::Stretch), [90.0, 200.0], [90.0, 30.0]),
        (grid, [300.0, 90.0], [90.0, 30.0]),
    ] {
        let mut document = Document::default();
        let size = [Extent::px(300.0), Extent::px(200.0)];
        let root = document.add(None, Element { layout: layout.clone(), size, ..Element::new("Root") });
        let children = [Extent::CONTENT, Extent::HUG].map(|extent| {
            let element = Element { layout: row(10.0, Align::Start), size: [extent; 2], ..Element::new("Child") };
            let child = document.add(Some(root), element);
            for _ in 0..2 {
                document.add(Some(child), Element { size: [Extent::px(40.0), Extent::px(30.0)], ..Element::new("Box") });
            }
            child
        });
        let lowered = lower(&document, &FixedWidthShaper);
        let problem = &lowered.problem;
        let start = estimate(&document, &lowered);
        let solution = solve(problem, &Plan::new(problem), &mut State::new(problem), Settings::REST);
        assert!(solution.converged, "{layout:?} did not converge");
        for (name, x) in [("solution", &solution.x), ("estimate", &start)] {
            for (child, wanted) in children.iter().zip([stretched, hugging]) {
                let edges = &x[problem.index[child] * 4..][..4];
                let got = [edges[2] - edges[0], edges[3] - edges[1]];
                let is_close = got.iter().zip(wanted).all(|(got, wanted)| (got - wanted).abs() < 0.01);
                assert!(is_close, "{name} of {layout:?}: got {got:?}, wanted {wanted:?}");
            }
        }
    }
}

/// A text keeps its line when a container further up hugs it.
#[test]
fn hugging_grids_do_not_wrap_text() {
    let column = Layout::Column { gap: 0.0, justify: Justify::Start, align: Align::Stretch };
    let grid = Layout::Grid { columns: vec![Track::Fr(1.0); 2], rows: vec![], gap: 10.0 };
    let mut document = Document::default();
    let size = [Extent::px(900.0), Extent::px(200.0)];
    let root = document.add(None, Element { layout: column.clone(), size, ..Element::new("Root") });
    let grid = document.add(Some(root), Element { layout: grid, size: [Extent::HUG; 2], ..Element::new("Grid") });
    let texts = ["Climb", "The highest point"].map(|content| {
        let cell = document.add(Some(grid), Element { layout: column.clone(), padding: [14.0; 4], ..Element::new("Cell") });
        document.add(Some(cell), text(content, 12.0, [0.0; 4], Role::Paragraph))
    });
    let problem = lower(&document, &FixedWidthShaper).problem;
    let solution = solve(&problem, &Plan::new(&problem), &mut State::new(&problem), Settings::REST);
    assert!(solution.converged);
    let [short, long] = texts.map(|text| {
        let edges = &solution.x[problem.index[&text] * 4..][..4];
        [edges[2] - edges[0], edges[3] - edges[1]]
    });
    assert!((short[0] - long[0]).abs() < 0.1, "the columns differ: {short:?} and {long:?}");
    assert!((short[1] - long[1]).abs() < 0.1, "the longer text wraps: {short:?} and {long:?}");
}
