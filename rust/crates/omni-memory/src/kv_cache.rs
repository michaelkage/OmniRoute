use std::collections::HashMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KvCacheMetrics {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub resident_bytes: usize,
    pub resident_tokens: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct KvEntry {
    pub key: Vec<f32>,
    pub value: Vec<f32>,
}

#[derive(Debug)]
struct Entry {
    sequence: u64,
    entry: KvEntry,
    bytes: usize,
    touched: u64,
    pinned: bool,
}

#[derive(Debug)]
pub struct KvCache {
    max_bytes: usize,
    entries: HashMap<(u64, u32), Entry>,
    used: usize,
    clock: u64,
    metrics: KvCacheMetrics,
}

impl KvCache {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            entries: HashMap::new(),
            used: 0,
            clock: 0,
            metrics: KvCacheMetrics::default(),
        }
    }

    pub fn insert(
        &mut self,
        sequence: u64,
        position: u32,
        key: Vec<f32>,
        value: Vec<f32>,
    ) -> Result<(), KvCacheError> {
        if key
            .iter()
            .chain(value.iter())
            .any(|value| !value.is_finite())
        {
            return Err(KvCacheError::NonFiniteValue);
        }

        let bytes = key
            .len()
            .checked_add(value.len())
            .and_then(|count| count.checked_mul(std::mem::size_of::<f32>()))
            .ok_or(KvCacheError::SizeOverflow)?;
        if bytes > self.max_bytes {
            return Err(KvCacheError::EntryTooLarge {
                requested: bytes,
                capacity: self.max_bytes,
            });
        }

        let id = (sequence, position);
        let old_bytes = self.entries.get(&id).map(|old| old.bytes).unwrap_or(0);
        let old_pinned = self.entries.get(&id).map(|old| old.pinned).unwrap_or(false);
        let projected = self.used.saturating_sub(old_bytes);
        let required_reclaim = projected
            .saturating_add(bytes)
            .saturating_sub(self.max_bytes);
        let reclaimable = self
            .entries
            .iter()
            .filter(|(entry_id, entry)| **entry_id != id && !entry.pinned)
            .fold(0_usize, |total, (_, entry)| {
                total.saturating_add(entry.bytes)
            });

        if reclaimable < required_reclaim {
            return Err(KvCacheError::PinnedCapacityExhausted);
        }

        if let Some(old) = self.entries.remove(&id) {
            self.used = self.used.saturating_sub(old.bytes);
        }

        while self.used.saturating_add(bytes) > self.max_bytes {
            let victim = self
                .entries
                .iter()
                .filter(|(_, entry)| !entry.pinned)
                .min_by_key(|(_, entry)| entry.touched)
                .map(|(id, _)| *id);
            let Some(victim) = victim else {
                return Err(KvCacheError::PinnedCapacityExhausted);
            };
            if let Some(old) = self.entries.remove(&victim) {
                self.used = self.used.saturating_sub(old.bytes);
                self.metrics.evictions = self.metrics.evictions.saturating_add(1);
            }
        }

        self.clock = self.clock.saturating_add(1);
        self.used = self.used.saturating_add(bytes);
        self.entries.insert(
            id,
            Entry {
                sequence,
                entry: KvEntry { key, value },
                bytes,
                touched: self.clock,
                pinned: old_pinned,
            },
        );
        self.refresh();
        Ok(())
    }

    pub fn get(&mut self, sequence: u64, position: u32) -> Option<KvEntry> {
        self.clock = self.clock.saturating_add(1);
        match self.entries.get_mut(&(sequence, position)) {
            Some(entry) => {
                entry.touched = self.clock;
                self.metrics.hits = self.metrics.hits.saturating_add(1);
                Some(entry.entry.clone())
            }
            None => {
                self.metrics.misses = self.metrics.misses.saturating_add(1);
                None
            }
        }
    }

    pub fn pin(&mut self, sequence: u64, position: u32, pinned: bool) -> Result<(), KvCacheError> {
        let entry = self
            .entries
            .get_mut(&(sequence, position))
            .ok_or(KvCacheError::MissingEntry)?;
        entry.pinned = pinned;
        Ok(())
    }

    pub fn remove_sequence(&mut self, sequence: u64) -> usize {
        let ids: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.sequence == sequence)
            .map(|(id, _)| *id)
            .collect();
        for id in &ids {
            if let Some(entry) = self.entries.remove(id) {
                self.used = self.used.saturating_sub(entry.bytes);
            }
        }
        self.refresh();
        ids.len()
    }

    pub fn metrics(&self) -> KvCacheMetrics {
        self.metrics
    }

    fn refresh(&mut self) {
        self.metrics.resident_bytes = self.used;
        self.metrics.resident_tokens = self.entries.len();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KvCacheError {
    EntryTooLarge { requested: usize, capacity: usize },
    PinnedCapacityExhausted,
    MissingEntry,
    NonFiniteValue,
    SizeOverflow,
}

impl std::fmt::Display for KvCacheError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EntryTooLarge {
                requested,
                capacity,
            } => {
                write!(
                    f,
                    "KV entry is {requested} bytes; cache capacity is {capacity}"
                )
            }
            Self::PinnedCapacityExhausted => write!(f, "KV cache is full of pinned entries"),
            Self::MissingEntry => write!(f, "KV cache entry does not exist"),
            Self::NonFiniteValue => write!(f, "KV cache rejects non-finite values"),
            Self::SizeOverflow => write!(f, "KV cache entry size overflow"),
        }
    }
}

impl std::error::Error for KvCacheError {}
