use crate::InferenceError;
use std::fs::File;
use std::io::{Read, Take};
use std::path::{Path, PathBuf};

/// Default upper bound for in-memory model files. Use BoundedFileModelLoader
/// with an explicit limit when a deployment has a different memory budget.
pub const DEFAULT_MAX_MODEL_BYTES: u64 = 2 * 1024 * 1024 * 1024;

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
        BoundedFileModelLoader::new(DEFAULT_MAX_MODEL_BYTES).load(path)
    }
}

/// A model loader that refuses files larger than its configured byte budget.
/// The read itself is capped at limit + 1, so a file that grows after metadata
/// inspection cannot cause an unbounded allocation.
#[derive(Debug, Clone, Copy)]
pub struct BoundedFileModelLoader {
    max_bytes: u64,
}

impl BoundedFileModelLoader {
    pub const fn new(max_bytes: u64) -> Self {
        Self { max_bytes }
    }

    pub const fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    fn read_limited(
        &self,
        file: File,
        path: &Path,
        metadata_len: u64,
    ) -> Result<ModelFile, InferenceError> {
        if metadata_len > self.max_bytes {
            return Err(InferenceError::ModelTooLarge {
                limit: self.max_bytes,
                actual: metadata_len,
            });
        }

        let capacity = usize::try_from(metadata_len).map_err(|_| {
            InferenceError::InvalidModel("model file exceeds addressable memory".into())
        })?;
        let mut bytes = Vec::with_capacity(capacity);
        let read_limit = self.max_bytes.saturating_add(1);
        let mut limited: Take<File> = file.take(read_limit);
        limited.read_to_end(&mut bytes)?;

        if bytes.len() as u64 > self.max_bytes {
            return Err(InferenceError::ModelTooLarge {
                limit: self.max_bytes,
                actual: bytes.len() as u64,
            });
        }

        Ok(ModelFile {
            path: path.to_path_buf(),
            bytes,
        })
    }
}

impl ModelLoader for BoundedFileModelLoader {
    fn load(&self, path: &Path) -> Result<ModelFile, InferenceError> {
        let file = File::open(path)?;
        let metadata_len = file.metadata()?.len();
        self.read_limited(file, path, metadata_len)
    }
}

/// Tokenization is deliberately independent of the runtime. Integrations can
/// provide a tokenizer implementation without forcing a tokenizer dependency.
pub trait Tokenizer: Send + Sync {
    fn encode(&self, text: &str) -> Result<Vec<u32>, InferenceError>;
    fn decode(&self, tokens: &[u32]) -> Result<String, InferenceError>;
}
