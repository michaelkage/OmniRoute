//! Low-overhead local model routing primitives. HTTP adapters can wrap this API
//! while OmniRoute's existing TypeScript API remains the public compatibility layer.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelTarget {
    pub id: String,
    pub endpoint: String,
    pub capabilities: Vec<String>,
    pub max_concurrency: usize,
    pub semantic_tags: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Healthy,
    Degraded,
    Unavailable,
}

#[derive(Debug, Clone)]
pub struct TargetState {
    pub target: ModelTarget,
    pub health: Health,
    pub active_requests: usize,
    pub failures: u64,
    pub last_latency: Duration,
}

#[derive(Debug, Clone, Default)]
pub struct RouteRequirements {
    pub required_capabilities: Vec<String>,
    pub semantic_hint: Option<String>,
    pub preferred_model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayError {
    NoEligibleTarget,
    BatchFull,
}

impl std::fmt::Display for GatewayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoEligibleTarget => write!(f, "no healthy model satisfies request"),
            Self::BatchFull => write!(f, "request batch is full"),
        }
    }
}
impl std::error::Error for GatewayError {}

#[derive(Debug, Default)]
pub struct SemanticRouter {
    targets: HashMap<String, TargetState>,
}

impl SemanticRouter {
    pub fn register(&mut self, target: ModelTarget) {
        self.targets.insert(
            target.id.clone(),
            TargetState {
                target,
                health: Health::Healthy,
                active_requests: 0,
                failures: 0,
                last_latency: Duration::ZERO,
            },
        );
    }

    pub fn report_result(&mut self, id: &str, latency: Duration, success: bool) {
        if let Some(state) = self.targets.get_mut(id) {
            state.last_latency = latency;
            if success {
                state.failures = 0;
                state.health = Health::Healthy;
                state.active_requests = state.active_requests.saturating_sub(1);
            } else {
                state.failures = state.failures.saturating_add(1);
                state.health = if state.failures >= 3 {
                    Health::Unavailable
                } else {
                    Health::Degraded
                };
                state.active_requests = state.active_requests.saturating_sub(1);
            }
        }
    }

    pub fn acquire(
        &mut self,
        requirements: &RouteRequirements,
    ) -> Result<ModelTarget, GatewayError> {
        let best = self
            .targets
            .values_mut()
            .filter(|state| {
                state.health != Health::Unavailable
                    && state.active_requests < state.target.max_concurrency.max(1)
                    && requirements
                        .required_capabilities
                        .iter()
                        .all(|cap| state.target.capabilities.contains(cap))
            })
            .map(|state| {
                let preferred =
                    requirements.preferred_model.as_deref() == Some(state.target.id.as_str());
                let semantic = requirements
                    .semantic_hint
                    .as_ref()
                    .map(|hint| {
                        state
                            .target
                            .semantic_tags
                            .iter()
                            .any(|tag| tag.eq_ignore_ascii_case(hint))
                    })
                    .unwrap_or(false);
                let score = (if preferred { 1_000_000_i64 } else { 0 })
                    + (if semantic { 100_000 } else { 0 })
                    - (state.active_requests as i64 * 1_000)
                    - state.last_latency.as_millis().min(99_999) as i64
                    - (state.failures.min(99) * 100) as i64;
                (score, state)
            })
            .max_by_key(|(score, _)| *score);
        let Some((_, state)) = best else {
            return Err(GatewayError::NoEligibleTarget);
        };
        state.active_requests = state.active_requests.saturating_add(1);
        Ok(state.target.clone())
    }

    pub fn snapshot(&self) -> Vec<TargetState> {
        self.targets.values().cloned().collect()
    }
}

#[derive(Debug)]
struct CacheEntry {
    value: Vec<u8>,
    touched: u64,
}

#[derive(Debug)]
pub struct PrefixCache {
    entries: HashMap<Vec<u8>, CacheEntry>,
    max_bytes: usize,
    used_bytes: usize,
    clock: u64,
    hits: u64,
    misses: u64,
}

impl PrefixCache {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            max_bytes,
            used_bytes: 0,
            clock: 0,
            hits: 0,
            misses: 0,
        }
    }

    pub fn get(&mut self, key: &[u8]) -> Option<Vec<u8>> {
        self.clock = self.clock.saturating_add(1);
        match self.entries.get_mut(key) {
            Some(entry) => {
                entry.touched = self.clock;
                self.hits = self.hits.saturating_add(1);
                Some(entry.value.clone())
            }
            None => {
                self.misses = self.misses.saturating_add(1);
                None
            }
        }
    }

    pub fn insert(&mut self, key: Vec<u8>, value: Vec<u8>) {
        // Store the exact prefix rather than only a hash. A digest collision must
        // never return another request's cached model output.
        let entry_bytes = key.len().saturating_add(value.len());
        if entry_bytes > self.max_bytes {
            return;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.used_bytes = self
                .used_bytes
                .saturating_sub(key.len().saturating_add(old.value.len()));
        }
        while self.used_bytes.saturating_add(entry_bytes) > self.max_bytes {
            let victim = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.touched)
                .map(|(key, _)| key.clone());
            let Some(victim_key) = victim else {
                break;
            };
            if let Some(old) = self.entries.remove(&victim_key) {
                self.used_bytes = self
                    .used_bytes
                    .saturating_sub(victim_key.len().saturating_add(old.value.len()));
            }
        }
        self.clock = self.clock.saturating_add(1);
        self.used_bytes = self.used_bytes.saturating_add(entry_bytes);
        self.entries.insert(
            key,
            CacheEntry {
                value,
                touched: self.clock,
            },
        );
    }

    pub fn metrics(&self) -> (u64, u64, usize) {
        (self.hits, self.misses, self.used_bytes)
    }
}

#[derive(Debug, Clone)]
pub struct BatchItem<T> {
    pub enqueued_at: Instant,
    pub value: T,
}

#[derive(Debug)]
pub struct MicroBatcher<T> {
    queue: VecDeque<BatchItem<T>>,
    max_batch: usize,
    max_wait: Duration,
}

impl<T> MicroBatcher<T> {
    pub fn new(max_batch: usize, max_wait: Duration) -> Self {
        Self {
            queue: VecDeque::new(),
            max_batch: max_batch.max(1),
            max_wait,
        }
    }

    pub fn push(&mut self, value: T) -> Result<Option<Vec<T>>, GatewayError> {
        self.queue.push_back(BatchItem {
            enqueued_at: Instant::now(),
            value,
        });
        if self.queue.len() >= self.max_batch {
            Ok(Some(self.drain()))
        } else {
            Ok(None)
        }
    }

    pub fn flush_if_due(&mut self, now: Instant) -> Option<Vec<T>> {
        let due = self
            .queue
            .front()
            .map(|item| now.saturating_duration_since(item.enqueued_at) >= self.max_wait)
            .unwrap_or(false);
        if due {
            Some(self.drain())
        } else {
            None
        }
    }

    pub fn drain(&mut self) -> Vec<T> {
        self.queue.drain(..).map(|item| item.value).collect()
    }
    pub fn len(&self) -> usize {
        self.queue.len()
    }
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}
