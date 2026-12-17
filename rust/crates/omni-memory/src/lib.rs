//! Tiered storage for KV-cache blocks and immutable model-weight pages.

pub mod kv_cache;

pub use kv_cache::{KvCache, KvCacheError, KvCacheMetrics, KvEntry};

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryTier {
    Hot,
    Ram,
    Disk,
}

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
    pub disk_bytes_resident: u64,
    pub disk_bytes_written: u64,
    pub evictions: u64,
    pub swaps: u64,
    pub pressure_events: u64,
}

#[derive(Debug)]
pub enum MemoryError {
    Io(std::io::Error),
    CapacityExceeded {
        tier: MemoryTier,
        requested: usize,
        capacity: usize,
    },
    MissingBlock(u64),
    BlockExists(u64),
}

impl std::fmt::Display for MemoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(err) => write!(f, "tiered memory I/O error: {err}"),
            Self::CapacityExceeded {
                tier,
                requested,
                capacity,
            } => write!(
                f,
                "{tier:?} tier cannot fit {requested} bytes (capacity {capacity})"
            ),
            Self::MissingBlock(id) => write!(f, "memory block {id} does not exist"),
            Self::BlockExists(id) => write!(
                f,
                "memory block {id} already exists; remove it before inserting a replacement"
            ),
        }
    }
}
impl std::error::Error for MemoryError {}
impl From<std::io::Error> for MemoryError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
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
        Ok(Self {
            config,
            entries: HashMap::new(),
            metrics: MemoryMetrics::default(),
            clock: 0,
        })
    }

    pub fn insert(
        &mut self,
        id: u64,
        bytes: Vec<u8>,
        preferred: MemoryTier,
    ) -> Result<(), MemoryError> {
        if self.entries.contains_key(&id) {
            return Err(MemoryError::BlockExists(id));
        }
        let size = bytes.len();
        let tier = match preferred {
            MemoryTier::Hot if size <= self.config.hot_capacity_bytes => MemoryTier::Hot,
            MemoryTier::Hot if size <= self.config.ram_capacity_bytes => MemoryTier::Ram,
            MemoryTier::Hot => MemoryTier::Disk,
            MemoryTier::Ram if size <= self.config.ram_capacity_bytes => MemoryTier::Ram,
            MemoryTier::Ram => MemoryTier::Disk,
            MemoryTier::Disk => MemoryTier::Disk,
        };
        if tier == MemoryTier::Hot {
            self.make_room(MemoryTier::Hot, size)?;
        }
        if tier == MemoryTier::Ram {
            self.make_room(MemoryTier::Ram, size)?;
        }
        self.clock = self.clock.saturating_add(1);
        let mut entry = Entry {
            data: Some(bytes),
            tier,
            disk_path: None,
            last_touch: self.clock,
            pinned: false,
        };
        if tier == MemoryTier::Disk {
            Self::persist_to_disk(
                &self.config.disk_directory,
                self.clock,
                &mut self.metrics,
                id,
                &mut entry,
            )?;
        }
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
            (
                entry.tier,
                entry
                    .disk_path
                    .as_ref()
                    .map(|p| fs::metadata(p).map(|m| m.len() as usize))
                    .transpose()?
                    .unwrap_or(0),
            )
        };
        if tier != MemoryTier::Disk {
            return Ok(());
        }
        if size > self.config.ram_capacity_bytes {
            return Err(MemoryError::CapacityExceeded {
                tier: MemoryTier::Ram,
                requested: size,
                capacity: self.config.ram_capacity_bytes,
            });
        }
        self.make_room(MemoryTier::Ram, size)?;
        let entry = self
            .entries
            .get_mut(&id)
            .ok_or(MemoryError::MissingBlock(id))?;
        let path = entry
            .disk_path
            .clone()
            .ok_or(MemoryError::MissingBlock(id))?;
        let mut file = File::open(&path)?;
        let mut data = Vec::with_capacity(size);
        file.read_to_end(&mut data)?;
        // Keep the entry disk-backed until the source file has been removed
        // successfully. Otherwise a failed unlink would orphan the only copy.
        fs::remove_file(&path)?;
        entry.data = Some(data);
        entry.tier = MemoryTier::Ram;
        entry.disk_path = None;
        self.metrics.swaps = self.metrics.swaps.saturating_add(1);
        self.refresh_resident_bytes();
        Ok(())
    }

    pub fn pin(&mut self, id: u64, pinned: bool) -> Result<(), MemoryError> {
        let entry = self
            .entries
            .get_mut(&id)
            .ok_or(MemoryError::MissingBlock(id))?;
        entry.pinned = pinned;
        Ok(())
    }

    pub fn tier_of(&self, id: u64) -> Option<MemoryTier> {
        self.entries.get(&id).map(|entry| entry.tier)
    }
    pub fn metrics(&self) -> MemoryMetrics {
        self.metrics
    }

    pub fn remove(&mut self, id: u64) -> bool {
        // Do not drop the index entry until its backing file has been removed.
        // A failed unlink must leave the block addressable for a later retry.
        let disk_path = match self.entries.get(&id) {
            Some(entry) => entry.disk_path.clone(),
            None => return false,
        };
        if let Some(path) = disk_path {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return false,
            }
        }
        self.entries.remove(&id);
        self.refresh_resident_bytes();
        true
    }

    fn make_room(&mut self, tier: MemoryTier, needed: usize) -> Result<(), MemoryError> {
        let capacity = match tier {
            MemoryTier::Hot => self.config.hot_capacity_bytes,
            MemoryTier::Ram => self.config.ram_capacity_bytes,
            MemoryTier::Disk => usize::MAX,
        };
        if needed > capacity {
            return Err(MemoryError::CapacityExceeded {
                tier,
                requested: needed,
                capacity,
            });
        }
        while self.resident_bytes(tier).saturating_add(needed) > capacity {
            self.metrics.pressure_events = self.metrics.pressure_events.saturating_add(1);
            let victim = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.tier == tier && !entry.pinned)
                .min_by_key(|(_, entry)| entry.last_touch)
                .map(|(id, _)| *id);
            let Some(id) = victim else {
                return Err(MemoryError::CapacityExceeded {
                    tier,
                    requested: needed,
                    capacity: capacity.saturating_sub(self.resident_bytes(tier)),
                });
            };
            self.spill(id)?;
            self.metrics.evictions = self.metrics.evictions.saturating_add(1);
        }
        Ok(())
    }

    fn spill(&mut self, id: u64) -> Result<(), MemoryError> {
        let tier = self
            .entries
            .get(&id)
            .ok_or(MemoryError::MissingBlock(id))?
            .tier;
        match tier {
            MemoryTier::Hot => {
                let size = self
                    .entries
                    .get(&id)
                    .and_then(|e| e.data.as_ref())
                    .map(Vec::len)
                    .unwrap_or(0);
                if size <= self.config.ram_capacity_bytes {
                    self.make_room(MemoryTier::Ram, size)?;
                    let entry = self
                        .entries
                        .get_mut(&id)
                        .ok_or(MemoryError::MissingBlock(id))?;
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
        let directory = self.config.disk_directory.clone();
        let clock = self.clock;
        let metrics = &mut self.metrics;
        let entry = self
            .entries
            .get_mut(&id)
            .ok_or(MemoryError::MissingBlock(id))?;
        Self::persist_to_disk(&directory, clock, metrics, id, entry)?;
        self.refresh_resident_bytes();
        Ok(())
    }

    fn persist_to_disk(
        directory: &Path,
        clock: u64,
        metrics: &mut MemoryMetrics,
        id: u64,
        entry: &mut Entry,
    ) -> Result<(), MemoryError> {
        let data = entry
            .data
            .as_ref()
            .ok_or(MemoryError::MissingBlock(id))?
            .clone();
        // Include the monotonic clock in the filename so a replacement can
        // never overwrite a block still referenced by an existing entry.
        let final_path = directory.join(format!("{id}.{clock}.blk"));
        let temp_path = directory.join(format!("{id}.{clock}.tmp"));
        let write_result = (|| -> Result<(), std::io::Error> {
            let mut file = File::create(&temp_path)?;
            file.write_all(&data)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp_path);
            return Err(MemoryError::Io(error));
        }
        if let Err(error) = fs::rename(&temp_path, &final_path) {
            let _ = fs::remove_file(&temp_path);
            return Err(MemoryError::Io(error));
        }
        metrics.disk_bytes_written = metrics.disk_bytes_written.saturating_add(data.len() as u64);
        entry.data = None;
        entry.tier = MemoryTier::Disk;
        entry.disk_path = Some(final_path);
        Ok(())
    }

    fn resident_bytes(&self, tier: MemoryTier) -> usize {
        self.entries
            .values()
            .filter(|entry| entry.tier == tier)
            .filter_map(|entry| entry.data.as_ref())
            .map(Vec::len)
            .sum()
    }

    fn refresh_resident_bytes(&mut self) {
        self.metrics.hot_bytes = self.resident_bytes(MemoryTier::Hot);
        self.metrics.ram_bytes = self.resident_bytes(MemoryTier::Ram);
        self.metrics.disk_bytes_resident = self
            .entries
            .values()
            .filter(|entry| entry.tier == MemoryTier::Disk)
            .filter_map(|entry| entry.disk_path.as_ref())
            .filter_map(|path| fs::metadata(path).ok())
            .map(|metadata| metadata.len())
            .sum();
    }
}

pub fn default_disk_directory(base: &Path) -> PathBuf {
    base.join("omniroute-memory")
}
