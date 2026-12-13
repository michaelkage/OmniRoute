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

/// Metadata supplied by a model-format parser. Offsets are byte offsets into
/// the opened file; tensor payloads are decoded as row-major little-endian f32.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TensorDescriptor {
    pub name: String,
    pub shape: Vec<usize>,
    pub offset: u64,
}

impl FileModelReader {
    /// Opens a model only when its total size is within max_model_bytes.
    /// Each subsequent range read is independently capped by max_read_bytes.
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

    /// Reads exactly one validated byte range. No read can exceed the
    /// configured per-call memory budget.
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

    /// Resolves a named tensor descriptor into a host tensor using bounded reads.
    pub fn load_tensor(
        &mut self,
        descriptor: &TensorDescriptor,
        chunk_bytes: usize,
    ) -> Result<crate::Tensor, InferenceError> {
        if descriptor.name.trim().is_empty() {
            return Err(InferenceError::InvalidModel(
                "tensor descriptor name must not be empty".into(),
            ));
        }
        self.read_f32_tensor(
            descriptor.offset,
            descriptor.shape.clone(),
            chunk_bytes,
        )
    }

    /// Loads a row-major little-endian f32 tensor from a model file. Reads are
    /// split into bounded, four-byte-aligned chunks. The resulting tensor is
    /// materialized in host memory, so keep each tensor within the memory budget.
    pub fn read_f32_tensor(
        &mut self,
        offset: u64,
        shape: Vec<usize>,
        chunk_bytes: usize,
    ) -> Result<crate::Tensor, InferenceError> {
        if chunk_bytes < 4 {
            return Err(InferenceError::InvalidModel(
                "tensor chunk size must be at least four bytes".into(),
            ));
        }
        let elements = shape
            .iter()
            .try_fold(1_usize, |count, dimension| count.checked_mul(*dimension))
            .ok_or_else(|| InferenceError::InvalidModel("tensor dimensions overflow".into()))?;
        let total_bytes = elements
            .checked_mul(4)
            .ok_or_else(|| InferenceError::InvalidModel("tensor byte length overflow".into()))?;
        let total_u64 = u64::try_from(total_bytes)
            .map_err(|_| {
                InferenceError::InvalidModel("tensor byte length is not addressable".into())
            })?;
        let end = offset
            .checked_add(total_u64)
            .ok_or_else(|| InferenceError::InvalidModel("tensor file range overflow".into()))?;
        if end > self.file_len {
            return Err(InferenceError::InvalidModel(
                "tensor range exceeds model file length".into(),
            ));
        }

        let bounded_chunk = chunk_bytes.min(self.max_read_bytes) / 4 * 4;
        if bounded_chunk == 0 {
            return Err(InferenceError::InvalidModel(
                "configured read budget cannot hold one f32".into(),
            ));
        }
        let mut values = Vec::with_capacity(elements);
        let mut consumed = 0_usize;
        while consumed < total_bytes {
            let take = (total_bytes - consumed).min(bounded_chunk);
            let start = offset
                .checked_add(consumed as u64)
                .ok_or_else(|| {
                    InferenceError::InvalidModel("tensor chunk offset overflow".into())
                })?;
            let bytes = self.read_range(start, take)?;
            for chunk in bytes.chunks_exact(4) {
                values.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
            consumed = consumed.saturating_add(take);
        }
        crate::Tensor::new(shape, values)
    }
}
