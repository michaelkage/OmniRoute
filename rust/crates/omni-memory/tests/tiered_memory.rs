use omni_memory::{MemoryConfig, MemoryTier, TieredMemory};
use std::path::PathBuf;

fn manager() -> Result<TieredMemory, Box<dyn std::error::Error>> {
    let path = std::env::temp_dir().join(format!(
        "omni-memory-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    Ok(TieredMemory::new(MemoryConfig {
        hot_capacity_bytes: 4,
        ram_capacity_bytes: 4,
        disk_directory: PathBuf::from(path),
    })?)
}

#[test]
fn spills_hot_to_ram_then_disk_and_prefetches() -> Result<(), Box<dyn std::error::Error>> {
    let mut memory = manager()?;
    memory.insert(1, vec![1; 4], MemoryTier::Hot)?;
    memory.insert(2, vec![2; 4], MemoryTier::Hot)?;
    assert_eq!(memory.tier_of(1), Some(MemoryTier::Ram));
    memory.insert(3, vec![3; 4], MemoryTier::Hot)?;
    assert_eq!(memory.tier_of(1), Some(MemoryTier::Disk));
    assert_eq!(memory.get(1)?, vec![1; 4]);
    memory.prefetch_to_ram(1)?;
    assert_eq!(memory.tier_of(1), Some(MemoryTier::Ram));
    assert!(memory.metrics().swaps > 0);
    Ok(())
}

#[test]
fn pinned_blocks_are_not_evicted() -> Result<(), Box<dyn std::error::Error>> {
    let mut memory = manager()?;
    memory.insert(1, vec![1; 4], MemoryTier::Hot)?;
    memory.pin(1, true)?;
    memory.insert(2, vec![2; 5], MemoryTier::Hot)?;
    assert_eq!(memory.tier_of(1), Some(MemoryTier::Hot));
    Ok(())
}

#[test]
fn duplicate_insert_is_rejected_without_destroying_existing_block(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut memory = manager()?;
    memory.insert(7, vec![7; 4], MemoryTier::Hot)?;
    assert!(memory.insert(7, vec![9; 4], MemoryTier::Hot).is_err());
    assert_eq!(memory.get(7)?, vec![7; 4]);
    Ok(())
}

#[test]
fn removing_disk_backed_block_cleans_up_its_file() -> Result<(), Box<dyn std::error::Error>> {
    let directory = std::env::temp_dir().join(format!(
        "omni-memory-remove-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let mut memory = TieredMemory::new(MemoryConfig {
        hot_capacity_bytes: 4,
        ram_capacity_bytes: 4,
        disk_directory: directory.clone(),
    })?;
    memory.insert(1, vec![1; 4], MemoryTier::Hot)?;
    memory.insert(2, vec![2; 4], MemoryTier::Hot)?;
    memory.insert(3, vec![3; 4], MemoryTier::Hot)?;
    assert_eq!(memory.tier_of(1), Some(MemoryTier::Disk));
    assert_eq!(std::fs::read_dir(&directory)?.count(), 1);
    assert!(memory.remove(1));
    assert_eq!(std::fs::read_dir(&directory)?.count(), 0);
    assert!(!memory.remove(1));
    Ok(())
}
