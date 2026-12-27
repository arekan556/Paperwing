//! One nonblocking admission pool for both queues in a single profile.
//! The lock only protects metadata. No I/O, cancellation or await holds it.
use super::{Protocol, Settings};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub(super) struct Launch {
    pub settings: Settings,
    pub capacity: Capacity,
}

// A queue run independently (e.g. a transport test) owns its own pool.
impl From<Settings> for Launch {
    fn from(settings: Settings) -> Self {
        Self {
            capacity: Capacity::new(settings.concurrent),
            settings,
        }
    }
}

struct State {
    limit: usize,
    frozen: bool,
    next: u64,
    active: Vec<u64>,
    waiting: [bool; 2],
    turn: Protocol,
}

#[derive(Clone)]
pub(super) struct Capacity(Arc<Mutex<State>>);

pub(super) struct Slot {
    pool: Capacity,
    id: u64,
}

impl Capacity {
    pub fn new(limit: u32) -> Self {
        Self(Arc::new(Mutex::new(State {
            limit: limit as usize,
            frozen: false,
            next: 0,
            active: vec![],
            waiting: [false; 2],
            turn: Protocol::Http,
        })))
    }

    pub fn freeze(&self, frozen: bool) {
        self.0.lock().expect("task capacity").frozen = frozen;
    }

    pub fn resize(&self, limit: u32) {
        self.0.lock().expect("task capacity").limit = limit as usize;
    }

    pub fn limit(&self) -> usize {
        self.0.lock().expect("task capacity").limit
    }

    pub fn idle(&self, protocol: Protocol) {
        self.0.lock().expect("task capacity").waiting[protocol as usize] = false;
    }

    pub fn acquire(&self, protocol: Protocol) -> Option<Slot> {
        let mut state = self.0.lock().expect("task capacity");
        let other = match protocol {
            Protocol::Http => Protocol::Bt,
            Protocol::Bt => Protocol::Http,
        };
        // Leave one free slot for a waiting sibling on its turn. Polling
        // faster, or having more tasks queued, never gives a queue priority.
        let free = state.limit.saturating_sub(state.active.len());
        if state.frozen
            || free == 0
            || (free == 1 && state.turn == other && state.waiting[other as usize])
        {
            state.waiting[protocol as usize] = true;
            return None;
        }
        state.waiting[protocol as usize] = false;
        state.turn = other;
        state.next += 1;
        let id = state.next;
        state.active.push(id);
        Some(Slot {
            pool: self.clone(),
            id,
        })
    }
}

impl Slot {
    // When shrinking, retain the oldest transfers across both protocols.
    pub fn retained(&self) -> bool {
        let state = self.pool.0.lock().expect("task capacity");
        state
            .active
            .iter()
            .take(state.limit)
            .any(|id| *id == self.id)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.pool
            .0
            .lock()
            .expect("task capacity")
            .active
            .retain(|id| *id != self.id);
    }
}
