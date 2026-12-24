//! Paint order and clipping. Refers to geometry by node, never by value.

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
