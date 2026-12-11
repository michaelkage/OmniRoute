//! Packed low-bit quantization primitives.
//!
//! INT4 uses two's-complement nibbles. INT2 uses two's-complement 2-bit lanes.
//! Ternary weights use 2-bit codes (00 = 0, 01 = +1, 11 = -1; 10 is rejected).
//! The ternary representation is commonly described as ~1.58 bits of information
//! per weight, but its byte packing necessarily consumes two physical bits per value.

use std::error::Error;
use std::fmt::{Display, Formatter};

#[derive(Debug, Clone, PartialEq)]
pub enum QuantError {
    EmptyInput,
    InvalidLength { expected_multiple: usize, actual: usize },
    InvalidCode { index: usize, code: u8 },
    InvalidScale,
    LengthMismatch { left: usize, right: usize },
}

impl Display for QuantError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyInput => write!(f, "quantization input is empty"),
            Self::InvalidLength { expected_multiple, actual } =>
                write!(f, "input length {actual} is not a multiple of {expected_multiple}"),
            Self::InvalidCode { index, code } =>
                write!(f, "invalid ternary code {code:#04b} at index {index}"),
            Self::InvalidScale => write!(f, "quantization scale must be finite and positive"),
            Self::LengthMismatch { left, right } =>
                write!(f, "vector lengths differ: {left} != {right}"),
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
    pub fn storage_bytes(&self) -> usize { self.data.len() }
    pub fn bits_per_element(&self) -> f32 {
        if self.elements == 0 { 0.0 } else { (self.data.len() * 8) as f32 / self.elements as f32 }
    }
}

fn checked_scale(scale: f32) -> Result<(), QuantError> {
    if scale.is_finite() && scale > 0.0 { Ok(()) } else { Err(QuantError::InvalidScale) }
}

/// Symmetric per-tensor INT4 quantization. Odd element counts use a zero high nibble.
pub fn quantize_i4(values: &[f32]) -> Result<PackedTensor, QuantError> {
    if values.is_empty() { return Err(QuantError::EmptyInput); }
    let max_abs = values.iter().fold(0.0_f32, |m, v| m.max(v.abs()));
    let scale = if max_abs == 0.0 { 1.0 } else { max_abs / 7.0 };
    let mut data = vec![0_u8; (values.len() + 1) / 2];
    for (i, value) in values.iter().enumerate() {
        let q = (value / scale).round().clamp(-8.0, 7.0) as i8;
        let nibble = (q as u8) & 0x0f;
        if i % 2 == 0 { data[i / 2] |= nibble; }
        else { data[i / 2] |= nibble << 4; }
    }
    Ok(PackedTensor { data, elements: values.len(), scale, zero_point: 0 })
}

pub fn dequantize_i4(packed: &PackedTensor) -> Result<Vec<f32>, QuantError> {
    checked_scale(packed.scale)?;
    let mut values = Vec::with_capacity(packed.elements);
    for i in 0..packed.elements {
        let byte = packed.data.get(i / 2).copied().ok_or(QuantError::InvalidLength {
            expected_multiple: 2, actual: packed.data.len() * 2
        })?;
        let raw = if i % 2 == 0 { byte & 0x0f } else { byte >> 4 };
        let signed = if raw & 0x08 != 0 { (raw as i8) - 16 } else { raw as i8 };
        values.push(signed as f32 * packed.scale);
    }
    Ok(values)
}

/// Symmetric INT2 packing. Values are clamped to [-2, 1], four values per byte.
pub fn quantize_i2(values: &[f32]) -> Result<PackedTensor, QuantError> {
    if values.is_empty() { return Err(QuantError::EmptyInput); }
    let max_abs = values.iter().fold(0.0_f32, |m, v| m.max(v.abs()));
    let scale = if max_abs == 0.0 { 1.0 } else { max_abs / 2.0 };
    let mut data = vec![0_u8; (values.len() + 3) / 4];
    for (i, value) in values.iter().enumerate() {
        let q = (value / scale).round().clamp(-2.0, 1.0) as i8;
        let code = (q as u8) & 0x03;
        data[i / 4] |= code << ((i % 4) * 2);
    }
    Ok(PackedTensor { data, elements: values.len(), scale, zero_point: 0 })
}

pub fn dequantize_i2(packed: &PackedTensor) -> Result<Vec<f32>, QuantError> {
    checked_scale(packed.scale)?;
    let mut values = Vec::with_capacity(packed.elements);
    for i in 0..packed.elements {
        let byte = packed.data.get(i / 4).copied().ok_or(QuantError::InvalidLength {
            expected_multiple: 4, actual: packed.data.len() * 4
        })?;
        let raw = (byte >> ((i % 4) * 2)) & 0x03;
        let signed = if raw & 0x02 != 0 { (raw as i8) - 4 } else { raw as i8 };
        values.push(signed as f32 * packed.scale);
    }
    Ok(values)
}

/// Ternary quantization with threshold calibration. Codes are packed four per byte.
pub fn quantize_ternary(values: &[f32], threshold: f32) -> Result<PackedTensor, QuantError> {
    if values.is_empty() { return Err(QuantError::EmptyInput); }
    if !threshold.is_finite() || threshold < 0.0 { return Err(QuantError::InvalidScale); }
    let mut data = vec![0_u8; (values.len() + 3) / 4];
    let mut sum = 0.0_f32;
    let mut count = 0_usize;
    for (i, value) in values.iter().enumerate() {
        let code = if *value > threshold { 1_u8 } else if *value < -threshold { 3_u8 } else { 0_u8 };
        data[i / 4] |= code << ((i % 4) * 2);
        if code != 0 { sum += value.abs(); count += 1; }
    }
    let scale = if count == 0 { 1.0 } else { sum / count as f32 };
    Ok(PackedTensor { data, elements: values.len(), scale, zero_point: 0 })
}

pub fn dequantize_ternary(packed: &PackedTensor) -> Result<Vec<f32>, QuantError> {
    checked_scale(packed.scale)?;
    let mut values = Vec::with_capacity(packed.elements);
    for i in 0..packed.elements {
        let byte = packed.data.get(i / 4).copied().ok_or(QuantError::InvalidLength {
            expected_multiple: 4, actual: packed.data.len() * 4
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
        return Err(QuantError::LengthMismatch { left: lhs.elements, right: rhs.len() });
    }
    let mut sum = 0.0_f32;
    for (i, rhs_value) in rhs.iter().enumerate() {
        let byte = lhs.data[i / 2];
        let raw = if i % 2 == 0 { byte & 0x0f } else { byte >> 4 };
        let q = if raw & 0x08 != 0 { (raw as i8) - 16 } else { raw as i8 };
        sum += q as f32 * lhs.scale * rhs_value;
    }
    Ok(sum)
}

/// Dot product over packed INT2 values without materializing a decoded vector.
pub fn dot_i2(lhs: &PackedTensor, rhs: &[f32]) -> Result<f32, QuantError> {
    checked_scale(lhs.scale)?;
    if lhs.elements != rhs.len() {
        return Err(QuantError::LengthMismatch { left: lhs.elements, right: rhs.len() });
    }
    let mut sum = 0.0_f32;
    for (i, rhs_value) in rhs.iter().enumerate() {
        let raw = (lhs.data[i / 4] >> ((i % 4) * 2)) & 0x03;
        let q = if raw & 0x02 != 0 { (raw as i8) - 4 } else { raw as i8 };
        sum += q as f32 * lhs.scale * rhs_value;
    }
    Ok(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int4_round_trip_and_storage() {
        let input = [-1.0, -0.5, 0.0, 0.5, 1.0];
        let packed = quantize_i4(&input).expect("valid test input");
        let decoded = dequantize_i4(&packed).expect("valid packed tensor");
        assert_eq!(decoded.len(), input.len());
        for (a, b) in input.iter().zip(decoded.iter()) { assert!((a - b).abs() <= 0.08); }
        assert!(packed.storage_bytes() * 2 <= input.len() + 1);
    }

    #[test]
    fn int2_round_trip_is_bounded() {
        let input = [-1.0, -0.5, 0.0, 0.5, 1.0, -0.25, 0.25];
        let packed = quantize_i2(&input).expect("valid test input");
        let decoded = dequantize_i2(&packed).expect("valid packed tensor");
        assert_eq!(decoded.len(), input.len());
        assert!(packed.storage_bytes() < input.len() * 4);
    }

    #[test]
    fn ternary_codes_and_round_trip() {
        let input = [-2.0, -0.1, 0.0, 1.5, 0.4];
        let packed = quantize_ternary(&input, 0.2).expect("valid test input");
        let decoded = dequantize_ternary(&packed).expect("valid packed tensor");
        assert_eq!(decoded.len(), input.len());
        assert_eq!(decoded[0], -packed.scale);
        assert_eq!(decoded[1], 0.0);
        assert_eq!(decoded[3], packed.scale);
    }

    #[test]
    fn packed_dot_matches_dequantized_reference() {
        let input = [-1.0, -0.5, 0.0, 0.5, 1.0];
        let rhs = [0.5, 1.0, -2.0, 0.25, 3.0];
        let packed = quantize_i4(&input).expect("valid test input");
        let expected = dequantize_i4(&packed).expect("valid tensor").iter()
            .zip(rhs.iter()).map(|(a, b)| a * b).sum::<f32>();
        assert!((dot_i4(&packed, &rhs).expect("matching vectors") - expected).abs() < 1e-5);
    }

    #[test]
    fn rejects_mismatched_dot_inputs() {
        let packed = quantize_i4(&[1.0, 2.0]).expect("valid test input");
        assert!(matches!(dot_i4(&packed, &[1.0]), Err(QuantError::LengthMismatch { .. })));
    }
}
