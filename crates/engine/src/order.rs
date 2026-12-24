//! The order of siblings, stored with each of them. Moving one changes nothing about the others, so
//! peers can move different ones at the same time.

use crate::constraint::NodeId;

/// Compared from the first digit on, like the decimals of a number between 0 and 1.
pub type Order = Vec<u32>;

/// Room that is left between neighbours if possible.
pub const ORDER_STEP: u64 = 1 << 16;

/// An order after `low` and before `high`. It ends in the id, so that no two elements ever share one.
pub fn order_between(low: Option<&[u32]>, high: Option<&[u32]>, id: NodeId) -> Order {
    let mut order = vec![];
    let mut is_below_high = high.is_none();
    let digit = |order: Option<&[u32]>, place: usize| order.and_then(|digits| digits.get(place)).map_or(0, |d| *d as u64);
    for place in 0.. {
        let from = digit(low, place);
        let to = if is_below_high { 1 << 32 } else { digit(high, place) };
        assert!(from <= to, "siblings are in order");
        if to - from > 1 {
            order.push((from + ((to - from) / 2).min(ORDER_STEP)) as u32);
            break;
        }
        order.push(from as u32);
        is_below_high |= from < to;
    }
    // The last digit is not zero, so that there is always room in front.
    order.extend([(id >> 32) as u32, id as u32, 1 << 31]);
    order
}
