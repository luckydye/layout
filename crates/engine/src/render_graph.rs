//! Paint order, clipping and hit testing. Items refer to geometry by node, never by value.

use crate::constraint::NodeId;
use crate::document::{Document, Style};
use crate::lower::Lowered;

#[derive(Clone, Debug, PartialEq)]
pub enum Paint {
    Box(Style),
    /// Index into `Lowered::words`.
    Word { word: usize, size: f32, color: [f32; 4] },
}

#[derive(Clone, Debug, PartialEq)]
pub struct DrawItem {
    pub id: NodeId,
    /// Dense node index that holds the geometry.
    pub node: usize,
    /// Nearest clipping draw item. Its own `clip` continues the chain.
    pub clip: Option<usize>,
    pub paint: Paint,
}

/// The tree below `root`, back to front.
pub fn render_graph(document: &Document, lowered: &Lowered, root: NodeId) -> Vec<DrawItem> {
    let mut items = vec![];
    paint_siblings(document, lowered, &[root], None, &mut items);
    items
}

/// Siblings on the same layer keep their order.
pub fn paint_order(document: &Document, siblings: &[NodeId]) -> Vec<NodeId> {
    let mut siblings = siblings.to_vec();
    siblings.sort_by_key(|id| document.element(*id).style.z);
    siblings
}

pub fn paint_siblings(
    document: &Document,
    lowered: &Lowered,
    siblings: &[NodeId],
    clip: Option<usize>,
    items: &mut Vec<DrawItem>,
) {
    for id in paint_order(document, siblings) {
        let element = document.element(id);
        let node = lowered.problem.index[&id];
        let this = items.len();
        items.push(DrawItem { id, node, clip, paint: Paint::Box(element.style) });
        let inner = if element.style.clip { Some(this) } else { clip };
        if let Some(text) = &element.text {
            items.extend(lowered.blocks[&id].words.clone().map(|word| DrawItem {
                id,
                node,
                clip: inner,
                paint: Paint::Word { word, size: text.size, color: text.color },
            }));
        }
        paint_siblings(document, lowered, &element.children, inner, items);
    }
}

/// The topmost box at `point`. `x` is the geometry of the nodes that the items refer to.
pub fn hit_test(items: &[DrawItem], x: &[f64], point: [f64; 2]) -> Option<NodeId> {
    let mut is_hit: Vec<bool> = Vec::with_capacity(items.len());
    for item in items {
        // Clipping boxes come before what they clip.
        let is_visible = item.clip.is_none_or(|clip| is_hit[clip]);
        let is_inside = match &item.paint {
            Paint::Box(style) => is_in_box(&x[item.node * 4..][..4], style.radius as f64, point),
            Paint::Word { .. } => false,
        };
        is_hit.push(is_visible && is_inside);
    }
    is_hit.iter().rposition(|is_hit| *is_hit).map(|topmost| items[topmost].id)
}

/// Whether a box with round corners contains a point.
pub fn is_in_box(rect: &[f64], radius: f64, point: [f64; 2]) -> bool {
    let half = [0, 1].map(|axis| ((rect[axis + 2] - rect[axis]) / 2.0).max(0.0));
    let corner = radius.min(half[0]).min(half[1]);
    // How far the point is beyond the centres of the corners.
    let [x, y] = [0, 1].map(|axis| (point[axis] - (rect[axis] + rect[axis + 2]) / 2.0).abs() - half[axis] + corner);
    x.max(0.0).hypot(y.max(0.0)) + x.max(y).min(0.0) <= corner
}
