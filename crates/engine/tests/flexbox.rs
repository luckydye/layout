//! Property test: random rows and columns resolve to the same boxes as Taffy, an independent
//! implementation of CSS Flexbox.

use layout_engine::constraint;
use layout_engine::cpu::{Settings, State, solve};
use layout_engine::document::{Align, Document, Element, Extent, Justify, Layout};
use layout_engine::lower::{FixedWidthShaper, lower};
use layout_engine::plan::Plan;
use taffy::prelude::{
    AlignItems, AvailableSpace, Dimension, FlexDirection, JustifyContent, LengthPercentage, LengthPercentageAuto, NodeId, Rect, Size, Style,
    TaffyTree,
};

pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % limit
    }

    pub fn pick<T: Copy>(&mut self, options: &[T]) -> T {
        options[self.next(options.len() as u64) as usize]
    }
}

pub fn random_container(random: &mut Random, element: &mut Element, style: &mut Style) {
    let gap = random.next(20) as f64;
    let padding = [0; 4].map(|_| random.next(20) as f64);
    let (justify, justify_content) = random.pick(&[
        (Justify::Start, JustifyContent::START),
        (Justify::Center, JustifyContent::CENTER),
        (Justify::End, JustifyContent::END),
    ]);
    let (align, align_items) = random.pick(&[
        (Align::Start, AlignItems::START),
        (Align::Center, AlignItems::CENTER),
        (Align::End, AlignItems::END),
    ]);
    let is_row = random.next(2) == 0;
    element.layout =
        if is_row { Layout::Row { gap, justify, align } } else { Layout::Column { gap, justify, align } };
    element.padding = padding;
    style.flex_direction = if is_row { FlexDirection::Row } else { FlexDirection::Column };
    style.justify_content = justify_content;
    style.align_items = align_items;
    style.gap = Size { width: LengthPercentage::length(gap as f32), height: LengthPercentage::length(gap as f32) };
    let [left, top, right, bottom] = padding.map(|side| LengthPercentage::length(side as f32));
    style.padding = Rect { left, right, top, bottom };
}

/// Adds random children to both trees and returns the pairs of nodes to compare.
pub fn random_children(
    random: &mut Random,
    document: &mut Document,
    parent: constraint::NodeId,
    depth: usize,
    tree: &mut TaffyTree<()>,
    pairs: &mut Vec<(constraint::NodeId, NodeId)>,
) -> Vec<NodeId> {
    let is_row = matches!(document.element(parent).layout, Layout::Row { .. });
    let mut nodes = vec![];
    for i in 0..1 + random.next(5) {
        let size = [20.0 + random.next(120) as f64, 20.0 + random.next(120) as f64];
        let main = if is_row { 0 } else { 1 };
        let (min, max) = (random.next(20) as f64, 140.0 + random.next(200) as f64);
        let (grow, shrink) = (random.next(3) as f64, random.next(3) as f64);

        let mut element = Element::new(&format!("Item {i}"));
        element.size = size.map(Extent::px);
        element.size[main] = Extent::px(size[main]).bounded(min, max);
        element.material.expansion = grow;
        let mut style = Style {
            size: Size { width: Dimension::length(size[0] as f32), height: Dimension::length(size[1] as f32) },
            flex_grow: grow as f32,
            flex_shrink: shrink as f32,
            ..Style::DEFAULT
        };
        let (low, high) = (LengthPercentageAuto::length(min as f32), LengthPercentageAuto::length(max as f32));
        if is_row {
            (style.min_size.width, style.max_size.width) = (low, high);
        } else {
            (style.min_size.height, style.max_size.height) = (low, high);
        }
        // In CSS, elements never get smaller than their padding.
        if depth > 0 {
            random_container(random, &mut element, &mut style);
        }
        // CSS weighs shrinking by the base size without padding.
        element.material.compliance = shrink * (size[main] - element.padding[main] - element.padding[main + 2]).max(0.0);
        let id = document.add(Some(parent), element);
        let children =
            if depth > 0 { random_children(random, document, id, depth - 1, tree, pairs) } else { vec![] };
        let node = tree.new_with_children(style, &children).expect("a valid node");
        pairs.push((id, node));
        nodes.push(node);
    }
    nodes
}

#[test]
fn matches_css_flexbox() {
    compare_with_css(200.0, 1);
}

/// Children never have to shrink or stick out.
#[test]
fn matches_css_flexbox_with_room() {
    compare_with_css(1000.0, 0);
}

pub fn compare_with_css(smallest: f64, depth: usize) {
    for seed in 0..300 {
        let mut random = Random(seed);
        let size = [0; 2].map(|_| smallest + random.next(600) as f64);
        let mut root = Element::new("Root");
        root.size = size.map(Extent::px);
        let mut style = Style {
            size: Size { width: Dimension::length(size[0] as f32), height: Dimension::length(size[1] as f32) },
            ..Style::DEFAULT
        };
        random_container(&mut random, &mut root, &mut style);
        let mut document = Document::default();
        let root = document.add(None, root);
        let mut tree = TaffyTree::new();
        tree.disable_rounding();
        let mut pairs = vec![];
        let children = random_children(&mut random, &mut document, root, depth, &mut tree, &mut pairs);
        let root_node = tree.new_with_children(style, &children).expect("a valid root");
        tree.compute_layout(root_node, Size { width: AvailableSpace::MaxContent, height: AvailableSpace::MaxContent })
            .expect("a layout");

        let problem = lower(&document, &FixedWidthShaper).problem;
        let plan = Plan::new(&problem);
        let solution = solve(&problem, &plan, &mut State::new(&problem), Settings::REST);
        assert!(solution.converged, "seed {seed} did not converge");
        for (id, node) in pairs {
            let edges = |id: constraint::NodeId| &solution.x[problem.index[&id] * 4..][..4];
            let own = edges(id);
            let parent = edges(document.element(id).parent.expect("only children are compared"));
            let actual = [own[0] - parent[0], own[1] - parent[1], own[2] - own[0], own[3] - own[1]];
            let layout = tree.layout(node).expect("a layout");
            let expected = [layout.location.x, layout.location.y, layout.size.width, layout.size.height];
            for (actual, expected) in actual.iter().zip(expected) {
                assert!(
                    (actual - expected as f64).abs() < 0.1,
                    "seed {seed}, element {id}: got {actual:.3}, CSS says {expected:.3}"
                );
            }
        }
    }
}
