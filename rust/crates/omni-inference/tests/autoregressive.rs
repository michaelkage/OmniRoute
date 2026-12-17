use omni_inference::{
    AutoregressiveGreedyGenerator, CancellationToken, EventSink, GenerationConfig, GenerationEvent,
    InferenceError, TokenDecoder,
};
use std::sync::Mutex;

struct ScriptedDecoder {
    outputs: Vec<Vec<f32>>,
    contexts: Mutex<Vec<Vec<u32>>>,
}

impl TokenDecoder for ScriptedDecoder {
    fn next_token_logits(&self, context: &[u32]) -> Result<Vec<f32>, InferenceError> {
        let mut contexts = self
            .contexts
            .lock()
            .map_err(|_| InferenceError::InvalidModel("test context lock poisoned".into()))?;
        contexts.push(context.to_vec());
        let index = contexts.len() - 1;
        drop(contexts);
        self.outputs
            .get(index)
            .cloned()
            .ok_or_else(|| InferenceError::InvalidModel("scripted decoder exhausted".into()))
    }
}

#[derive(Default)]
struct VecSink(Vec<GenerationEvent>);

impl EventSink for VecSink {
    fn send(&mut self, event: GenerationEvent) -> Result<(), InferenceError> {
        self.0.push(event);
        Ok(())
    }
}

#[test]
fn autoregressive_greedy_decodes_multiple_tokens_and_stops_at_eos(
) -> Result<(), Box<dyn std::error::Error>> {
    let decoder = ScriptedDecoder {
        outputs: vec![
            vec![0.1, 0.9, 0.2],
            vec![0.8, 0.2, 0.1],
            vec![0.0, 0.0, 1.0],
        ],
        contexts: Mutex::new(Vec::new()),
    };
    let mut sink = VecSink::default();
    AutoregressiveGreedyGenerator.generate_to_sink(
        &decoder,
        &[7],
        GenerationConfig {
            max_tokens: 10,
            temperature: 0.0,
        },
        8,
        Some(2),
        &CancellationToken::new(),
        &mut sink,
    )?;

    assert_eq!(
        sink.0,
        vec![
            GenerationEvent::Token(1),
            GenerationEvent::Token(0),
            GenerationEvent::Token(2),
            GenerationEvent::Finished,
        ]
    );
    let observed_contexts = decoder
        .contexts
        .lock()
        .map_err(|_| std::io::Error::other("test context lock poisoned"))?
        .clone();
    assert_eq!(observed_contexts, vec![vec![7], vec![7, 1], vec![7, 1, 0]]);
    Ok(())
}

#[test]
fn autoregressive_greedy_uses_lowest_token_id_for_ties() -> Result<(), Box<dyn std::error::Error>> {
    let decoder = ScriptedDecoder {
        outputs: vec![vec![3.0, 3.0, 2.0]],
        contexts: Mutex::new(Vec::new()),
    };
    let mut sink = VecSink::default();
    AutoregressiveGreedyGenerator.generate_to_sink(
        &decoder,
        &[],
        GenerationConfig {
            max_tokens: 1,
            temperature: 0.0,
        },
        4,
        None,
        &CancellationToken::new(),
        &mut sink,
    )?;
    assert_eq!(
        sink.0,
        vec![GenerationEvent::Token(0), GenerationEvent::Finished]
    );
    Ok(())
}

#[test]
fn autoregressive_greedy_bounds_context_by_evicting_oldest_tokens(
) -> Result<(), Box<dyn std::error::Error>> {
    let decoder = ScriptedDecoder {
        outputs: vec![vec![0.0, 1.0], vec![0.0, 1.0]],
        contexts: Mutex::new(Vec::new()),
    };
    let mut sink = VecSink::default();
    AutoregressiveGreedyGenerator.generate_to_sink(
        &decoder,
        &[3, 4, 5, 6],
        GenerationConfig {
            max_tokens: 2,
            temperature: 0.0,
        },
        3,
        None,
        &CancellationToken::new(),
        &mut sink,
    )?;
    let observed_contexts = decoder
        .contexts
        .lock()
        .map_err(|_| std::io::Error::other("test context lock poisoned"))?
        .clone();
    assert_eq!(observed_contexts, vec![vec![4, 5, 6], vec![5, 6, 1]]);
    Ok(())
}

#[test]
fn autoregressive_greedy_rejects_nan_logits() {
    let decoder = ScriptedDecoder {
        outputs: vec![vec![f32::NAN, f32::INFINITY]],
        contexts: Mutex::new(Vec::new()),
    };
    let mut sink = VecSink::default();
    let result = AutoregressiveGreedyGenerator.generate_to_sink(
        &decoder,
        &[],
        GenerationConfig {
            max_tokens: 1,
            temperature: 0.0,
        },
        4,
        None,
        &CancellationToken::new(),
        &mut sink,
    );
    assert!(matches!(result, Err(InferenceError::InvalidModel(_))));
}

#[test]
fn autoregressive_greedy_rejects_unbounded_context_configuration() {
    let decoder = ScriptedDecoder {
        outputs: vec![],
        contexts: Mutex::new(Vec::new()),
    };
    let mut sink = VecSink::default();
    let result = AutoregressiveGreedyGenerator.generate_to_sink(
        &decoder,
        &[],
        GenerationConfig::default(),
        0,
        None,
        &CancellationToken::new(),
        &mut sink,
    );
    assert!(matches!(result, Err(InferenceError::InvalidModel(_))));
}

#[test]
fn generation_metrics_capture_ttft_throughput_memory_and_tokens(
) -> Result<(), Box<dyn std::error::Error>> {
    let decoder = ScriptedDecoder {
        outputs: vec![vec![0.1, 0.9], vec![0.8, 0.2]],
        contexts: Mutex::new(Vec::new()),
    };
    let mut sink = VecSink::default();
    let mut metrics = omni_inference::metrics::GenerationMetrics::default();
    AutoregressiveGreedyGenerator.generate_to_sink_with_metrics(
        &decoder,
        &[9, 8],
        GenerationConfig {
            max_tokens: 2,
            temperature: 0.0,
        },
        8,
        None,
        &CancellationToken::new(),
        &mut sink,
        &mut metrics,
    )?;
    assert_eq!(metrics.prompt_tokens, 2);
    assert_eq!(metrics.generated_tokens, 2);
    assert!(metrics.time_to_first_token.is_some());
    assert!(metrics.elapsed > std::time::Duration::ZERO);
    assert!(metrics.tokens_per_second > 0.0);
    assert!(!metrics.cancelled);
    Ok(())
}

#[test]
fn generation_metrics_mark_cooperative_cancellation() {
    let decoder = ScriptedDecoder {
        outputs: vec![],
        contexts: Mutex::new(Vec::new()),
    };
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let mut sink = VecSink::default();
    let mut metrics = omni_inference::metrics::GenerationMetrics::default();
    let result = AutoregressiveGreedyGenerator.generate_to_sink_with_metrics(
        &decoder,
        &[1],
        GenerationConfig::default(),
        8,
        None,
        &cancellation,
        &mut sink,
        &mut metrics,
    );
    assert!(matches!(result, Err(InferenceError::Cancelled)));
    assert!(metrics.cancelled);
    assert_eq!(metrics.generated_tokens, 0);
}

#[test]
fn cancellation_after_first_token_records_partial_generation_metrics() {
    struct CancellingSink {
        cancellation: CancellationToken,
        tokens: usize,
    }

    impl EventSink for CancellingSink {
        fn send(&mut self, event: GenerationEvent) -> Result<(), InferenceError> {
            if matches!(event, GenerationEvent::Token(_)) {
                self.tokens += 1;
                self.cancellation.cancel();
            }
            Ok(())
        }
    }

    let decoder = ScriptedDecoder {
        outputs: vec![vec![0.0, 1.0], vec![0.0, 1.0]],
        contexts: Mutex::new(Vec::new()),
    };
    let cancellation = CancellationToken::new();
    let mut sink = CancellingSink {
        cancellation: cancellation.clone(),
        tokens: 0,
    };
    let mut metrics = omni_inference::metrics::GenerationMetrics::default();
    let result = AutoregressiveGreedyGenerator.generate_to_sink_with_metrics(
        &decoder,
        &[1, 2],
        GenerationConfig {
            max_tokens: 4,
            temperature: 0.0,
        },
        8,
        None,
        &cancellation,
        &mut sink,
        &mut metrics,
    );

    assert!(matches!(result, Err(InferenceError::Cancelled)));
    assert_eq!(sink.tokens, 1);
    assert_eq!(metrics.generated_tokens, 1);
    assert!(metrics.cancelled);
}
