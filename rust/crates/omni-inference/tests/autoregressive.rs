use omni_inference::{
    AutoregressiveGreedyGenerator, CancellationToken, EventSink, GenerationConfig,
    GenerationEvent, InferenceError, TokenDecoder,
};
use std::sync::Mutex;

struct ScriptedDecoder {
    outputs: Vec<Vec<f32>>,
    contexts: Mutex<Vec<Vec<u32>>>,
}

impl TokenDecoder for ScriptedDecoder {
    fn next_token_logits(&self, context: &[u32]) -> Result<Vec<f32>, InferenceError> {
        self.contexts.lock().map_err(|_| {
            InferenceError::InvalidModel("test context lock poisoned".into())
        })?.push(context.to_vec());
        let index = self.contexts.lock().map_err(|_| {
            InferenceError::InvalidModel("test context lock poisoned".into())
        })?.len() - 1;
        self.outputs.get(index).cloned().ok_or_else(|| {
            InferenceError::InvalidModel("scripted decoder exhausted".into())
        })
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
fn autoregressive_greedy_decodes_multiple_tokens_and_stops_at_eos() {
    let decoder = ScriptedDecoder {
        outputs: vec![vec![0.1, 0.9, 0.2], vec![0.8, 0.2, 0.1], vec![0.0, 0.0, 1.0]],
        contexts: Mutex::new(Vec::new()),
    };
    let mut sink = VecSink::default();
    AutoregressiveGreedyGenerator.generate_to_sink(
        &decoder, &[7], GenerationConfig { max_tokens: 10, temperature: 0.0 },
        8, Some(2), &CancellationToken::new(), &mut sink,
    ).expect("generation succeeds");

    assert_eq!(sink.0, vec![
        GenerationEvent::Token(1),
        GenerationEvent::Token(0),
        GenerationEvent::Token(2),
        GenerationEvent::Finished,
    ]);
    assert_eq!(*decoder.contexts.lock().expect("context lock"), vec![
        vec![7], vec![7, 1], vec![7, 1, 0],
    ]);
}

#[test]
fn autoregressive_greedy_uses_lowest_token_id_for_ties() {
    let decoder = ScriptedDecoder {
        outputs: vec![vec![3.0, 3.0, 2.0]],
        contexts: Mutex::new(Vec::new()),
    };
    let mut sink = VecSink::default();
    AutoregressiveGreedyGenerator.generate_to_sink(
        &decoder, &[], GenerationConfig { max_tokens: 1, temperature: 0.0 },
        4, None, &CancellationToken::new(), &mut sink,
    ).expect("generation succeeds");
    assert_eq!(sink.0, vec![GenerationEvent::Token(0), GenerationEvent::Finished]);
}

#[test]
fn autoregressive_greedy_bounds_context_by_evicting_oldest_tokens() {
    let decoder = ScriptedDecoder {
        outputs: vec![vec![0.0, 1.0], vec![0.0, 1.0]],
        contexts: Mutex::new(Vec::new()),
    };
    let mut sink = VecSink::default();
    AutoregressiveGreedyGenerator.generate_to_sink(
        &decoder, &[4, 5, 6], GenerationConfig { max_tokens: 2, temperature: 0.0 },
        3, None, &CancellationToken::new(), &mut sink,
    ).expect("generation succeeds");
    assert_eq!(*decoder.contexts.lock().expect("context lock"), vec![
        vec![4, 5, 6], vec![5, 6, 1],
    ]);
}

#[test]
fn autoregressive_greedy_rejects_nan_logits() {
    let decoder = ScriptedDecoder {
        outputs: vec![vec![f32::NAN, f32::INFINITY]],
        contexts: Mutex::new(Vec::new()),
    };
    let mut sink = VecSink::default();
    let result = AutoregressiveGreedyGenerator.generate_to_sink(
        &decoder, &[], GenerationConfig { max_tokens: 1, temperature: 0.0 },
        4, None, &CancellationToken::new(), &mut sink,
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
        &decoder, &[], GenerationConfig::default(), 0, None,
        &CancellationToken::new(), &mut sink,
    );
    assert!(matches!(result, Err(InferenceError::InvalidModel(_))));
}
