//! Paint order and clipping. Refers to geometry by node, never by value.

use crate::constraint::NodeId;
use crate::document::{Document, Style};
use crate::lower::Lowered;
use std::collections::HashMap;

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

/// Back to front.
pub fn render_graph(document: &Document, lowered: &Lowered) -> Vec<DrawItem> {
    let mut words: HashMap<NodeId, Vec<usize>> = HashMap::new();
    for (i, word) in lowered.words.iter().enumerate() {
        words.entry(word.node).or_default().push(i);
    }
    let mut items = vec![];
    paint_siblings(document, lowered, &words, &document.roots, None, &mut items);
    items
}

pub fn paint_siblings(
    document: &Document,
    lowered: &Lowered,
    words: &HashMap<NodeId, Vec<usize>>,
    siblings: &[NodeId],
    clip: Option<usize>,
    items: &mut Vec<DrawItem>,
) {
    let mut siblings = siblings.to_vec();
    siblings.sort_by_key(|id| document.element(*id).style.z);
    for id in siblings {
        let element = document.element(id);
        let node = lowered.problem.index[&id];
        let this = items.len();
        items.push(DrawItem { id, node, clip, paint: Paint::Box(element.style) });
        let inner = if element.style.clip { Some(this) } else { clip };
        if let Some(text) = &element.text {
            items.extend(words.get(&id).into_iter().flatten().map(|word| DrawItem {
                id,
                node,
                clip: inner,
                paint: Paint::Word { word: *word, size: text.size, color: text.color },
            }));
        }
        paint_siblings(document, lowered, words, &element.children, inner, items);
    }
}
