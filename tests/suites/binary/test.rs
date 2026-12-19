//! Fixed-width conversions through the element API.

#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_binary::{
    ByteOrder, ElementType, Error, Numeric, f16round, from_int64, fround, to_int32, to_int64,
    to_integer_saturating, to_uint8_clamp, to_uint16, to_uint32,
};

const ELEMENTS: [ElementType; 12] = [
    ElementType::Int8,
    ElementType::Uint8,
    ElementType::Uint8Clamped,
    ElementType::Int16,
    ElementType::Uint16,
    ElementType::Int32,
    ElementType::Uint32,
    ElementType::Float16,
    ElementType::Float32,
    ElementType::Float64,
    ElementType::BigInt64,
    ElementType::BigUint64,
];

fn half(bits: u16) -> f64 {
    let Numeric::Number(value) = ElementType::Float16
        .get(&bits.to_le_bytes(), ByteOrder::Little)
        .unwrap()
    else {
        panic!("float returned BigInt");
    };
    value
}

/// Every binary16 value survives a read and write, including signed zero.
/// All NaNs share one binary64 value and one binary16 encoding.
#[test]
fn half_encodings() {
    for bits in 0..=u16::MAX {
        let value = half(bits);
        let mut bytes = [0; 2];
        ElementType::Float16
            .set(&mut bytes, ByteOrder::Big, Numeric::Number(value))
            .unwrap();
        if (bits & 0x7fff) > 0x7c00 {
            assert_eq!(value.to_bits(), 0x7ff8_0000_0000_0000);
            assert_eq!(bytes, [0x7e, 0]);
        } else {
            assert_eq!(bytes, bits.to_be_bytes());
        }
    }
    assert_eq!(half(1), 2.0_f64.powi(-24));
    assert_eq!(half(0x400), 2.0_f64.powi(-14));
    assert_eq!(half(0x7bff), 65_504.0);
    assert_eq!(half(0xfc00), f64::NEG_INFINITY);
}

/// Ties round to even at every magnitude including underflow and overflow.
/// Adjacent binary64 values on either side of the tie must never double-round.
#[test]
fn half_rounding_boundaries() {
    for bits in 0..0x7c00 {
        let low = half(bits);
        let high = half(bits + 1);
        let tie = if high.is_infinite() {
            65_520.0
        } else {
            (low + high) / 2.0
        };
        let even = if bits & 1 == 0 { low } else { high };
        for (input, expected) in [(tie.next_down(), low), (tie, even), (tie.next_up(), high)] {
            assert_eq!(f16round(input).to_bits(), expected.to_bits());
            assert_eq!(f16round(-input).to_bits(), (-expected).to_bits());
        }
    }
}

/// The host's IEEE conversions and modular truncations agree across a
/// reproducible sample of binary64 encodings and signed 64-bit integers.
#[test]
fn native_conversions() {
    let mut bits = 0x5f65_abc2_d4d5_ab12_u64;
    for _ in 0..65_536 {
        bits ^= bits << 13;
        bits ^= bits >> 7;
        bits ^= bits << 17;
        let value = f64::from_bits(bits);
        if !value.is_nan() {
            assert_eq!(fround(value).to_bits(), f64::from(value as f32).to_bits());
        }
        assert_eq!(from_int64(bits.cast_signed()), bits.cast_signed() as f64);
        let integer = (value % 18_446_744_073_709_551_616.0) as i128;
        assert_eq!(to_int64(value), integer as i64);
        assert_eq!(to_int32(value), integer as i32);
        assert_eq!(to_uint32(value), integer as u32);
        assert_eq!(to_uint16(value), integer as u16);
        assert_eq!(to_integer_saturating(value), value as i64);
    }
}

/// Saturated indices and modular integers diverge at the exact signed
/// boundary. NaN and signed zeros are zero in both conversions.
#[test]
fn integer_boundaries() {
    let bound = 2.0_f64.powi(63);
    for input in [
        bound.next_down(),
        bound,
        bound.next_up(),
        0.0,
        1.9,
        f64::NAN,
        f64::INFINITY,
    ] {
        for value in [input, -input] {
            assert_eq!(to_integer_saturating(value), value as i64);
        }
    }
    assert_eq!(to_int64(bound), i64::MIN);
    assert_eq!(to_uint16(-65_537.5), u16::MAX);
}

/// Clamped conversion saturates and uses ties-to-even throughout the range.
#[test]
fn clamped_conversion() {
    for low in 0..u8::MAX {
        let tie = f64::from(low) + 0.5;
        assert_eq!(to_uint8_clamp(tie.next_down()), low);
        assert_eq!(to_uint8_clamp(tie), low + (low & 1));
        assert_eq!(to_uint8_clamp(tie.next_up()), low + 1);
    }
    assert_eq!(to_uint8_clamp(f64::NAN), 0);
    assert_eq!(to_uint8_clamp(f64::NEG_INFINITY), 0);
    assert_eq!(to_uint8_clamp(f64::INFINITY), 255);
}

/// Integer writes truncate, keep low bits, and honor the requested byte order.
/// Reading the same bits signed or unsigned changes their numeric value.
#[test]
fn signed_views_and_endianness() {
    let mut bytes = [0; 2];
    ElementType::Int16
        .set(&mut bytes, ByteOrder::Big, Numeric::Number(-65_793.75))
        .unwrap();
    assert_eq!(bytes, [0xfe, 0xff]);
    assert_eq!(
        ElementType::Uint16.get(&bytes, ByteOrder::Little),
        Ok(Numeric::Number(65_534.0))
    );
    let mut bytes = [0; 8];
    ElementType::BigUint64
        .set(&mut bytes, ByteOrder::Little, Numeric::BigInt64(i64::MIN))
        .unwrap();
    assert_eq!(
        ElementType::BigInt64.get(&bytes, ByteOrder::Big),
        Ok(Numeric::BigInt64(128))
    );
    assert_eq!(
        ElementType::BigUint64.get(&bytes, ByteOrder::Little),
        Ok(Numeric::BigUint64(1 << 63))
    );
}

/// A malformed view takes precedence over a type mismatch. Failed writes
/// leave the bytes intact and expose only the cause. An exact retry succeeds.
#[test]
fn failures_are_atomic() {
    for element in ELEMENTS {
        let (valid, invalid) = if element == ElementType::BigUint64 {
            (Numeric::BigUint64(u64::MAX), Numeric::Number(1.0))
        } else if element.is_bigint() {
            (Numeric::BigInt64(-1), Numeric::Number(1.0))
        } else {
            (Numeric::Number(1.0), Numeric::BigInt64(1))
        };
        let mut bytes = [0xa5; 9];
        let size = element.size();
        for len in [0, size - 1, size + 1] {
            assert_eq!(
                element.get(&bytes[..len], ByteOrder::Big),
                Err(Error::InvalidSize)
            );
            assert_eq!(
                element.set(&mut bytes[..len], ByteOrder::Big, valid),
                Err(Error::InvalidSize)
            );
        }
        let error = element
            .set(&mut bytes, ByteOrder::Big, invalid)
            .unwrap_err();
        assert_eq!(error, Error::InvalidSize);
        assert_eq!(error.to_string(), "invalid ArrayBuffer element size");
        assert!(std::error::Error::source(&error).is_none());
        let error = element
            .set(&mut bytes[..size], ByteOrder::Big, invalid)
            .unwrap_err();
        assert_eq!(error, Error::TypeMismatch);
        assert_eq!(error.to_string(), "cannot mix Number and BigInt elements");
        assert!(std::error::Error::source(&error).is_none());
        assert_eq!(bytes, [0xa5; 9]);

        element
            .set(&mut bytes[..size], ByteOrder::Big, valid)
            .unwrap();
        assert_eq!(element.get(&bytes[..size], ByteOrder::Big), Ok(valid));
        assert!(bytes[size..].iter().all(|&byte| byte == 0xa5));
    }
}

/// A floating-point view must hide NaN payloads in either direction while
/// preserving the sign bit of negative zero.
#[test]
fn float64_payloads() {
    for (raw, expected) in [
        (0xfff0_0000_0000_0001_u64, 0x7ff8_0000_0000_0000_u64),
        (0x7ff8_1234_5678_9abc, 0x7ff8_0000_0000_0000),
        (1 << 63, 1 << 63),
    ] {
        let mut bytes = raw.to_le_bytes();
        let Numeric::Number(value) = ElementType::Float64.get(&bytes, ByteOrder::Little).unwrap()
        else {
            panic!("expected Number");
        };
        assert_eq!(value.to_bits(), expected);
        ElementType::Float64
            .set(
                &mut bytes,
                ByteOrder::Big,
                Numeric::Number(f64::from_bits(raw)),
            )
            .unwrap();
        assert_eq!(bytes, expected.to_be_bytes());
    }
}

/// Each input slot accepts the coercion prescribed by its element tag.
#[test]
fn coercion_slots() {
    for element in ELEMENTS {
        let mut raw = element.zero();
        let expected = match raw.input() {
            jillclimb_binary::Input::Number(slot) => {
                assert!(!element.is_bigint());
                slot.set(7.0);
                Numeric::Number(7.0)
            }
            jillclimb_binary::Input::BigInt(slot) => {
                assert!(element.is_bigint());
                slot.set(u64::MAX);
                if element == ElementType::BigInt64 {
                    Numeric::BigInt64(-1)
                } else {
                    Numeric::BigUint64(u64::MAX)
                }
            }
        };
        assert_eq!(raw.bytes().len(), element.size());
        assert_eq!(raw.decode(ByteOrder::Little), expected);
        raw.reorder(ByteOrder::Big);
        assert_eq!(raw.decode(ByteOrder::Big), expected);
    }
}
