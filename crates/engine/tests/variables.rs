//! Changing a variable moves everything that is linked to it, through an incremental compile.

use layout_engine::constraint::NodeId;
use layout_engine::cpu::{Settings, State, solve};
use layout_engine::document::{Document, Element, Extent};
use layout_engine::lower::{FixedWidthShaper, lower_part};
use layout_engine::parts::Parts;
use layout_engine::scenes::row;
use layout_engine::document::Align;
use layout_engine::variables::{Property, Value, Variable};

/// Distance from the left edge of every row to its first child, and between its children.
pub fn measure(document: &Document, parts: &Parts) -> Vec<[f64; 2]> {
    let distances = document.roots.iter().map(|root| {
        let part = parts.part_of(document, *root);
        let problem = &part.lowered.problem;
        assert!(part.lowered == lower_part(document, &[*root], &[], &FixedWidthShaper), "row {root} is out of date");
        let solution = solve(problem, &part.plan, &mut State::new(problem), Settings::REST);
        let edge = |id: NodeId, side: usize| solution.x[problem.index[&id] * 4 + side];
        let children = &document.element(*root).children;
        [edge(children[0], 0) - edge(*root, 0), edge(children[1], 0) - edge(children[0], 2)]
            .map(|distance| (distance * 100.0).round() / 100.0)
    });
    distances.collect()
}

#[test]
fn linked_elements_follow_their_variable() {
    let mut document = Document::default();
    for _ in 0..3 {
        let root = document.add(None, Element { layout: row(8.0, Align::Start), padding: [8.0; 4], ..Element::new("Row") });
        for _ in 0..2 {
            document.add(Some(root), Element { size: [Extent::px(20.0); 2], ..Element::new("Box") });
        }
    }
    let space = document.add_variable(Variable { name: "Space".into(), value: Value::Distance(8.0) });
    let [first, second, _] = document.roots[..] else { panic!("three rows") };
    document.element_mut(first).links.extend([(Property::Padding(0), space), (Property::Padding(3), space), (Property::Gap, space)]);
    document.element_mut(second).links.insert(Property::Gap, space);

    let mut parts = Parts::default();
    let mut before = Document::default();
    let mut update = |document: &Document| {
        let edited = document.changed_roots(&before);
        let count = edited.len();
        parts.update(document, &edited, &FixedWidthShaper);
        before = document.clone();
        (count, measure(document, &parts))
    };
    assert_eq!(update(&document), (3, vec![[8.0, 8.0]; 3]));

    let bigger = |value| Variable { name: "Space".into(), value: Value::Distance(value) };
    document.set_variable(space, bigger(20.0));
    assert_eq!(update(&document), (2, vec![[20.0, 20.0], [8.0, 20.0], [8.0, 8.0]]));

    // Only the linked sides follow.
    assert_eq!(document.element(first).padding, [20.0, 8.0, 8.0, 20.0]);

    // A value set by hand is no longer the variable's.
    let element = document.element_mut(first);
    element.padding[0] = 5.0;
    let variables = document.variables.clone();
    document.element_mut(first).unlink_changed(&variables);
    document.set_variable(space, bigger(30.0));
    assert_eq!(update(&document), (2, vec![[5.0, 30.0], [8.0, 30.0], [8.0, 8.0]]));
    assert_eq!(document.element(first).padding, [5.0, 8.0, 8.0, 30.0]);

    document.remove_variable(space);
    assert!(document.elements.values().all(|element| element.links.is_empty()));
    assert_eq!(update(&document).1, vec![[5.0, 30.0], [8.0, 30.0], [8.0, 8.0]]);
}

#[test]
fn links_survive_rounding() {
    let mut document = Document::default();
    let id = document.add(None, Element::new("Box"));
    let corners = document.add_variable(Variable { name: "Corners".into(), value: Value::Distance(8.0) });
    document.element_mut(id).set_property(Property::Radius, Value::Distance(8.0));
    document.element_mut(id).links.insert(Property::Radius, corners);
    document.set_variable(corners, Variable { name: "Corners".into(), value: Value::Distance(17.3) });
    let mut element = document.element(id).clone();
    assert_eq!(element.style.radius, 17.3);
    element.unlink_changed(&document.variables);
    assert_eq!(element.links.get(&Property::Radius), Some(&corners));
}
