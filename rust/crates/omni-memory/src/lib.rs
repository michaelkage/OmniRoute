//! Tiered storage for KV-cache blocks and immutable model-weight pages.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryTier { Hot, Ram, Disk }

#[derive(Debug, Clone)]
pub struct MemoryConfig {
    pub hot_capacity_bytes: usize,
    pub ram_capacity_bytes: usize,
    pub disk_directory: PathBuf,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MemoryMetrics {
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub hot_bytes: usize,
    pub ram_bytes: usize,
    pub disk_bytes_written: u64,
    pub evictions: u64,
    pub swaps: u64,
    pub pressure_events: u64,
}

#[derive(Debug)]
pub enum MemoryError {
    Io(std::io::Error),
    CapacityExceeded { tier: MemoryTier, requested: usize, capacity: usize },
    MissingBlock(u64),
}

impl std::fmt::Display for MemoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(err) => write!(f, "tiered memory I/O error: {err}"),
            Self::CapacityExceeded { tier, requested, capacity } =>
                write!(f, "{tier:?} tier cannot fit {requested} bytes (capacity {capacity})"),
            Self::MissingBlock(id) => write!(f, "memory block {id} does not exist"),
        }
    }
}
impl std::error::Error for MemoryError {}
impl From<std::io::Error> for MemoryError {
    fn from(value: std::io::Error) -> Self { Self::Io(value) }
}

#[derive(Debug)]
struct Entry {
    data: Option<Vec<u8>>,
    tier: MemoryTier,
    disk_path: Option<PathBuf>,
    last_touch: u64,
    pinned: bool,
}

#[derive(Debug)]
pub struct TieredMemory {
    config: MemoryConfig,
    entries: HashMap<u64, Entry>,
    metrics: MemoryMetrics,
    clock: u64,
}

impl TieredMemory {
    pub fn new(config: MemoryConfig) -> Result<Self, MemoryError> {
        fs::create_dir_all(&config.disk_directory)?;
        Ok(Self { config, entries: HashMap::new(), metrics: MemoryMetrics::default(), clock: 0 })
    }

    pub fn insert(&mut self, id: u64, bytes: Vec<u8>, preferred: MemoryTier) -> Result<(), MemoryError> {
        self.remove(id);
        let size = bytes.len();
        let tier = match preferred {
            MemoryTier::Hot if size <= self.config.hot_capacity_bytes => MemoryTier::Hot,
            MemoryTier::Hot if size <= self.config.ram_capacity_bytes => MemoryTier::Ram,
            MemoryTier::Hot => MemoryTier::Disk,
            MemoryTier::Ram if size <= self.config.ram_capacity_bytes => MemoryTier::Ram,
            MemoryTier::Ram => MemoryTier::Disk,
            MemoryTier::Disk => MemoryTier::Disk,
        };
        if tier == MemoryTier::Hot { self.make_room(MemoryTier::Hot, size)?; }
        if tier == MemoryTier::Ram { self.make_room(MemoryTier::Ram, size)?; }
        self.clock = self.clock.saturating_add(1);
        let mut entry = Entry { data: Some(bytes), tier, disk_path: None, last_touch: self.clock, pinned: false };
        if tier == MemoryTier::Disk { self.persist_to_disk(id, &mut entry)?; }
        self.entries.insert(id, entry);
        self.refresh_resident_bytes();
        Ok(())
    }

    pub fn get(&mut self, id: u64) -> Result<Vec<u8>, MemoryError> {
        let Some(entry) = self.entries.get_mut(&id) else {
            self.metrics.cache_misses = self.metrics.cache_misses.saturating_add(1);
            return Err(MemoryError::MissingBlock(id));
        };
        self.clock = self.clock.saturating_add(1);
        entry.last_touch = self.clock;
        self.metrics.cache_hits = self.metrics.cache_hits.saturating_add(1);
        let result = match (&entry.data, &entry.disk_path) {
            (Some(data), _) => data.clone(),
            (None, Some(path)) => {
                let mut file = File::open(path)?;
                let mut data = Vec::new();
                file.read_to_end(&mut data)?;
                data
            }
            _ => return Err(MemoryError::MissingBlock(id)),
        };
        Ok(result)
    }

    /// Explicitly prefetch a disk-backed block into RAM. It is a no-op for resident blocks.
    pub fn prefetch_to_ram(&mut self, id: u64) -> Result<(), MemoryError> {
        let (tier, size) = {
            let entry = self.entries.get(&id).ok_or(MemoryError::MissingBlock(id))?;
            (entry.tier, entry.disk_path.as_ref().map(|p| fs::metadata(p).map(|m| m.len() as usize)).transpose()?.unwrap_or(0))
        };
        if tier != MemoryTier::Disk { return Ok(()); }
        if size > self.config.ram_capacity_bytes {
            return Err(MemoryError::CapacityExceeded {
                tier: MemoryTier::Ram, requested: size, capacity: self.config.ram_capacity_bytes,
            });
        }
        self.make_room(MemoryTier::Ram, size)?;
        let entry = self.entries.get_mut(&id).ok_or(MemoryError::MissingBlock(id))?;
        let path = entry.disk_path.clone().ok_or(MemoryError::MissingBlock(id))?;
        let mut file = File::open(&path)?;
        let mut data = Vec::with_capacity(size);
        file.read_to_end(&mut data)?;
        entry.data = Some(data);
        entry.tier = MemoryTier::Ram;
        entry.disk_path = None;
        fs::remove_file(path)?;
        self.metrics.swaps = self.metrics.swaps.saturating_add(1);
        self.refresh_resident_bytes();
        Ok(())
    }

    pub fn pin(&mut self, id: u64, pinned: bool) -> Result<(), MemoryError> {
        let entry = self.entries.get_mut(&id).ok_or(MemoryError::MissingBlock(id))?;
        entry.pinned = pinned;
        Ok(())
    }

    pub fn tier_of(&self, id: u64) -> Option<MemoryTier> { self.entries.get(&id).map(|entry| entry.tier) }
    pub fn metrics(&self) -> MemoryMetrics { self.metrics }

    pub fn remove(&mut self, id: u64) -> bool {
        let removed = self.entries.remove(&id);
        if let Some(entry) = removed {
            if let Some(path) = entry.disk_path { let _ = fs::remove_file(path); }
            self.refresh_resident_bytes();
            true
        } else { false }
    }

    fn make_room(&mut self, tier: MemoryTier, needed: usize) -> Result<(), MemoryError> {
        let capacity = match tier {
            MemoryTier::Hot => self.config.hot_capacity_bytes,
            MemoryTier::Ram => self.config.ram_capacity_bytes,
            MemoryTier::Disk => usize::MAX,
        };
        if needed > capacity {
            return Err(MemoryError::CapacityExceeded { tier, requested: needed, capacity });
        }
        while self.resident_bytes(tier).saturating_add(needed) > capacity {
            self.metrics.pressure_events = self.metrics.pressure_events.saturating_add(1);
            let victim = self.entries.iter()
                .filter(|(_, entry)| entry.tier == tier && !entry.pinned)
                .min_by_key(|(_, entry)| entry.last_touch)
                .map(|(id, _)| *id);
            let Some(id) = victim else {
                return Err(MemoryError::CapacityExceeded {
                    tier, requested: needed, capacity: capacity.saturating_sub(self.resident_bytes(tier)),
                });
            };
            self.spill(id)?;
            self.metrics.evictions = self.metrics.evictions.saturating_add(1);
        }
        Ok(())
    }

    fn spill(&mut self, id: u64) -> Result<(), MemoryError> {
        let tier = self.entries.get(&id).ok_or(MemoryError::MissingBlock(id))?.tier;
        match tier {
            MemoryTier::Hot => {
                let size = self.entries.get(&id).and_then(|e| e.data.as_ref()).map(Vec::len).unwrap_or(0);
                if size <= self.config.ram_capacity_bytes {
                    self.make_room(MemoryTier::Ram, size)?;
                    let entry = self.entries.get_mut(&id).ok_or(MemoryError::MissingBlock(id))?;
                    entry.tier = MemoryTier::Ram;
                } else {
                    self.spill_to_disk(id)?;
                }
            }
            MemoryTier::Ram => self.spill_to_disk(id)?,
            MemoryTier::Disk => return Ok(()),
        }
        self.metrics.swaps = self.metrics.swaps.saturating_add(1);
        self.refresh_resident_bytes();
        Ok(())
    }

    fn spill_to_disk(&mut self, id: u64) -> Result<(), MemoryError> {
        let mut entry = self.entries.remove(&id).ok_or(MemoryError::MissingBlock(id))?;
        self.persist_to_disk(id, &mut entry)?;
        self.entries.insert(id, entry);
        Ok(())
    }

    fn persist_to_disk(&mut self, id: u64, entry: &mut Entry) -> Result<(), MemoryError> {
        let data = entry.data.take().ok_or(MemoryError::MissingBlock(id))?;
        let final_path = self.config.disk_directory.join(format!("{id}.blk"));
        let temp_path = self.config.disk_directory.join(format!("{id}.{}.tmp", self.clock));
        {
            let mut file = File::create(&temp_path)?;
            file.write_all(&data)?;
            file.sync_all()?;
        }
        fs::rename(&temp_path, &final_path)?;
        self.metrics.disk_bytes_written = self.metrics.disk_bytes_written.saturating_add(data.len() as u64);
        entry.tier = MemoryTier::Disk;
        entry.disk_path = Some(final_path);
        Ok(())
    }

    fn resident_bytes(&self, tier: MemoryTier) -> usize {
        self.entries.values().filter(|entry| entry.tier == tier)
            .filter_map(|entry| entry.data.as_ref()).map(Vec::len).sum()
    }

    fn refresh_resident_bytes(&mut self) {
        self.metrics.hot_bytes = self.resident_bytes(MemoryTier::Hot);
        self.metrics.ram_bytes = self.resident_bytes(MemoryTier::Ram);
    }
}

pub fn default_disk_directory(base: &Path) -> PathBuf { base.join("omniroute-memory") }

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> TieredMemory {
        let dir = std::env::temp_dir().join(format!("omni-memory-test-{}", std::process::id()));
        TieredMemory::new(MemoryConfig { hot_capacity_bytes: 4, ram_capacity_bytes: 4, disk_directory: dir })
            .expect("temporary storage should initialize")
    }

    #[test]
    fn spills_hot_to_ram_then_disk_and_prefetches() {
        let mut memory = manager();
        memory.insert(1, vec![1; 4], MemoryTier::Hot).expect("insert first");
        memory.insert(2, vec![2; 4], MemoryTier::Hot).expect("insert second");
        assert_eq!(memory.tier_of(1), Some(MemoryTier::Ram));
        memory.insert(3, vec![3; 4], MemoryTier::Hot).expect("insert third");
        assert_eq!(memory.tier_of(1), Some(MemoryTier::Disk));
        assert_eq!(memory.get(1).expect("disk read"), vec![1; 4]);
        memory.prefetch_to_ram(1).expect("prefetch");
        assert_eq!(memory.tier_of(1), Some(MemoryTier::Ram));
        assert!(memory.metrics().swaps > 0);
    }

    #[test]
    fn pinned_blocks_are_not_evicted() {
        let mut memory = manager();
        memory.insert(1, vec![1; 4], MemoryTier::Hot).expect("insert");
        memory.pin(1, true).expect("pin");
        let result = memory.insert(2, vec![2; 5], MemoryTier::Hot);
        assert!(result.is_ok());
        assert_eq!(memory.tier_of(1), Some(MemoryTier::Hot));
    }
}
