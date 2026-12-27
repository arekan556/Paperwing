//! Allocate work only when a connection becomes available. A slot describes
//! the original wire request. Its segment owns the (possibly shorter) interval
//! in the output file. Only pending bytes may ever change owners.
use super::{Layout, MAX_LANES, MIB, Segment};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

// A bounded number of hashes keeps checkpoints small even for multi-TB files.
pub(super) const MAX_SEGMENTS: usize = 128;
const ADAPTIVE_FROM: u64 = 24 * MIB;

pub(super) fn initial_count(total: u64, connections: u32) -> u64 {
    if total >= ADAPTIVE_FROM {
        // Start with a single pool. The first fill splits off the first wave.
        1
    } else {
        u64::from(connections.clamp(1, 4)).min((total / MIB).max(1))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Lease {
    pub segment: usize,
    pub from: u64,
    pub wire_end: u64,
    started: Instant,
}

pub(super) struct Plan {
    slots: Vec<Option<Lease>>,
    target: Vec<u64>,
    adaptive: bool,
    minimum: u64,
    // Only split a slow request after another started with it or later and
    // already finished. In particular, never steal from a just-issued request.
    completed_wave: Option<Instant>,
}

impl Plan {
    pub fn new(total: u64, connections: u32, ranged: bool) -> Self {
        let capacity = connections.clamp(1, MAX_LANES) as usize;
        // Keep a quarter of the map available for tail handoffs. Otherwise
        // a very large file could use every entry before the slowest request
        // has a chance to give up any of its remaining work.
        let minimum = MIB.max(total.div_ceil((MAX_SEGMENTS * 3 / 4) as u64));
        // Finish in one round trip when a fair share fits the initial
        // request budget. Below two minimum pieces a slow lane could not
        // donate a tail, so keep some work available to the faster lanes.
        let share = total.div_ceil(capacity as u64);
        let initial = if share < 2 * minimum {
            minimum
        } else {
            share.min((8 * MIB).max(2 * minimum))
        };
        Self {
            slots: vec![None; capacity],
            target: vec![initial; capacity],
            adaptive: ranged && total >= ADAPTIVE_FROM && capacity > 1,
            minimum,
            completed_wave: None,
        }
    }

    pub fn lease(&self, slot: usize) -> Lease {
        self.slots[slot].expect("only an active request can deliver data")
    }

    pub fn finish(&mut self, slot: usize, next: u64, now: Instant) {
        let lease = self.slots[slot].take().expect("finishing an active slot");
        self.completed_wave = Some(
            self.completed_wave
                .unwrap_or(lease.started)
                .max(lease.started),
        );
        // Aim for roughly two seconds of work on this slot, smoothing fast
        // bursts. Include time spent under the shared bandwidth limit.
        let seconds = now.duration_since(lease.started).as_secs_f64().max(0.05);
        let measured = (2.0 * (next - lease.from) as f64 / seconds) as u64;
        let measured = measured.clamp(self.minimum, (4 * self.minimum).max(32 * MIB));
        self.target[slot] = (measured + self.target[slot]) / 2;
    }

    fn donor(&self, layout: &Layout) -> Option<(usize, u64)> {
        let wave = self.completed_wave?;
        let minimum_tail = MIB.max(self.minimum / 16);
        self.slots
            .iter()
            .flatten()
            .filter_map(|lease| {
                let segment = &layout.segments[lease.segment];
                let left = segment.end - segment.next;
                if lease.started > wave
                    || segment.end - segment.start < 2 * minimum_tail
                    || left < minimum_tail + minimum_tail / 2
                    || left < (segment.end - lease.from) / 3
                {
                    return None;
                }
                // If a peer finished while this request was still in its
                // first half, give the peer a larger share. Keep both map
                // entries useful and never cut into the committed prefix.
                let keep = if segment.next - lease.from < left {
                    left / 4
                } else {
                    left / 2
                };
                let cut = (segment.next + keep)
                    .clamp(segment.start + minimum_tail, segment.end - minimum_tail);
                Some((left, lease.segment, cut))
            })
            .max()
            .map(|(_, index, cut)| (index, cut))
    }

    fn split(&mut self, layout: &mut Layout, hashes: &mut Vec<Sha256>, index: usize, at: u64) {
        let original = &mut layout.segments[index];
        debug_assert!(original.next < at && at < original.end);
        let end = std::mem::replace(&mut original.end, at);
        layout.segments.insert(
            index + 1,
            Segment {
                start: at,
                next: at,
                end,
                digest: [0; 32],
            },
        );
        // A prefix hash remains valid because the cut is strictly ahead of
        // every committed byte. Keep active slot IDs stable across insertion.
        hashes.insert(index + 1, Sha256::new());
        for lease in self.slots.iter_mut().flatten() {
            if lease.segment > index {
                lease.segment += 1;
            }
        }
    }

    pub fn claim(
        &mut self,
        layout: &mut Layout,
        hashes: &mut Vec<Sha256>,
        now: Instant,
    ) -> Option<(usize, Lease)> {
        let slot = self.slots.iter().position(Option::is_none)?;
        let can_split = self.adaptive && layout.segments.len() < MAX_SEGMENTS;
        let pending = layout.segments.iter().enumerate().position(|(i, s)| {
            s.next < s.end && !self.slots.iter().flatten().any(|lease| lease.segment == i)
        });
        let index = if let Some(index) = pending {
            let segment = &layout.segments[index];
            let left = segment.end - segment.next;
            // A lane already assigned work in the new wave has received its
            // share. Counting it again makes each subsequent request shorter
            // and leaves a series of tiny requests for the end of the file.
            // Reserve a further share for a much faster peer: it may finish
            // again before this slot can deliver its own request.
            let recipients = self
                .slots
                .iter()
                .enumerate()
                .filter(|(peer, active)| {
                    self.target[*peer] > 2 * self.target[slot]
                        || active.is_none_or(|lease| Some(lease.started) <= self.completed_wave)
                })
                .count();
            let share = left.div_ceil(recipients as u64).max(self.minimum);
            let bytes = self.target[slot].min(share);
            if can_split && left >= bytes + self.minimum {
                self.split(layout, hashes, index, segment.next + bytes);
            }
            index
        } else if can_split {
            let (donor, cut) = self.donor(layout)?;
            self.split(layout, hashes, donor, cut);
            donor + 1
        } else {
            return None;
        };
        let segment = &layout.segments[index];
        let lease = Lease {
            segment: index,
            from: segment.next,
            wire_end: segment.end,
            started: now,
        };
        self.slots[slot] = Some(lease);
        Some((slot, lease))
    }
}
