//! Compare portable Wasm conversions with the host's IEEE arithmetic.
#![forbid(unsafe_code)]
#![cfg(test)]

use willclimb_numeric::numeric;
use willclimb_value::{Reference, Trap, Value};

fn unary(op: u32, x: Value) -> Value {
    let mut arg = Some(x);
    numeric(op, 0, [0; 16], || arg.take().ok_or(Trap::InvalidState)).unwrap()
}

/// Converting a signed or unsigned integer near a binary32 midpoint must
/// not double-round through binary64. Test both sides and both tie parities.
#[test]
fn wide_integer_midpoints() {
    for exponent in 53..=63 {
        let spacing = 1_u64 << (exponent - 23);
        for offset in [0, 1, (1 << 23) - 2, (1 << 23) - 1] {
            let tie = (1 << exponent) + spacing * offset + spacing / 2;
            for bits in [tie - 1, tie, tie + 1] {
                let value = Value::I64(bits.cast_signed());
                assert_eq!(unary(0xb5, value), Value::F32((bits as f32).to_bits()));
                if exponent < 63 {
                    let input = -bits.cast_signed();
                    assert_eq!(
                        unary(0xb4, Value::I64(input)),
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
    let mut bits = 0xa4b7_cdd1_185a_5572_u64;
    for _ in 0..100_000 {
        bits ^= bits << 13;
        bits ^= bits >> 7;
        bits ^= bits << 17;
        let signed = bits.cast_signed();
        let value = Value::I64(signed);
        assert_eq!(unary(0xb4, value), Value::F32((signed as f32).to_bits()));
        assert_eq!(unary(0xb5, value), Value::F32((bits as f32).to_bits()));
        assert_eq!(unary(0xb9, value), Value::F64((signed as f64).to_bits()));
        assert_eq!(unary(0xba, value), Value::F64((bits as f64).to_bits()));
        let x = f64::from_bits(bits);
        assert_eq!(unary(0xfc06, Value::F64(bits)), Value::I64(x as i64));
        assert_eq!(
            unary(0xfc07, Value::F64(bits)),
            Value::I64((x as u64).cast_signed())
        );
        if x.is_finite() {
            assert_eq!(
                unary(0x9e, Value::F64(bits)),
                Value::F64(x.round_ties_even().to_bits())
            );
        }
        let y = f32::from_bits(bits as u32).abs();
        if !y.is_nan() {
            assert_eq!(
                unary(0x91, Value::F32(y.to_bits())),
                Value::F32(y.sqrt().to_bits())
            );
        }
    }
}

/// Invalid numeric dispatch and immediates must fail without indexing
/// beyond the lane count, even if an internal dispatch invariant breaks.
#[test]
fn invalid_instructions() {
    let vector = Value::V128([0; 16]);
    for op in [
        0,
        0xfd54,
        0xfd9a,
        0xfda2,
        0xfdaf,
        0xfdb0,
        0xfdb2,
        0xfdb3,
        0xfdbb,
        0xfde2,
        0xfdee,
        u32::MAX,
    ] {
        assert_eq!(
            numeric(op, 0, [0; 16], || Ok(vector)),
            Err(Trap::InvalidState),
            "{op:x}"
        );
    }
    assert_eq!(
        numeric(0xfd0d, 0, [32; 16], || Ok(vector)),
        Err(Trap::InvalidState)
    );
    for lane in [16, u32::MAX] {
        assert_eq!(
            numeric(0xfd15, lane, [0; 16], || Ok(vector)),
            Err(Trap::InvalidState)
        );
        let mut stack = [Value::I32(0), vector].into_iter();
        assert_eq!(
            numeric(0xfd17, lane, [0; 16], || stack
                .next()
                .ok_or(Trap::InvalidState)),
            Err(Trap::InvalidState)
        );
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
        Value::V128([5; 16]),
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
    let mut single = [0; 16];
    let mut double = [0; 16];
    for (slot, value) in
        single
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip([f32::INFINITY, -42.5, f32::NAN, 2.75])
    {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    for (slot, value) in double
        .as_chunks_mut::<8>()
        .0
        .iter_mut()
        .zip([f64::INFINITY, -42.5])
    {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    for (op, input, expected) in [
        (0xfe01, single, [i32::MAX, -42, 0, 2]),
        (0xfe02, single, [-1, 0, 0, 2]),
        (0xfe03, double, [i32::MAX, -42, 0, 0]),
        (0xfe04, double, [-1, 0, 0, 0]),
    ] {
        let actual = unary(op, Value::V128(input)).v128().unwrap();
        for (slot, value) in actual.as_chunks::<4>().0.iter().zip(expected) {
            assert_eq!(*slot, value.to_le_bytes());
        }
    }
}
