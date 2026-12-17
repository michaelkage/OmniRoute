use omni_quant::{
    dequantize_i2, dequantize_i4, dequantize_ternary, dot_i2, dot_i4, quantize_i2, quantize_i4,
    quantize_ternary,
};

#[test]
fn int4_round_trip_and_memory_footprint() -> Result<(), Box<dyn std::error::Error>> {
    let input = [-1.0, -0.5, 0.0, 0.5, 1.0];
    let packed = quantize_i4(&input)?;
    let decoded = dequantize_i4(&packed)?;
    assert_eq!(decoded.len(), input.len());
    for (expected, actual) in input.iter().zip(decoded.iter()) {
        assert!((expected - actual).abs() <= 0.08);
    }
    assert!(packed.storage_bytes() < input.len() * 4);
    Ok(())
}

#[test]
fn int2_round_trip_and_packed_dot() -> Result<(), Box<dyn std::error::Error>> {
    let input = [-1.0, -0.5, 0.0, 0.5, 1.0, -0.25, 0.25];
    let rhs = [0.5, 1.0, -2.0, 0.25, 3.0, 1.0, -1.0];
    let packed = quantize_i2(&input)?;
    let decoded = dequantize_i2(&packed)?;
    assert_eq!(decoded.len(), input.len());
    assert!(packed.storage_bytes() * 4 <= input.len() * 2);
    let expected = decoded
        .iter()
        .zip(rhs.iter())
        .map(|(a, b)| a * b)
        .sum::<f32>();
    assert!((dot_i2(&packed, &rhs)? - expected).abs() < 1e-5);
    Ok(())
}

#[test]
fn ternary_round_trip_uses_two_bit_codes() -> Result<(), Box<dyn std::error::Error>> {
    let input = [-2.0, -0.1, 0.0, 1.5, 0.4];
    let packed = quantize_ternary(&input, 0.2)?;
    let decoded = dequantize_ternary(&packed)?;
    assert_eq!(decoded.len(), input.len());
    assert_eq!(decoded[0], -packed.scale);
    assert_eq!(decoded[1], 0.0);
    assert_eq!(decoded[3], packed.scale);
    assert!(packed.storage_bytes() * 4 <= input.len() * 2);
    Ok(())
}

#[test]
fn packed_int4_dot_matches_decoded_reference() -> Result<(), Box<dyn std::error::Error>> {
    let input = [-1.0, -0.5, 0.0, 0.5, 1.0];
    let rhs = [0.5, 1.0, -2.0, 0.25, 3.0];
    let packed = quantize_i4(&input)?;
    let decoded = dequantize_i4(&packed)?;
    let expected = decoded
        .iter()
        .zip(rhs.iter())
        .map(|(a, b)| a * b)
        .sum::<f32>();
    assert!((dot_i4(&packed, &rhs)? - expected).abs() < 1e-5);
    Ok(())
}

#[test]
fn quantizers_reject_non_finite_values() {
    use omni_quant::{quantize_i2, quantize_i4, quantize_ternary, QuantError};

    assert_eq!(
        quantize_i4(&[1.0, f32::NAN]),
        Err(QuantError::NonFiniteValue { index: 1 })
    );
    assert_eq!(
        quantize_i2(&[f32::INFINITY]),
        Err(QuantError::NonFiniteValue { index: 0 })
    );
    assert_eq!(
        quantize_ternary(&[1.0, f32::NEG_INFINITY], 0.1),
        Err(QuantError::NonFiniteValue { index: 1 })
    );
}

#[test]
fn packed_dot_products_reject_non_finite_inputs() -> Result<(), Box<dyn std::error::Error>> {
    use omni_quant::{dot_i2, QuantError};

    let packed = quantize_i4(&[1.0, -1.0])?;
    assert_eq!(
        dot_i4(&packed, &[1.0, f32::NAN]),
        Err(QuantError::NonFiniteValue { index: 1 })
    );

    let packed = quantize_i2(&[1.0, -1.0])?;
    assert_eq!(
        dot_i2(&packed, &[f32::INFINITY, 1.0]),
        Err(QuantError::NonFiniteValue { index: 0 })
    );
    Ok(())
}

#[test]
fn int4_handles_subnormal_values_with_a_valid_scale() -> Result<(), Box<dyn std::error::Error>> {
    let packed = quantize_i4(&[f32::from_bits(1), -f32::from_bits(1)])?;
    assert!(packed.scale.is_finite() && packed.scale > 0.0);
    assert_eq!(dequantize_i4(&packed)?.len(), 2);
    Ok(())
}

#[test]
fn packed_dot_products_report_finite_range_overflow() -> Result<(), Box<dyn std::error::Error>> {
    use omni_quant::{dot_i2, dot_i4, PackedTensor, QuantError};

    let int4 = PackedTensor {
        data: vec![0x77],
        elements: 2,
        scale: f32::MAX,
        zero_point: 0,
    };
    assert_eq!(
        dot_i4(&int4, &[2.0, 2.0]),
        Err(QuantError::ArithmeticOverflow)
    );

    let int2 = PackedTensor {
        data: vec![0x05],
        elements: 2,
        scale: f32::MAX,
        zero_point: 0,
    };
    assert_eq!(
        dot_i2(&int2, &[2.0, 2.0]),
        Err(QuantError::ArithmeticOverflow)
    );
    Ok(())
}
