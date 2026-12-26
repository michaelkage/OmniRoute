use crate::{InferenceError, Tokenizer};
use std::collections::HashMap;
use std::sync::Arc;

/// Thread-safe tokenizer registry. Registrations are explicit and keyed by
/// model metadata; no tokenizer is silently guessed from a filename.
#[derive(Default)]
pub struct TokenizerRegistry {
    tokenizers: HashMap<String, Arc<dyn Tokenizer>>,
}

impl TokenizerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register<T>(&mut self, id: impl Into<String>, tokenizer: T) -> Result<(), InferenceError>
    where
        T: Tokenizer + 'static,
    {
        let id = id.into();
        if id.trim().is_empty() {
            return Err(InferenceError::InvalidModel(
                "tokenizer ID must not be empty".into(),
            ));
        }
        if self.tokenizers.contains_key(&id) {
            return Err(InferenceError::InvalidModel(format!(
                "tokenizer {id} is already registered"
            )));
        }
        self.tokenizers.insert(id, Arc::new(tokenizer));
        Ok(())
    }

    pub fn register_shared(
        &mut self,
        id: impl Into<String>,
        tokenizer: Arc<dyn Tokenizer>,
    ) -> Result<(), InferenceError> {
        let id = id.into();
        if id.trim().is_empty() || self.tokenizers.contains_key(&id) {
            return Err(InferenceError::InvalidModel(
                "tokenizer ID is empty or already registered".into(),
            ));
        }
        self.tokenizers.insert(id, tokenizer);
        Ok(())
    }

    pub fn resolve(&self, id: &str) -> Result<Arc<dyn Tokenizer>, InferenceError> {
        self.tokenizers.get(id).cloned().ok_or_else(|| {
            InferenceError::InvalidModel(format!("tokenizer {id} is not registered"))
        })
    }

    pub fn contains(&self, id: &str) -> bool {
        self.tokenizers.contains_key(id)
    }
}

/// A deliberately simple byte tokenizer for smoke tests and tiny fixtures.
/// Production models should register their actual BPE/SentencePiece tokenizer.
#[derive(Debug, Default, Clone, Copy)]
pub struct ByteTokenizer;

impl Tokenizer for ByteTokenizer {
    fn encode(&self, text: &str) -> Result<Vec<u32>, InferenceError> {
        Ok(text
            .as_bytes()
            .iter()
            .map(|byte| u32::from(*byte))
            .collect())
    }

    fn decode(&self, tokens: &[u32]) -> Result<String, InferenceError> {
        let mut bytes = Vec::with_capacity(tokens.len());
        for token in tokens {
            let byte = u8::try_from(*token).map_err(|_| {
                InferenceError::InvalidModel(format!(
                    "byte tokenizer cannot decode token ID {token}"
                ))
            })?;
            bytes.push(byte);
        }
        String::from_utf8(bytes).map_err(|error| {
            InferenceError::InvalidModel(format!("decoded tokens are not UTF-8: {error}"))
        })
    }
}

/// Hugging Face tokenizer.json adapter. Enable the hf-tokenizers Cargo feature
/// to use the upstream tokenizers implementation for BPE and Unigram models.
#[cfg(feature = "hf-tokenizers")]
pub struct HuggingFaceTokenizer {
    inner: tokenizers::Tokenizer,
}

#[cfg(feature = "hf-tokenizers")]
impl HuggingFaceTokenizer {
    pub fn from_file(path: &std::path::Path) -> Result<Self, InferenceError> {
        const MAX_TOKENIZER_BYTES: u64 = 32 * 1024 * 1024;
        let metadata = std::fs::metadata(path)?;
        if !metadata.is_file() || metadata.len() > MAX_TOKENIZER_BYTES {
            return Err(InferenceError::InvalidModel(
                "tokenizer.json must be a regular file no larger than 32 MiB".into(),
            ));
        }
        let inner = tokenizers::Tokenizer::from_file(path).map_err(|error| {
            InferenceError::InvalidModel(format!("Hugging Face tokenizer.json is invalid: {error}"))
        })?;
        Ok(Self { inner })
    }
}

#[cfg(feature = "hf-tokenizers")]
impl Tokenizer for HuggingFaceTokenizer {
    fn encode(&self, text: &str) -> Result<Vec<u32>, InferenceError> {
        self.inner
            .encode(text, true)
            .map(|encoding| encoding.get_ids().to_vec())
            .map_err(|error| {
                InferenceError::InvalidModel(format!("Hugging Face tokenization failed: {error}"))
            })
    }

    fn decode(&self, tokens: &[u32]) -> Result<String, InferenceError> {
        self.inner.decode(tokens, false).map_err(|error| {
            InferenceError::InvalidModel(format!("Hugging Face detokenization failed: {error}"))
        })
    }
}
