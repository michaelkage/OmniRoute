use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GenerationMetrics {
    pub prompt_tokens: u64,
    pub generated_tokens: u64,
    pub elapsed: Duration,
    pub time_to_first_token: Option<Duration>,
    pub tokens_per_second: f64,
    pub resident_memory_bytes: Option<u64>,
    pub cancelled: bool,
}

impl GenerationMetrics {
    pub fn begin(prompt_tokens: usize) -> GenerationMetricsRecorder {
        GenerationMetricsRecorder {
            started: Instant::now(),
            first_token_at: None,
            metrics: Self {
                prompt_tokens: prompt_tokens as u64,
                ..Self::default()
            },
        }
    }
}

pub struct GenerationMetricsRecorder {
    started: Instant,
    first_token_at: Option<Instant>,
    metrics: GenerationMetrics,
}

impl GenerationMetricsRecorder {
    pub fn record_token(&mut self) {
        if self.first_token_at.is_none() {
            let now = Instant::now();
            self.first_token_at = Some(now);
            self.metrics.time_to_first_token = Some(now.duration_since(self.started));
        }
        self.metrics.generated_tokens = self.metrics.generated_tokens.saturating_add(1);
    }

    pub fn finish(&mut self, cancelled: bool) -> GenerationMetrics {
        self.metrics.elapsed = self.started.elapsed();
        self.metrics.cancelled = cancelled;
        self.metrics.tokens_per_second = if self.metrics.elapsed.is_zero() {
            0.0
        } else {
            self.metrics.generated_tokens as f64 / self.metrics.elapsed.as_secs_f64()
        };
        self.metrics.resident_memory_bytes = resident_memory_bytes();
        self.metrics
    }

    pub fn snapshot(&self) -> GenerationMetrics {
        self.metrics
    }
}

/// Linux exposes current process RSS in /proc. Other platforms return None
/// instead of substituting an inaccurate estimate.
pub fn resident_memory_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    let kib = line.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    kib.checked_mul(1024)
}
