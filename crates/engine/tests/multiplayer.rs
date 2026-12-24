//! Peers only exchange changes of the document. All of them have to end up with the same document and the
//! same layout, whatever they did at the same time.

use layout_engine::constraint::{Axis, Constraint, NodeId, Relation, Rule, Strength, anchor};
use layout_engine::cpu::{Settings, solve};
use layout_engine::document::{Align, Cell, Document, Element, Extent, Ids, Justify, Layout, Material, Track};
use layout_engine::lower::FixedWidthShaper;
use layout_engine::parts::{Changes, Parts};
use layout_engine::shared::{Change, Shared};
use layout_engine::variables::{Property, Value, Variable};

/// Lays a document out while it is edited, starting from the layout before each edit.
#[derive(Default)]
pub struct Editor {
    pub document: Document,
    pub parts: Parts,
}

impl Editor {
    pub fn open(document: &Document) -> Editor {
        let mut editor = Editor::default();
        editor.show(document.clone());
        editor
    }

    pub fn show(&mut self, document: Document) {
        let edited = document.changed_roots(&self.document);
        let changes = self.parts.update(&document, &edited, &FixedWidthShaper);
        self.document = document;
        self.solve(&changes);
    }

    /// What happens when an edit is over.
    pub fn settle(&mut self) {
        let changes = self.parts.restart(&self.document);
        self.solve(&changes);
    }

    pub fn solve(&mut self, changes: &Changes) {
        for key in changes.added.iter().chain(&changes.revalued) {
            let part = self.parts.parts.get_mut(key).expect("changed parts exist");
            let solution = solve(&part.lowered.problem, &part.plan, &mut part.state, Settings::REST);
            assert!(solution.converged, "part {key} did not converge");
            part.geometry = solution.x;
        }
    }

    pub fn layout(&self) -> Vec<(NodeId, [f64; 4])> {
        let rect = |id: &NodeId| {
            let part = self.parts.part_of(&self.document, *id);
            let base = part.lowered.problem.index[id] * 4;
            (*id, std::array::from_fn(|edge| part.geometry[base + edge]))
        };
        self.document.elements.keys().map(rect).collect()
    }
}

pub fn square(x: f64, y: f64) -> Element {
    Element { position: [x, y], size: [Extent::px(100.0); 2], ..Element::new("Square") }
}

/// Moves `id` along `path` and expects the layout of a document that was just opened.
pub fn drag(document: &Document, id: NodeId, path: &[[f64; 2]]) {
    let mut editor = Editor::open(document);
    for position in path {
        let mut document = editor.document.clone();
        document.element_mut(id).position = *position;
        editor.show(document);
    }
    editor.settle();
    assert_eq!(editor.layout(), Editor::open(&editor.document).layout(), "after dragging along {path:?}");
}

#[test]
fn layout_does_not_depend_on_the_path_of_a_drag() {
    let mut document = Document::default();
    let still = document.add(None, square(0.0, 0.0));
    let moved = document.add(None, square(-300.0, 10.0));
    let rule = Rule::Separate { a: still, b: moved, gap: 8.0 };
    document.constrain(Constraint { rule, strength: Strength::Required });
    for side in [-1.0, 1.0] {
        drag(&document, moved, &[[side * 90.0, 10.0], [side * 40.0, 10.0], [10.0, 20.0]]);
    }

    // Nothing pulls this one to its position.
    let mut document = Document::default();
    let material = Material { stiffness: 0.0, ..Material::RIGID };
    let loose = document.add(None, Element { material, ..square(0.0, 0.0) });
    drag(&document, loose, &[[50.0, 50.0]]);
}

/// Lets two peers edit the same document at the same time and returns what both of them see afterwards.
/// Merges like Yjs: the higher peer wins where both set the same value, and removed elements stay removed.
pub fn edit_together(base: &Document, edits: [&dyn Fn(&mut Document); 2]) -> Document {
    let mut shared = Shared::default();
    base.changes_since(&Document::default()).into_iter().for_each(|change| shared.apply(change));
    let mut peers = [1, 2].map(|peer| Editor::open(&shared.resolve(Ids { peer, next: 0 })));
    let mut changes = vec![];
    for (peer, edit) in peers.iter_mut().zip(edits) {
        let mut document = peer.document.clone();
        edit(&mut document);
        changes.extend(document.changes_since(&peer.document));
        // Both have seen a different layout before they hear from each other.
        peer.show(document);
    }
    let (removals, others): (Vec<_>, Vec<_>) = changes.into_iter().partition(|change| matches!(change, Change::Remove(_)));
    others.into_iter().chain(removals).for_each(|change| shared.apply(change));
    let [first, second] = peers.map(|mut peer| {
        peer.show(shared.resolve(peer.document.ids));
        peer.settle();
        assert_eq!(peer.layout(), Editor::open(&peer.document).layout(), "the layout depends on earlier edits");
        (peer.layout(), Document { ids: Ids::default(), ..peer.document })
    });
    assert_eq!(first, second, "the peers disagree");
    first.1
}

pub fn frame(layout: Layout) -> Element {
    Element { layout, size: [Extent::px(400.0); 2], ..Element::new("Frame") }
}

#[test]
fn different_attributes_are_both_kept() {
    let mut base = Document::default();
    let id = base.add(None, square(0.0, 0.0));
    let merged = edit_together(&base, [
        &|document| document.element_mut(id).size[0] = Extent::px(250.0),
        &|document| document.element_mut(id).style.fill = [1.0, 0.0, 0.0, 1.0],
    ]);
    assert_eq!(merged.element(id).size[0], Extent::px(250.0));
    assert_eq!(merged.element(id).style.fill, [1.0, 0.0, 0.0, 1.0]);
}

#[test]
fn elements_added_in_the_same_place_are_both_kept() {
    let mut base = Document::default();
    let row = base.add(None, frame(Layout::Wrap { gap: 8.0 }));
    let [first, last] = [0; 2].map(|_| base.add(Some(row), square(0.0, 0.0)));
    let insert = |document: &mut Document| {
        for _ in 0..40 {
            let id = document.add(Some(row), square(0.0, 0.0));
            document.reparent(id, Some(row), Some(last));
        }
    };
    let mut merged = edit_together(&base, [&insert, &insert]);
    let children = merged.element(row).children.clone();
    assert_eq!((children.len(), children[0], children[81]), (82, first, last));

    // There is still room between any two of them.
    merged.ids.peer = 3;
    for before in children {
        let id = merged.add(Some(row), square(0.0, 0.0));
        merged.reparent(id, Some(row), Some(before));
    }
    let orders: Vec<_> = merged.element(row).children.iter().map(|id| &merged.element(*id).order).collect();
    assert!(orders.is_sorted_by(|a, b| a < b));
}

#[test]
fn elements_moved_into_each_other_stay() {
    let mut base = Document::default();
    let [a, b] = [0.0, 500.0].map(|x| base.add(None, Element { position: [x, 0.0], ..frame(Layout::Free) }));
    let merged = edit_together(&base, [
        &|document| document.reparent(a, Some(b), None),
        &|document| document.reparent(b, Some(a), None),
    ]);
    assert_eq!((merged.roots.clone(), merged.element(a).parent), (vec![b], Some(b)));
}

#[test]
fn elements_outlive_a_parent_that_is_removed() {
    let mut base = Document::default();
    let parent = base.add(None, frame(Layout::Free));
    let other = base.add(None, square(500.0, 0.0));
    let merged = edit_together(&base, [&|document| document.remove(parent), &|document| {
        document.reparent(other, Some(parent), None);
        document.add(Some(parent), square(10.0, 10.0));
    }]);
    assert_eq!(merged.roots.len(), 2);
    assert!(merged.elements.values().all(|element| element.parent.is_none()));
}

#[test]
fn constraints_on_removed_elements_do_nothing() {
    let mut base = Document::default();
    let [a, b] = [0.0, 500.0].map(|x| base.add(None, square(x, 0.0)));
    let merged = edit_together(&base, [&|document| document.remove(b), &|document| {
        let [a, b] = [a, b].map(|id| anchor(id, Axis::X, 0.0));
        let rule = Rule::Place { a, b, offset: 0.0, relation: Relation::Equal };
        document.constrain(Constraint { rule, strength: Strength::Required });
    }]);
    assert!(merged.constraints.is_empty());
}

#[test]
fn layouts_fit_after_merging() {
    let mut base = Document::default();
    let grid = |count| Layout::Grid { columns: vec![Track::Fr(1.0); count], rows: vec![], gap: 8.0 };
    let parent = base.add(None, frame(grid(3)));
    let child = base.add(Some(parent), Element { size: [Extent::CONTENT; 2], ..Element::new("Cell") });
    let cell = Some(Cell { column: 2, row: 0, column_span: 1, row_span: 1 });
    let merged = edit_together(&base, [
        &|document| document.element_mut(parent).layout = grid(2),
        &|document| document.element_mut(child).cell = cell,
    ]);
    assert_eq!(merged.element(child).cell, None);

    let merged = edit_together(&base, [
        &|document| document.element_mut(parent).layout = Layout::Wrap { gap: 8.0 },
        &|document| document.element_mut(parent).size[0] = Extent::HUG,
    ]);
    assert!(matches!(merged.element(parent).layout, Layout::Row { .. }));
}

#[test]
fn links_follow_the_merged_variables() {
    let mut base = Document::default();
    let id = base.add(None, frame(Layout::Row { gap: 8.0, justify: Justify::Start, align: Align::Start }));
    let variable = |value| Variable { name: "Space".into(), value: Value::Distance(value) };
    let space = base.add_variable(variable(8.0));
    let link = |document: &mut Document| {
        document.element_mut(id).links.insert(Property::Gap, space);
    };
    let merged = edit_together(&base, [&|document| document.set_variable(space, variable(20.0)), &link]);
    assert_eq!(merged.element(id).layout.gap(), Some(20.0));

    let merged = edit_together(&base, [&|document| document.remove_variable(space), &link]);
    assert!(merged.element(id).links.is_empty());
    assert_eq!(merged.element(id).layout.gap(), Some(8.0));
}
