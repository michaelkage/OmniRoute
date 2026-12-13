use omni_memory::{KvCache,KvCacheError};
#[test]fn kv_cache_evicts_lru_token(){let mut c=KvCache::new(24);assert!(c.insert(1,0,vec![1.0],vec![1.0]).is_ok());assert!(c.insert(1,1,vec![2.0],vec![2.0]).is_ok());assert!(c.get(1,0).is_some());assert!(c.insert(2,0,vec![3.0,3.0],vec![3.0,3.0]).is_ok());assert!(c.get(1,1).is_none());assert!(c.get(1,0).is_some());assert_eq!(c.metrics().evictions,1);}
#[test]fn pinned_entries_are_not_evicted(){let mut c=KvCache::new(8);assert!(c.insert(1,0,vec![1.0],vec![1.0]).is_ok());assert!(c.pin(1,0,true).is_ok());assert_eq!(c.insert(2,0,vec![2.0],vec![2.0]),Err(KvCacheError::PinnedCapacityExhausted));assert!(c.get(1,0).is_some());}
#[test]fn byte_budget_and_sequence_cleanup(){let mut c=KvCache::new(16);assert!(matches!(c.insert(1,0,vec![0.0;4],vec![0.0]),Err(KvCacheError::EntryTooLarge{..})));assert!(c.insert(1,0,vec![1.0],vec![2.0]).is_ok());assert!(c.insert(1,1,vec![3.0],vec![4.0]).is_ok());assert_eq!(c.remove_sequence(1),2);assert_eq!(c.metrics().resident_bytes,0);}

#[test]
fn failed_insert_keeps_existing_cache_entries() {
 let mut c=KvCache::new(16);
 assert!(c.insert(1,0,vec![1.0],vec![1.0]).is_ok());
 assert!(c.insert(2,0,vec![2.0],vec![2.0]).is_ok());
 assert!(c.pin(2,0,true).is_ok());
 assert_eq!(c.insert(1,0,vec![3.0,3.0],vec![3.0,3.0]),Err(KvCacheError::PinnedCapacityExhausted));
 assert_eq!(c.get(1,0).map(|entry|entry.key),Some(vec![1.0]));
 assert!(c.get(2,0).is_some());
}
