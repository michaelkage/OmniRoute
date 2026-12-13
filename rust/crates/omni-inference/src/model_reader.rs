use crate::InferenceError;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Random-access, bounded reader for model files. Unlike ModelFile, this type
/// never retains the complete model payload in memory.
#[derive(Debug)]
pub struct FileModelReader {
    file: File,
    path: PathBuf,
    file_len: u64,
    max_read_bytes: usize,
}

impl FileModelReader {
    /// Opens a model only when its total size is within `max_model_bytes`.
    /// Each subsequent range read is independently capped by `max_read_bytes`.
    pub fn open(
        path: &Path,
        max_model_bytes: u64,
        max_read_bytes: usize,
    ) -> Result<Self, InferenceError> {
        if max_read_bytes == 0 {
            return Err(InferenceError::InvalidModel(
                "max_read_bytes must be greater than zero".into(),
            ));
        }
        let file = File::open(path)?;
        let file_len = file.metadata()?.len();
        if file_len > max_model_bytes {
            return Err(InferenceError::ModelTooLarge {
                limit: max_model_bytes,
                actual: file_len,
            });
        }
        Ok(Self {
            file,
            path: path.to_path_buf(),
            file_len,
            max_read_bytes,
        })
    }

    pub fn len(&self) -> u64 {
        self.file_len
    }

    pub fn is_empty(&self) -> bool {
        self.file_len == 0
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads exactly one validated byte range. The caller controls the chunk
    /// size; no read can exceed the configured per-call memory budget.
    pub fn read_range(
        &mut self,
        offset: u64,
        length: usize,
    ) -> Result<Vec<u8>, InferenceError> {
        if length > self.max_read_bytes {
            return Err(InferenceError::InvalidModel(format!(
                "requested range of {length} bytes exceeds read limit {}",
                self.max_read_bytes
            )));
        }
        let length_u64 = u64::try_from(length).map_err(|_| {
            InferenceError::InvalidModel("requested range length is not addressable".into())
        })?;
        let end = offset.checked_add(length_u64).ok_or_else(|| {
            InferenceError::InvalidModel("requested model range overflows".into())
        })?;
        if end > self.file_len {
            return Err(InferenceError::InvalidModel(format!(
                "requested model range ends at {end}, file length is {}",
                self.file_len
            )));
        }

        self.file.seek(SeekFrom::Start(offset))?;
        let mut bytes = vec![0; length];
        self.file.read_exact(&mut bytes)?;
        Ok(bytes)
    }
}
