//! Выбор кусков (§8): порядок rarest-first и счёт доступности по Observe,
//! число копий в endgame, недостающие группы куска и те из них, что есть у
//! пира. Чистые функции без сети и диска.

use iroh_blobs::protocol::{ChunkRanges, ChunkRangesExt};
use range_collections::range_set::RangeSetRange;
use std::hash::{BuildHasher, RandomState};

use crate::{ByteRange, GROUP_SIZE};

/// Rarest-first order (§8): by the number of peers with the piece, equal
/// pieces in random order.
pub(super) fn rarest_first(queue: &mut [u64], availability: &[usize], random: &RandomState) {
    queue.sort_by_cached_key(|piece| (availability[*piece as usize], random.hash_one(piece)));
}

/// How many peers can contribute a complete group to each piece. Multiple
/// ranges of the same peer count only once; incomplete group claims do not.
pub(super) fn availability(
    have: &[ChunkRanges],
    verified: &[ByteRange],
    piece_size: u64,
    size: u64,
) -> Vec<usize> {
    let pieces = size.div_ceil(piece_size);
    let mut counts = vec![0; pieces as usize];
    let local = crate::pack_blobs::chunk_ranges(verified);
    for ranges in have {
        let mut previous = None;
        for range in (ranges - &local).iter() {
            let (start, end) = match range {
                RangeSetRange::Range(range) => (range.start.to_bytes(), range.end.to_bytes()),
                RangeSetRange::RangeFrom(range) => (range.start.to_bytes(), size),
            };
            let start = start.div_ceil(GROUP_SIZE) * GROUP_SIZE;
            let end = if end >= size {
                size
            } else {
                end / GROUP_SIZE * GROUP_SIZE
            };
            if start >= end {
                continue;
            }
            for piece in start / piece_size..=(end - 1) / piece_size {
                if previous != Some(piece) {
                    counts[piece as usize] += 1;
                    previous = Some(piece);
                }
            }
        }
    }
    counts
}

/// A provider's bitfield after its Observe item `diff` (the first item is a
/// difference to nothing), cut to the object. `None` when the result has more
/// boundaries than an object of `size` has groups: no bitfield of whole
/// groups is that fragmented, so the provider sent invalid data.
pub(super) fn observed(have: &ChunkRanges, diff: &ChunkRanges, size: u64) -> Option<ChunkRanges> {
    let next = have ^ &(diff & &ChunkRanges::bytes(0..size));
    (next.boundaries().len() as u64 <= size.div_ceil(GROUP_SIZE) + 1).then_some(next)
}

/// Number of extra copies requested in the endgame window.
pub fn endgame_extra_copies(remaining_pieces: usize, active_sources: usize) -> usize {
    if remaining_pieces == 0 {
        return 0;
    }
    if remaining_pieces <= 8 || remaining_pieces < active_sources.saturating_mul(2) {
        if active_sources >= 4 {
            2
        } else {
            1
        }
    } else {
        0
    }
}

/// Parts of `range` not verified yet: a piece of an imported update asks only
/// for the groups the previous pack did not provide.
pub(super) fn missing(verified: &[ByteRange], range: ByteRange) -> Vec<ByteRange> {
    let (mut gaps, mut cursor) = (Vec::new(), range.start);
    for done in verified {
        if done.end <= cursor {
            continue;
        }
        if done.start >= range.end {
            break;
        }
        if done.start > cursor {
            gaps.push(ByteRange::new(cursor, done.start).expect("non-empty gap"));
        }
        cursor = done.end;
    }
    if cursor < range.end {
        gaps.push(ByteRange::new(cursor, range.end).expect("non-empty gap"));
    }
    gaps
}

/// Intersect the missing data with complete 16 KiB groups advertised by a
/// peer (the last group may be short). The common full-source case stays a
/// single range; fragmented groups are coalesced into one Get request.
pub(super) fn available_groups(wanted: &[ByteRange], have: &ChunkRanges) -> Vec<ByteRange> {
    let mut selected: Vec<ByteRange> = Vec::new();
    let mut push = |range: ByteRange| {
        if let Some(last) = selected.last_mut().filter(|last| last.end == range.start) {
            last.end = range.end;
        } else {
            selected.push(range);
        }
    };
    for range in wanted {
        let chunks = ChunkRanges::bytes(range.start..range.end);
        if have.is_superset(&chunks) {
            push(*range);
        } else if have.intersects(&chunks) {
            for start in (range.start..range.end).step_by(GROUP_SIZE as usize) {
                let end = (start + GROUP_SIZE).min(range.end);
                if have.is_superset(&ChunkRanges::bytes(start..end)) {
                    push(ByteRange { start, end });
                }
            }
        }
    }
    selected
}
