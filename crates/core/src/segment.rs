//! Dynamic segmentation: each free connection splits the largest remaining range in half.

/// A range of the file. `end` is exclusive, unlike in the `Range` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub id: usize,
    pub start: u64,
    /// Next byte to write. Everything in `start..position` is already written.
    pub position: u64,
    pub end: u64,
    active: bool,
}

impl Segment {
    pub fn remaining(&self) -> u64 {
        self.end - self.position
    }
}

/// Spreads the bytes of a file across connections, unaware of network or disk.
#[derive(Debug)]
pub struct SegmentPlanner {
    segments: Vec<Segment>,
    min_segment: u64,
}

impl SegmentPlanner {
    /// `min_segment` is the smallest size allowed for each half of a split.
    pub fn new(size: u64, min_segment: u64) -> Self {
        let mut segments = Vec::new();
        if size > 0 {
            segments.push(Segment {
                id: 0,
                start: 0,
                position: 0,
                end: size,
                active: false,
            });
        }
        Self {
            segments,
            min_segment: min_segment.max(1),
        }
    }

    /// Restores `(start, position, end)`, or `None` if they do not cover the file exactly.
    pub fn restore(size: u64, min_segment: u64, saved: &[(u64, u64, u64)]) -> Option<Self> {
        let mut saved = saved.to_vec();
        saved.sort_unstable();
        let mut expected = 0;
        let mut segments = Vec::with_capacity(saved.len());
        for (id, (start, position, end)) in saved.into_iter().enumerate() {
            if start != expected || start >= end || !(start..=end).contains(&position) {
                return None;
            }
            expected = end;
            segments.push(Segment {
                id,
                start,
                position,
                end,
                active: false,
            });
        }
        (expected == size).then_some(Self {
            segments,
            min_segment: min_segment.max(1),
        })
    }

    /// Hands work to a free connection, or `None` if there is nothing to split.
    ///
    /// The end of an active segment may shrink later if another connection splits it.
    pub fn claim(&mut self) -> Option<Segment> {
        if let Some(segment) = self
            .segments
            .iter_mut()
            .filter(|s| !s.active && s.remaining() > 0)
            .max_by_key(|s| s.remaining())
        {
            segment.active = true;
            return Some(segment.clone());
        }

        let id = self.segments.len();
        let largest = self
            .segments
            .iter_mut()
            .filter(|s| s.active)
            .max_by_key(|s| s.remaining())?;
        let half = largest.remaining() / 2;
        if half < self.min_segment {
            return None;
        }
        let middle = largest.end - half;
        let segment = Segment {
            id,
            start: middle,
            position: middle,
            end: largest.end,
            active: true,
        };
        largest.end = middle;
        self.segments.push(segment.clone());
        Some(segment)
    }

    /// Records bytes already written and returns how many still belonged to the segment.
    ///
    /// If it returns less than `written`, the segment was split and the connection should stop.
    ///
    /// # Panics
    /// If `id` did not come from this planner.
    pub fn advance(&mut self, id: usize, written: u64) -> u64 {
        let segment = &mut self.segments[id];
        let accepted = written.min(segment.remaining());
        segment.position += accepted;
        accepted
    }

    /// Releases the segment when it finishes or fails. Whatever is left becomes available again.
    ///
    /// # Panics
    /// If `id` did not come from this planner.
    pub fn release(&mut self, id: usize) {
        self.segments[id].active = false;
    }

    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    pub fn is_complete(&self) -> bool {
        self.segments.iter().all(|s| s.remaining() == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_largest_remaining_range() {
        let mut planner = SegmentPlanner::new(100, 10);
        let first = planner.claim().unwrap();
        planner.advance(first.id, 20);

        let second = planner.claim().unwrap();
        assert_eq!((second.start, second.end), (60, 100));
        assert_eq!(planner.segments()[first.id].end, 60);
    }

    #[test]
    fn clamps_progress_after_split() {
        let mut planner = SegmentPlanner::new(100, 10);
        let first = planner.claim().unwrap();
        planner.claim().unwrap();
        assert_eq!(planner.advance(first.id, 70), 50);
    }

    #[test]
    fn does_not_split_below_minimum() {
        let mut planner = SegmentPlanner::new(19, 10);
        assert!(planner.claim().is_some());
        assert!(planner.claim().is_none());
    }

    #[test]
    fn failed_segment_resumes_from_position() {
        let mut planner = SegmentPlanner::new(100, 100);
        let first = planner.claim().unwrap();
        planner.advance(first.id, 30);
        planner.release(first.id);
        assert_eq!(planner.claim().unwrap().position, 30);
    }

    #[test]
    fn completes_without_gaps_or_overlaps() {
        let mut planner = SegmentPlanner::new(1001, 7);
        while planner.claim().is_some() {}
        let mut ranges = planner.segments().to_vec();
        ranges.sort_by_key(|s| s.start);
        let mut expected = 0;
        for segment in ranges {
            assert_eq!(segment.start, expected);
            expected = segment.end;
            planner.advance(segment.id, segment.remaining());
        }
        assert_eq!(expected, 1001);
        assert!(planner.is_complete());
    }

    #[test]
    fn restore_rejects_corrupted_state() {
        let restore = |saved: &[_]| SegmentPlanner::restore(10, 1, saved);
        assert!(restore(&[(5, 5, 10), (0, 3, 5)]).is_some());
        assert!(restore(&[(0, 3, 5), (6, 6, 10)]).is_none());
        assert!(restore(&[(0, 3, 6), (5, 5, 10)]).is_none());
        assert!(restore(&[(0, 11, 10)]).is_none());
        assert!(restore(&[(0, 0, 9)]).is_none());
    }

    #[test]
    fn empty_file_is_complete() {
        let mut planner = SegmentPlanner::new(0, 10);
        assert!(planner.is_complete());
        assert!(planner.claim().is_none());
    }
}
