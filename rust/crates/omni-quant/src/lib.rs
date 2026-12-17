//! Packed low-bit quantization primitives.
//!
//! INT4 uses two's-complement nibbles. INT2 uses signed ternary lanes (0, +1, -1).
//! Ternary weights use 2-bit codes (00 = 0, 01 = +1, 11 = -1; 10 is rejected).
//! The ternary representation is commonly described as ~1.58 bits of information
//! per weight, but its byte packing necessarily consumes two physical bits per value.

use std::error::Error;
use std::fmt::{Display, Formatter};

#[derive(Debug, Clone, PartialEq)]
pub enum QuantError {
    EmptyInput,
    InvalidLength {
        expected_multiple: usize,
        actual: usize,
    },
    InvalidCode {
        index: usize,
        code: u8,
    },
    InvalidScale,
    NonFiniteValue {
        index: usize,
    },
    ArithmeticOverflow,
    LengthMismatch {
        left: usize,
        right: usize,
    },
}

impl Display for QuantError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyInput => write!(f, "quantization input is empty"),
            Self::InvalidLength {
                expected_multiple,
                actual,
            } => write!(
                f,
                "input length {actual} is not a multiple of {expected_multiple}"
            ),
            Self::InvalidCode { index, code } => {
                write!(f, "invalid ternary code {code:#04b} at index {index}")
            }
            Self::InvalidScale => write!(f, "quantization scale must be finite and positive"),
            Self::NonFiniteValue { index } => write!(f, "non-finite value at index {index}"),
            Self::ArithmeticOverflow => {
                write!(f, "quantized arithmetic result exceeds finite f32 range")
            }
            Self::LengthMismatch { left, right } => {
                write!(f, "vector lengths differ: {left} != {right}")
            }
        }
    }
}

impl Error for QuantError {}

#[derive(Debug, Clone, PartialEq)]
pub struct PackedTensor {
    pub data: Vec<u8>,
    pub elements: usize,
    pub scale: f32,
    pub zero_point: i8,
}

impl PackedTensor {
    pub fn storage_bytes(&self) -> usize {
        self.data.len()
    }
    pub fn bits_per_element(&self) -> f32 {
        if self.elements == 0 {
            0.0
        } else {
            self.data.len().saturating_mul(8) as f32 / self.elements as f32
        }
    }
}

fn validate_values(values: &[f32]) -> Result<(), QuantError> {
    if let Some(index) = values.iter().position(|value| !value.is_finite()) {
        return Err(QuantError::NonFiniteValue { index });
    }
    Ok(())
}

fn checked_scale(scale: f32) -> Result<(), QuantError> {
    if scale.is_finite() && scale > 0.0 {
        Ok(())
    } else {
        Err(QuantError::InvalidScale)
    }
}

/// Symmetric per-tensor INT4 quantization. Odd element counts use a zero high nibble.
pub fn quantize_i4(values: &[f32]) -> Result<PackedTensor, QuantError> {
    if values.is_empty() {
        return Err(QuantError::EmptyInput);
    }
    validate_values(values)?;
    let max_abs = values.iter().fold(0.0_f32, |m, v| m.max(v.abs()));
    let scale = if max_abs == 0.0 {
        1.0
    } else {
        (max_abs / 7.0).max(f32::MIN_POSITIVE)
    };
    let mut data = vec![0_u8; values.len().div_ceil(2)];
    for (i, value) in values.iter().enumerate() {
        let q = (value / scale).round().clamp(-8.0, 7.0) as i8;
        let nibble = (q as u8) & 0x0f;
        if i % 2 == 0 {
            data[i / 2] |= nibble;
        } else {
            data[i / 2] |= nibble << 4;
        }
    }
    Ok(PackedTensor {
        data,
        elements: values.len(),
        scale,
        zero_point: 0,
    })
}

pub fn dequantize_i4(packed: &PackedTensor) -> Result<Vec<f32>, QuantError> {
    checked_scale(packed.scale)?;
    let mut values = Vec::with_capacity(packed.elements);
    for i in 0..packed.elements {
        let byte = packed
            .data
            .get(i / 2)
            .copied()
            .ok_or(QuantError::InvalidLength {
                expected_multiple: 2,
                actual: packed.data.len() * 2,
            })?;
        let raw = if i % 2 == 0 { byte & 0x0f } else { byte >> 4 };
        let signed = if raw & 0x08 != 0 {
            (raw as i8) - 16
        } else {
            raw as i8
        };
        values.push(signed as f32 * packed.scale);
    }
    Ok(values)
}

/// Symmetric signed INT2 packing. Values map to {-1, 0, +1}; four values per byte.
pub fn quantize_i2(values: &[f32]) -> Result<PackedTensor, QuantError> {
    if values.is_empty() {
        return Err(QuantError::EmptyInput);
    }
    validate_values(values)?;
    let max_abs = values.iter().fold(0.0_f32, |m, v| m.max(v.abs()));
    let scale = if max_abs == 0.0 { 1.0 } else { max_abs };
    let mut data = vec![0_u8; values.len().div_ceil(4)];
    for (i, value) in values.iter().enumerate() {
        let q = (value / scale).round().clamp(-1.0, 1.0) as i8;
        let code = (q as u8) & 0x03;
        data[i / 4] |= code << ((i % 4) * 2);
    }
    Ok(PackedTensor {
        data,
        elements: values.len(),
        scale,
        zero_point: 0,
    })
}

pub fn dequantize_i2(packed: &PackedTensor) -> Result<Vec<f32>, QuantError> {
    checked_scale(packed.scale)?;
    let mut values = Vec::with_capacity(packed.elements);
    for i in 0..packed.elements {
        let byte = packed
            .data
            .get(i / 4)
            .copied()
            .ok_or(QuantError::InvalidLength {
                expected_multiple: 4,
                actual: packed.data.len() * 4,
            })?;
        let raw = (byte >> ((i % 4) * 2)) & 0x03;
        let signed = match raw {
            0 => 0,
            1 => 1,
            3 => -1,
            _ => {
                return Err(QuantError::InvalidCode {
                    index: i,
                    code: raw,
                })
            }
        };
        values.push(signed as f32 * packed.scale);
    }
    Ok(values)
}

/// Ternary quantization with threshold calibration. Codes are packed four per byte.
pub fn quantize_ternary(values: &[f32], threshold: f32) -> Result<PackedTensor, QuantError> {
    if values.is_empty() {
        return Err(QuantError::EmptyInput);
    }
    validate_values(values)?;
    if !threshold.is_finite() || threshold < 0.0 {
        return Err(QuantError::InvalidScale);
    }
    let mut data = vec![0_u8; values.len().div_ceil(4)];
    let mut sum = 0.0_f64;
    let mut count = 0_usize;
    for (i, value) in values.iter().enumerate() {
        let code = if *value > threshold {
            1_u8
        } else if *value < -threshold {
            3_u8
        } else {
            0_u8
        };
        data[i / 4] |= code << ((i % 4) * 2);
        if code != 0 {
            sum += f64::from(value.abs());
            count += 1;
        }
    }
    let scale = if count == 0 {
        1.0
    } else {
        (sum / count as f64) as f32
    };
    Ok(PackedTensor {
        data,
        elements: values.len(),
        scale,
        zero_point: 0,
    })
}

pub fn dequantize_ternary(packed: &PackedTensor) -> Result<Vec<f32>, QuantError> {
    checked_scale(packed.scale)?;
    let mut values = Vec::with_capacity(packed.elements);
    for i in 0..packed.elements {
        let byte = packed
            .data
            .get(i / 4)
            .copied()
            .ok_or(QuantError::InvalidLength {
                expected_multiple: 4,
                actual: packed.data.len() * 4,
            })?;
        let code = (byte >> ((i % 4) * 2)) & 0x03;
        let value = match code {
            0 => 0.0,
            1 => packed.scale,
            3 => -packed.scale,
            _ => return Err(QuantError::InvalidCode { index: i, code }),
        };
        values.push(value);
    }
    Ok(values)
}

/// Dot product over packed INT4 values without materializing a decoded vector.
pub fn dot_i4(lhs: &PackedTensor, rhs: &[f32]) -> Result<f32, QuantError> {
    checked_scale(lhs.scale)?;
    if lhs.elements != rhs.len() {
        return Err(QuantError::LengthMismatch {
            left: lhs.elements,
            right: rhs.len(),
        });
    }
    validate_values(rhs)?;
    if lhs.data.len() < lhs.elements.div_ceil(2) {
        return Err(QuantError::InvalidLength {
            expected_multiple: 2,
            actual: lhs.data.len() * 2,
        });
    }
    let mut sum = 0.0_f64;
    for (i, rhs_value) in rhs.iter().enumerate() {
        let byte = lhs.data[i / 2];
        let raw = if i % 2 == 0 { byte & 0x0f } else { byte >> 4 };
        let q = if raw & 0x08 != 0 {
            (raw as i8) - 16
        } else {
            raw as i8
        };
        sum += f64::from(q) * f64::from(lhs.scale) * f64::from(*rhs_value);
    }
    if !sum.is_finite() || sum.abs() > f64::from(f32::MAX) {
        return Err(QuantError::ArithmeticOverflow);
    }
    Ok(sum as f32)
}

/// Dot product over packed INT2 values without materializing a decoded vector.
pub fn dot_i2(lhs: &PackedTensor, rhs: &[f32]) -> Result<f32, QuantError> {
    checked_scale(lhs.scale)?;
    if lhs.elements != rhs.len() {
        return Err(QuantError::LengthMismatch {
            left: lhs.elements,
            right: rhs.len(),
        });
    }
    validate_values(rhs)?;
    if lhs.data.len() < lhs.elements.div_ceil(4) {
        return Err(QuantError::InvalidLength {
            expected_multiple: 4,
            actual: lhs.data.len() * 4,
        });
    }
    let mut sum = 0.0_f64;
    for (i, rhs_value) in rhs.iter().enumerate() {
        let raw = (lhs.data[i / 4] >> ((i % 4) * 2)) & 0x03;
        let q = match raw {
            0 => 0,
            1 => 1,
            3 => -1,
            _ => {
                return Err(QuantError::InvalidCode {
                    index: i,
                    code: raw,
                })
            }
        };
        sum += f64::from(q) * f64::from(lhs.scale) * f64::from(*rhs_value);
    }
    if !sum.is_finite() || sum.abs() > f64::from(f32::MAX) {
        return Err(QuantError::ArithmeticOverflow);
    }
    Ok(sum as f32)
}
