//! Hands out ranges of a fixed space and takes them back.

use std::collections::BTreeMap;
use std::ops::Range;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Arena {
    pub capacity: usize,
    /// Start and end of every free range. Neighbours are always merged.
    pub free: BTreeMap<usize, usize>,
}

impl Arena {
    /// The first range that is large enough.
    pub fn find(&self, length: usize) -> Option<Range<usize>> {
        if length == 0 {
            return Some(0..0);
        }
        self.free.iter().find(|(start, end)| *end - *start >= length).map(|(start, _)| *start..start + length)
    }

    pub fn allocate(&mut self, length: usize) -> Range<usize> {
        let range = self.find(length).expect("the arena has grown before");
        if length > 0 {
            let end = self.free.remove(&range.start).expect("a free range starts here");
            if range.end < end {
                self.free.insert(range.end, end);
            }
        }
        range
    }

    pub fn release(&mut self, Range { mut start, mut end }: Range<usize>) {
        if start == end {
            return;
        }
        if let Some((before, before_end)) = self.free.range(..start).next_back().map(|(a, b)| (*a, *b)) {
            assert!(before_end <= start, "released twice");
            if before_end == start {
                start = before;
            }
        }
        if let Some(after_end) = self.free.remove(&end) {
            end = after_end;
        }
        self.free.insert(start, end);
    }

    pub fn grow(&mut self, capacity: usize) {
        let old = std::mem::replace(&mut self.capacity, capacity);
        self.release(old..capacity);
    }
}
