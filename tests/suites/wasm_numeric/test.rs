//! Compare portable Wasm conversions with the host's IEEE arithmetic.
#![forbid(unsafe_code)]
#![cfg(test)]

use willclimb_numeric::numeric;
use willclimb_opcode::{self as op, Opcode};
use willclimb_value::{Reference, Trap, Value};

const VECTOR_BYTES: usize = size_of::<u128>();

fn unary(op: Opcode, x: Value) -> Value {
    try_unary(op, x).unwrap()
}

fn try_unary(op: Opcode, x: Value) -> Result<Value, Trap> {
    let mut arg = Some(x);
    numeric(op, || arg.take().ok_or(Trap::InvalidState))
}

/// Converting a signed or unsigned integer near a binary32 midpoint must
/// not double-round through binary64. Test both sides and both tie parities.
#[test]
fn wide_integer_midpoints() {
    const FRACTION: u32 = f32::MANTISSA_DIGITS - 1;
    const SIGN_BIT: u32 = u64::BITS - 1;
    for exponent in f64::MANTISSA_DIGITS..=SIGN_BIT {
        let spacing = 1_u64 << (exponent - FRACTION);
        for offset in [0, 1, (1 << FRACTION) - 2, (1 << FRACTION) - 1] {
            let tie = (1 << exponent) + spacing * offset + spacing / 2;
            for bits in [tie - 1, tie, tie + 1] {
                let value = Value::I64(bits.cast_signed());
                assert_eq!(
                    unary(op::F32_CONVERT_I64_U, value),
                    Value::F32((bits as f32).to_bits())
                );
                if exponent < SIGN_BIT {
                    let input = -bits.cast_signed();
                    assert_eq!(
                        unary(op::F32_CONVERT_I64_S, Value::I64(input)),
                        Value::F32((input as f32).to_bits())
                    );
                }
            }
        }
    }
}

/// Integer conversions, round-to-even and square root agree with native
/// arithmetic over a reproducible sample, including tiny and large exponents.
#[test]
fn ieee_oracle() {
    const SEED: u64 = 0xa4b7_cdd1_185a_5572;
    const SAMPLES: usize = 100_000;
    const XORSHIFT64: [u32; 3] = [13, 7, 17];
    let [left, right, last] = XORSHIFT64;
    let mut bits = SEED;
    for _ in 0..SAMPLES {
        bits ^= bits << left;
        bits ^= bits >> right;
        bits ^= bits << last;
        let signed = bits.cast_signed();
        let value = Value::I64(signed);
        assert_eq!(
            unary(op::F32_CONVERT_I64_S, value),
            Value::F32((signed as f32).to_bits())
        );
        assert_eq!(
            unary(op::F32_CONVERT_I64_U, value),
            Value::F32((bits as f32).to_bits())
        );
        assert_eq!(
            unary(op::F64_CONVERT_I64_S, value),
            Value::F64((signed as f64).to_bits())
        );
        assert_eq!(
            unary(op::F64_CONVERT_I64_U, value),
            Value::F64((bits as f64).to_bits())
        );
        let x = f64::from_bits(bits);
        assert_eq!(
            unary(op::I64_TRUNC_SAT_F64_S, Value::F64(bits)),
            Value::I64(x as i64)
        );
        assert_eq!(
            unary(op::I64_TRUNC_SAT_F64_U, Value::F64(bits)),
            Value::I64((x as u64).cast_signed())
        );
        if x.is_finite() {
            assert_eq!(
                unary(op::F64_NEAREST, Value::F64(bits)),
                Value::F64(x.round_ties_even().to_bits())
            );
        }
        let y = f32::from_bits(bits as u32).abs();
        if !y.is_nan() {
            assert_eq!(
                unary(op::F32_SQRT, Value::F32(y.to_bits())),
                Value::F32(y.sqrt().to_bits())
            );
        }
    }
}

/// Every trapping truncation has a saturating counterpart with the same
/// operand width and result type but a different NaN and overflow policy.
#[test]
fn truncation_policies() {
    let signed32 = (Value::I32(i32::MIN), Value::I32(i32::MAX), Value::I32(0));
    let unsigned32 = (Value::I32(0), Value::I32(-1), Value::I32(0));
    let signed64 = (Value::I64(i64::MIN), Value::I64(i64::MAX), Value::I64(0));
    let unsigned64 = (Value::I64(0), Value::I64(-1), Value::I64(0));
    for (single, double, (min, max, zero)) in [
        (
            (op::I32_TRUNC_F32_S, op::I32_TRUNC_SAT_F32_S),
            (op::I32_TRUNC_F64_S, op::I32_TRUNC_SAT_F64_S),
            signed32,
        ),
        (
            (op::I32_TRUNC_F32_U, op::I32_TRUNC_SAT_F32_U),
            (op::I32_TRUNC_F64_U, op::I32_TRUNC_SAT_F64_U),
            unsigned32,
        ),
        (
            (op::I64_TRUNC_F32_S, op::I64_TRUNC_SAT_F32_S),
            (op::I64_TRUNC_F64_S, op::I64_TRUNC_SAT_F64_S),
            signed64,
        ),
        (
            (op::I64_TRUNC_F32_U, op::I64_TRUNC_SAT_F32_U),
            (op::I64_TRUNC_F64_U, op::I64_TRUNC_SAT_F64_U),
            unsigned64,
        ),
    ] {
        for (x, trap, expected) in [
            (f32::NAN, Trap::InvalidConversion, zero),
            (f32::NEG_INFINITY, Trap::IntegerOverflow, min),
            (f32::INFINITY, Trap::IntegerOverflow, max),
        ] {
            for ((trapping, saturating), arg) in [
                (single, Value::F32(x.to_bits())),
                (double, Value::F64(f64::from(x).to_bits())),
            ] {
                assert_eq!(try_unary(trapping, arg), Err(trap));
                assert_eq!(unary(saturating, arg), expected);
            }
        }
    }
}

/// Reserved SIMD subcodes must not reach numeric dispatch or alias an
/// assigned instruction when decoding a wide subcode.
#[test]
fn invalid_simd_subcodes() {
    const RESERVED: &[u32] = &[0x9a, 0xa2, 0xaf, 0xb0, 0xb2, 0xb3, 0xbb, 0xe2, 0xee];
    for &subcode in RESERVED {
        assert_eq!(op::prefixed(op::SIMD, subcode), None, "{subcode:x}");
    }
    for subcode in [u32::from(u16::MAX) + 1, u32::MAX] {
        assert_eq!(op::prefixed(op::SIMD, subcode), None, "{subcode:x}");
    }
}

/// Invalid numeric dispatch and immediates must fail without indexing
/// beyond the lane count, even if an internal dispatch invariant breaks.
#[test]
fn invalid_instructions() {
    const BAD_SHUFFLE: [u8; VECTOR_BYTES] = [2 * VECTOR_BYTES as u8; VECTOR_BYTES];
    let vector = Value::V128([0; VECTOR_BYTES]);
    let pop = || Ok(vector);
    for op in [op::UNREACHABLE, op::V128_LOAD8_LANE, op::I32_ATOMIC_LOAD] {
        assert_eq!(numeric(op, pop), Err(Trap::InvalidState), "{op:?}");
    }
    assert_eq!(
        willclimb_numeric::shuffle(BAD_SHUFFLE, pop),
        Err(Trap::InvalidState)
    );
    for opcode in [
        op::I8X16_EXTRACT_LANE_S,
        op::I8X16_REPLACE_LANE,
        op::I8X16_SHUFFLE,
    ] {
        assert_eq!(
            numeric(opcode, || panic!("unexpected operand pop")),
            Err(Trap::InvalidState)
        );
    }
}

/// Each lane is bounded by its own width, even when it would fit a narrower
/// vector shape. Replacement must touch exactly the selected bytes.
#[test]
fn simd_lane_bounds() {
    let cases = [
        (
            op::I8X16_REPLACE_LANE,
            op::I8X16_EXTRACT_LANE_S,
            Value::I32(-1),
            size_of::<i8>(),
        ),
        (
            op::I16X8_REPLACE_LANE,
            op::I16X8_EXTRACT_LANE_S,
            Value::I32(-1),
            size_of::<i16>(),
        ),
        (
            op::I32X4_REPLACE_LANE,
            op::I32X4_EXTRACT_LANE,
            Value::I32(-1),
            size_of::<i32>(),
        ),
        (
            op::I64X2_REPLACE_LANE,
            op::I64X2_EXTRACT_LANE,
            Value::I64(-1),
            size_of::<i64>(),
        ),
        (
            op::F32X4_REPLACE_LANE,
            op::F32X4_EXTRACT_LANE,
            Value::F32(u32::MAX),
            size_of::<f32>(),
        ),
        (
            op::F64X2_REPLACE_LANE,
            op::F64X2_EXTRACT_LANE,
            Value::F64(u64::MAX),
            size_of::<f64>(),
        ),
    ];
    let zero = Value::V128([0; VECTOR_BYTES]);
    for (replace, extract, value, size) in cases {
        let (op::Operand::Lane(replace), op::Operand::Lane(extract)) =
            (replace.operand(), extract.operand())
        else {
            panic!("missing lane metadata");
        };
        for index in (0..=VECTOR_BYTES as u32).chain([u32::MAX]) {
            let lane = index.into();
            let mut args = [value, zero].into_iter();
            let written =
                willclimb_numeric::lane(replace, lane, || args.next().ok_or(Trap::InvalidState));
            if index >= (VECTOR_BYTES / size) as u32 {
                assert_eq!(written, Err(Trap::InvalidState));
                assert_eq!(args.len(), 2);
                assert_eq!(
                    willclimb_numeric::lane(extract, lane, || Ok(zero)),
                    Err(Trap::InvalidState)
                );
            } else {
                let start = index as usize * size;
                let mut expected = [0; VECTOR_BYTES];
                expected[start..start + size].fill(u8::MAX);
                assert_eq!(written, Ok(Value::V128(expected)));
                assert_eq!(
                    willclimb_numeric::lane(extract, lane, || Ok(Value::V128(expected))),
                    Ok(value)
                );
            }
        }
    }
}

/// Operand accessors reject every attempt to read a value of another kind.
#[test]
fn wrong_type() {
    let values = [
        Value::I32(1),
        Value::I64(2),
        Value::F32(3),
        Value::F64(4),
        Value::V128([5; VECTOR_BYTES]),
        Value::Ref(Reference::Null),
    ];
    for (i, x) in values.into_iter().enumerate() {
        let success = [
            x.i32().is_ok(),
            x.i64().is_ok(),
            x.f32().is_ok(),
            x.f64().is_ok(),
            x.v128().is_ok(),
            x.reference().is_ok(),
        ];
        for (k, result) in success.into_iter().enumerate() {
            assert_eq!(result, i == k);
        }
    }
}

/// Relaxed vector truncations choose saturation, preserving zero lanes.
/// The upstream script validates these four exports without invoking them.
#[test]
fn relaxed_truncation() {
    let mut single = [0; VECTOR_BYTES];
    let mut double = [0; VECTOR_BYTES];
    for (slot, value) in single
        .as_chunks_mut::<{ size_of::<f32>() }>()
        .0
        .iter_mut()
        .zip([f32::INFINITY, -42.5, f32::NAN, 2.75])
    {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    for (slot, value) in double
        .as_chunks_mut::<{ size_of::<f64>() }>()
        .0
        .iter_mut()
        .zip([f64::INFINITY, -42.5])
    {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    for (op, input, expected) in [
        (
            op::I32X4_RELAXED_TRUNC_F32X4_S,
            single,
            [i32::MAX, -42, 0, 2],
        ),
        (op::I32X4_RELAXED_TRUNC_F32X4_U, single, [-1, 0, 0, 2]),
        (
            op::I32X4_RELAXED_TRUNC_F64X2_S_ZERO,
            double,
            [i32::MAX, -42, 0, 0],
        ),
        (op::I32X4_RELAXED_TRUNC_F64X2_U_ZERO, double, [-1, 0, 0, 0]),
    ] {
        let actual = unary(op, Value::V128(input)).v128().unwrap();
        for (slot, value) in actual
            .as_chunks::<{ size_of::<i32>() }>()
            .0
            .iter()
            .zip(expected)
        {
            assert_eq!(*slot, value.to_le_bytes());
        }
    }
}
