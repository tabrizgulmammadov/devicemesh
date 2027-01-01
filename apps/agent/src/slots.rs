//! Connection slots of the agent listener (threat T10).

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex, PoisonError};

/// Connections in handshake or open at one time. The controller needs one.
pub const MAX_CONNECTIONS: usize = 8;

/// Slots that one source can hold, so a single address cannot take them all (T10).
pub const MAX_PER_SOURCE: usize = 4;

/// Connection slots: [`MAX_CONNECTIONS`] in all, [`MAX_PER_SOURCE`] for one source.
pub struct Slots<K>(Arc<Mutex<(usize, HashMap<K, usize>)>>);

/// A held slot. Dropping it frees the slot.
pub struct Slot<K: Hash + Eq> {
    slots: Arc<Mutex<(usize, HashMap<K, usize>)>>,
    key: K,
}

impl<K: Hash + Eq + Clone> Slots<K> {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new((0, HashMap::new()))))
    }

    pub fn take(&self, key: K) -> Option<Slot<K>> {
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (total, by_source) = &mut *guard;
        let held = by_source.get(&key).copied().unwrap_or(0);
        if *total >= MAX_CONNECTIONS || held >= MAX_PER_SOURCE {
            return None;
        }
        *total += 1;
        by_source.insert(key.clone(), held + 1);
        eprintln!("DBG take total={} held={}", *total, held + 1);
        Some(Slot {
            slots: self.0.clone(),
            key,
        })
    }
}

impl<K: Hash + Eq + Clone> Default for Slots<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Hash + Eq> Slot<K> {
    pub fn key(&self) -> &K {
        &self.key
    }
}

impl<K: Hash + Eq> Drop for Slot<K> {
    fn drop(&mut self) {
        let mut guard = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        let (total, by_source) = &mut *guard;
        *total -= 1;
        eprintln!("DBG drop total={}", *total);
        if let Some(held) = by_source.get_mut(&self.key) {
            *held -= 1;
            if *held == 0 {
                by_source.remove(&self.key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_source_holds_at_most_half_the_slots_and_a_drop_frees_one() {
        let slots = Slots::new();
        let a: Vec<_> = (0..MAX_PER_SOURCE)
            .filter_map(|_| slots.take('a'))
            .collect();
        assert_eq!(a.len(), MAX_PER_SOURCE);
        assert!(slots.take('a').is_none());
        let b: Vec<_> = (0..MAX_PER_SOURCE)
            .filter_map(|_| slots.take('b'))
            .collect();
        assert_eq!(b.len(), MAX_CONNECTIONS - MAX_PER_SOURCE);
        // All slots are held: a new source is refused too.
        assert!(slots.take('c').is_none());
        drop(a);
        assert!(slots.take('c').is_some());
        assert!(slots.take('a').is_some());
    }
}
