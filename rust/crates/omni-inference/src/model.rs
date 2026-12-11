use crate::InferenceError;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// File-backed model payload. Large format-specific loaders can replace this
/// boundary with mmap/streamed tensor readers without changing backend traits.
#[derive(Debug)]
pub struct ModelFile {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
}

pub trait ModelLoader: Send + Sync {
    fn load(&self, path: &Path) -> Result<ModelFile, InferenceError>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct FileModelLoader;

impl ModelLoader for FileModelLoader {
    fn load(&self, path: &Path) -> Result<ModelFile, InferenceError> {
        let mut file = File::open(path)?;
        let metadata = file.metadata()?;
        let capacity = usize::try_from(metadata.len())
            .map_err(|_| InferenceError::InvalidModel("model file exceeds addressable memory".into()))?;
        let mut bytes = Vec::with_capacity(capacity);
        file.read_to_end(&mut bytes)?;
        Ok(ModelFile { path: path.to_path_buf(), bytes })
    }
}

/// Tokenization is deliberately independent of the runtime. Integrations can
/// provide a tokenizer implementation without forcing a tokenizer dependency.
pub trait Tokenizer: Send + Sync {
    fn encode(&self, text: &str) -> Result<Vec<u32>, InferenceError>;
    fn decode(&self, tokens: &[u32]) -> Result<String, InferenceError>;
}
