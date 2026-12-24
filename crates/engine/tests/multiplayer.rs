//! Peers only exchange changes of the document, so equal documents need equal layouts on all of them.

use layout_engine::constraint::{Constraint, NodeId, Rule, Strength};
use layout_engine::cpu::{Settings, solve};
use layout_engine::document::{Document, Element, Extent, Material};
use layout_engine::lower::FixedWidthShaper;
use layout_engine::parts::{Changes, Parts};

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
        }
    }

    pub fn layout(&self) -> Vec<(NodeId, [f64; 4])> {
        let rect = |id: &NodeId| {
            let part = self.parts.part_of(&self.document, *id);
            let base = part.lowered.problem.index[id] * 4;
            (*id, std::array::from_fn(|edge| part.state.x[base + edge]))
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
    document.constraints.push(Constraint { rule, strength: Strength::Required });
    for side in [-1.0, 1.0] {
        drag(&document, moved, &[[side * 90.0, 10.0], [side * 40.0, 10.0], [10.0, 20.0]]);
    }

    // Nothing pulls this one to its position.
    let mut document = Document::default();
    let material = Material { stiffness: 0.0, ..Material::RIGID };
    let loose = document.add(None, Element { material, ..square(0.0, 0.0) });
    drag(&document, loose, &[[50.0, 50.0]]);
}
