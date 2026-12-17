use omni_gateway::{MicroBatcher, ModelTarget, PrefixCache, RouteRequirements, SemanticRouter};
use std::time::Duration;

fn target(id: &str, tags: &[&str]) -> ModelTarget {
    ModelTarget {
        id: id.into(),
        endpoint: "http://127.0.0.1".into(),
        capabilities: vec!["chat".into()],
        max_concurrency: 2,
        semantic_tags: tags.iter().map(|tag| (*tag).into()).collect(),
    }
}

#[test]
fn semantic_router_selects_capable_matching_target() -> Result<(), Box<dyn std::error::Error>> {
    let mut router = SemanticRouter::default();
    router.register(target("general", &["general"]));
    router.register(target("code", &["coding"]));
    let selected = router.acquire(&RouteRequirements {
        semantic_hint: Some("coding".into()),
        required_capabilities: vec!["chat".into()],
        preferred_model: None,
    })?;
    assert_eq!(selected.id, "code");
    Ok(())
}

#[test]
fn prefix_cache_is_bounded() {
    let mut cache = PrefixCache::new(12);
    cache.insert(b"prefix-a".to_vec(), vec![1; 4]);
    cache.insert(b"prefix-b".to_vec(), vec![2; 4]);
    assert!(cache.get(b"prefix-a").is_none());
    assert_eq!(cache.metrics().2, 12);
}

#[test]
fn batcher_flushes_at_capacity() -> Result<(), Box<dyn std::error::Error>> {
    let mut batcher = MicroBatcher::new(2, Duration::from_millis(50));
    assert!(batcher.push(1)?.is_none());
    assert_eq!(batcher.push(2)?, Some(vec![1, 2]));
    assert!(batcher.is_empty());
    Ok(())
}

#[test]
fn prefix_cache_accounts_for_key_bytes() {
    let mut cache = PrefixCache::new(8);
    cache.insert(b"12345".to_vec(), vec![1; 4]);
    assert!(cache.get(b"12345").is_none());
    assert_eq!(cache.metrics().2, 0);
}

#[test]
fn successful_result_resets_consecutive_failure_count() {
    let mut router = SemanticRouter::default();
    router.register(target("recovering", &["general"]));
    router.report_result("recovering", Duration::from_millis(20), false);
    router.report_result("recovering", Duration::from_millis(20), false);
    router.report_result("recovering", Duration::from_millis(10), true);
    router.report_result("recovering", Duration::from_millis(20), false);
    router.report_result("recovering", Duration::from_millis(20), false);
    let state = router
        .snapshot()
        .into_iter()
        .find(|state| state.target.id == "recovering");
    let Some(state) = state else {
        panic!("registered target missing");
    };
    assert_eq!(state.health, omni_gateway::Health::Degraded);
    assert_eq!(state.failures, 2);
}
