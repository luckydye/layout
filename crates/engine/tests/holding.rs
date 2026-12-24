//! Property test: children of a free container keep the distance they hold to its padding, whatever
//! the size of the container.

use layout_engine::cpu::{Settings, State, solve};
use layout_engine::document::{Document, Element, Extent, Hold};
use layout_engine::estimate::estimate;
use layout_engine::lower::{FixedWidthShaper, lower};
use layout_engine::plan::Plan;

pub const SIZE: f64 = 40.0;

pub fn holds() -> Vec<Hold> {
    [-12.0, 0.0, 25.0]
        .into_iter()
        .flat_map(|d| [Hold::Start(d), Hold::Center(d), Hold::End(d), Hold::Stretch([d, 5.0])])
        .collect()
}

/// Start and end inside a container of this size.
pub fn expected(hold: Hold, size: f64, [before, after]: [f64; 2]) -> [f64; 2] {
    match hold {
        Hold::Position => unreachable!("not tested here"),
        Hold::Start(d) => [before + d, before + d + SIZE],
        Hold::Center(d) => [(before + size - after - SIZE) / 2.0 + d, (before + size - after + SIZE) / 2.0 + d],
        Hold::End(d) => [size - after - d - SIZE, size - after - d],
        Hold::Stretch([start, end]) => [before + start, size - after - end],
    }
}

#[test]
fn held_children_follow_the_padding() {
    for size in [[200.0, 150.0], [731.0, 420.0]] {
        for padding in [[0.0; 4], [18.0; 4], [4.0, 30.0, 18.0, 0.0]] {
            let mut document = Document::default();
            let view = Element { size: size.map(Extent::px), padding, ..Element::new("View") };
            let view = document.add(None, view);
            let mut children = vec![];
            for across in holds() {
                for down in holds() {
                    let hold = [across, down];
                    let extent = hold.map(|hold| if matches!(hold, Hold::Stretch(_)) { Extent::CONTENT } else { Extent::px(SIZE) });
                    children.push((document.add(Some(view), Element { hold, size: extent, ..Element::new("Child") }), hold));
                }
            }
            let lowered = lower(&document, &FixedWidthShaper);
            let problem = &lowered.problem;
            let start = estimate(&document, &lowered);
            for x in [problem.initial.clone(), start.clone()] {
                let solution = solve(problem, &Plan::new(problem), &mut State::at(problem, x), Settings::REST);
                assert!(solution.converged);
                for (geometry, tolerance) in [(&solution.x, 0.01), (&start, 0.01)] {
                    for (id, hold) in &children {
                        for axis in 0..2 {
                            let edge = problem.index[id] * 4 + axis;
                            let got = [geometry[edge], geometry[edge + 2]];
                            let wanted = expected(hold[axis], size[axis], [padding[axis], padding[axis + 2]]);
                            let is_close = got.iter().zip(wanted).all(|(got, wanted)| (got - wanted).abs() < tolerance);
                            assert!(is_close, "{hold:?} in {size:?} with padding {padding:?}: got {got:?}, wanted {wanted:?}");
                        }
                    }
                }
            }
        }
    }
}

/// A container without a size of its own makes room for a child and both paddings.
#[test]
fn containers_fit_held_children() {
    for hold in [Hold::Start(0.0), Hold::Center(0.0), Hold::End(0.0)] {
        let mut document = Document::default();
        let view = document.add(None, Element { padding: [4.0, 30.0, 18.0, 0.0], ..Element::new("View") });
        document.add(Some(view), Element { hold: [hold; 2], size: [Extent::px(SIZE); 2], ..Element::new("Child") });
        let problem = lower(&document, &FixedWidthShaper).problem;
        let solution = solve(&problem, &Plan::new(&problem), &mut State::new(&problem), Settings::REST);
        let edges: Vec<f64> = solution.x.iter().map(|edge| (edge * 10.0).round() / 10.0).collect();
        let node = problem.index[&view] * 4;
        assert_eq!([edges[node + 2] - edges[node], edges[node + 3] - edges[node + 1]], [SIZE + 22.0, SIZE + 30.0], "{hold:?}");
    }
}
