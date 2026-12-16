//! Binary64 digit generation through the public formatting operations.
#![cfg(test)]
#![forbid(unsafe_code)]

use core::error::Error;

use jillclimb_number::{
    FormatError, MAX_RADIX_LEN, decimal, exact, exponential, radix, significand,
};

/// Exact decimal prefixes include zeros and the guard digit for rounding
/// to 100 fractional places, even at the subnormal limit.
#[test]
fn exact_digits() {
    let mut digits = [0; 122];
    let first = b"1000000000000000055511151231257827021181583404541015625";
    let prefix = exact(-0.1, &mut digits).unwrap();
    assert_eq!(prefix.exponent(), -1);
    assert_eq!(prefix.digits(), first);
    assert!(!prefix.sticky());
    assert!(digits.starts_with(first));
    assert!(digits[first.len()..].iter().all(|&digit| digit == b'0'));
    let prefix = exact(-0.0, &mut digits).unwrap();
    assert_eq!(prefix.exponent(), 0);
    assert_eq!(prefix.digits(), b"0");
    assert!(!prefix.sticky());
    assert_eq!(digits, [b'0'; 122]);
    let prefix = exact(f64::from_bits(1), &mut digits).unwrap();
    assert_eq!(prefix.exponent(), -324);
    assert!(prefix.sticky());
    assert_eq!(
        &digits,
        b"4940656458412465441765687928682213723650598026143247644255856\
          8250067550727020875186529983636163599237979656469544571773092"
    );
    let previous = digits;
    assert_eq!(
        exact(f64::INFINITY, &mut digits),
        Err(FormatError::NonFinite)
    );
    assert_eq!(previous, digits);
}

/// Prefix length and remainder stay exact even at the buffer boundary.
#[test]
fn prefix_boundary() {
    let mut digits = [b'?'; 3];
    let prefix = exact(1.25, &mut digits).unwrap();
    assert_eq!(prefix.digits(), b"125");
    assert!(!prefix.sticky());
    let prefix = exact(1.25_f64.next_up(), &mut digits).unwrap();
    assert_eq!(prefix.digits(), b"125");
    assert!(prefix.sticky());
    assert!(matches!(exact(1.0, &mut []), Err(FormatError::Capacity(_))));
}

/// A failed significand extraction preserves every scratch byte for retry.
/// Its diagnostic reveals neither the sign nor the payload of the input.
#[test]
fn nonfinite_significand() {
    let mut digits = [b'?'; 17];
    for value in [
        f64::from_bits(0xfff8_0000_0000_0042),
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        let error = significand(value, &mut digits).unwrap_err();
        assert_eq!(error, FormatError::NonFinite);
        assert!(error.source().is_none());
        assert_eq!(
            error.to_string(),
            "finite Number required for digit extraction"
        );
        assert_eq!(digits, [b'?'; 17]);
    }
    let (coefficient, exponent) = significand(-0.0625, &mut digits).unwrap();
    assert_eq!(coefficient, b"625");
    assert_eq!(exponent, -2);
}

/// A shortest candidate on a rounding boundary is valid only for a
/// binary64 with even significand. Decimal ties also choose even.
#[test]
fn shortest_digits() {
    for (value, expected) in [
        (1e23, "1e+23"),
        (1e23_f64.next_up(), "1.0000000000000001e+23"),
        (1e23_f64.next_down(), "9.999999999999997e+22"),
        (1e15 + 0.25, "1000000000000000.2"),
        (1e15 + 0.75, "1000000000000000.8"),
        (2_f64.powi(149), "7.1362384635298e+44"),
        (f64::from_bits(1), "5e-324"),
        (f64::MIN_POSITIVE, "2.2250738585072014e-308"),
        (f64::MAX, "1.7976931348623157e+308"),
    ] {
        assert_eq!(decimal(value).unwrap().as_bytes(), expected.as_bytes());
    }
}

/// In base 30, 243/900 rounds to 0.27. For 0.5 in base 29, only the
/// upper candidate at eleven digits fits the asymmetric rounding interval.
#[test]
fn shortest_fractional_radix_spellings() {
    let mut bytes = [0; 13];
    assert_eq!(radix(0.27, 30, &mut bytes).unwrap(), b"0.83");
    assert_eq!(radix(0.5, 29, &mut bytes).unwrap(), b"0.eeeeeeeeeef");
}

/// The notation switch uses the rounded exponent. Both decimal methods
/// suppress negative zero and use the same spelling for special values.
#[test]
fn notation() {
    for (value, regular, scientific) in [
        (-0.0, "0", "0e+0"),
        (-f64::NAN, "NaN", "NaN"),
        (f64::INFINITY, "Infinity", "Infinity"),
        (f64::NEG_INFINITY, "-Infinity", "-Infinity"),
        (-12.5, "-12.5", "-1.25e+1"),
        (1e-7, "1e-7", "1e-7"),
        (1e-6, "0.000001", "1e-6"),
        (
            -1e-6_f64.next_up(),
            "-0.0000010000000000000002",
            "-1.0000000000000002e-6",
        ),
        (1e20, "100000000000000000000", "1e+20"),
        (1e21, "1e+21", "1e+21"),
    ] {
        assert_eq!(decimal(value).unwrap().as_bytes(), regular.as_bytes());
        assert_eq!(
            exponential(value).unwrap().as_bytes(),
            scientific.as_bytes()
        );
        assert_eq!(radix(value, 10, &mut [0; 25]).unwrap(), regular.as_bytes());
    }
}

/// Round trips cover both sides of the normal/subnormal boundary, each
/// normal power of two, and both endpoints of each binade.
#[test]
fn round_trips() {
    for exponent in 0..2047 {
        for fraction in [0, 1, (1 << 52) - 1] {
            let value = f64::from_bits((exponent << 52) | fraction);
            let spelling = decimal(value).unwrap();
            let text = std::str::from_utf8(spelling.as_bytes()).unwrap();
            let parsed = text.parse::<f64>().unwrap();
            assert_eq!(parsed.to_bits(), value.to_bits());
        }
    }
}

/// For values in [1, 2) a direct scaled-integer test fits in u128.
/// Check minimal length, nearest choice, and ties in every radix.
#[test]
fn shortest_in_every_radix() {
    let mut digits = [0; 54];
    let unit = 1_u128 << 52;
    for base in 2..=36 {
        for fraction in [0, 1, 2, 1 << 51, 0x1234_5678_9abc, (1 << 52) - 1] {
            let value = f64::from_bits(1_f64.to_bits() + fraction);
            let bytes = radix(value, base, &mut digits).unwrap();
            assert!(bytes == b"1" || bytes.starts_with(b"1."));
            let text = std::str::from_utf8(bytes).unwrap().replace('.', "");
            let actual = u128::from_str_radix(&text, u32::from(base)).unwrap();
            let mut scale = 1;
            for count in 1..=text.len() {
                let numerator = (unit + u128::from(fraction)) * scale;
                let lower = numerator / unit;
                let remainder = numerator % unit;
                let up = (remainder * 2 > unit) || (remainder * 2 == unit && lower & 1 != 0);
                let nearest = lower + u128::from(up);
                let gap = (nearest * unit).abs_diff(numerator) * 2;
                let valid = gap < scale || (gap == scale && fraction & 1 == 0);
                assert_eq!(valid, count == text.len(), "{value} in base {base}: {text}");
                if valid {
                    assert_eq!(actual, nearest, "{value} in base {base}: {text}");
                }
                scale *= u128::from(base);
            }
        }
    }
}

/// Invalid radices and insufficient capacity preserve the destination.
/// The maximum capacity accommodates the smallest negative subnormal.
#[test]
fn positional_output() {
    let mut buffer = [b'?'; MAX_RADIX_LEN];
    for base in [0, 1, 37, 255] {
        assert_eq!(
            radix(f64::NAN, base, &mut buffer),
            Err(FormatError::InvalidRadix)
        );
    }
    let tiny = -f64::from_bits(1);
    let short = &mut buffer[..MAX_RADIX_LEN - 1];
    assert!(matches!(
        radix(tiny, 2, short),
        Err(FormatError::Capacity(_))
    ));
    assert_eq!(buffer, [b'?'; MAX_RADIX_LEN]);
    let binary = radix(tiny, 2, &mut buffer).unwrap();
    assert_eq!(binary, format!("-0.{}1", "0".repeat(1073)).as_bytes());
    assert_eq!(radix(255.875, 16, &mut buffer).unwrap(), b"ff.e");
    assert_eq!(radix(-1295.0, 36, &mut buffer).unwrap(), b"-zz");
    assert_eq!(radix(-0.0, 7, &mut buffer).unwrap(), b"0");
    assert_eq!(
        radix(f64::NEG_INFINITY, 16, &mut buffer).unwrap(),
        b"-Infinity"
    );
}

/// Invalid radices take precedence over insufficient capacity. Every short
/// prefix preserves both the full destination and the original typed cause.
#[test]
fn formatting_errors_preserve_the_destination() {
    let untouched = *b"sentinel.....";
    let mut buffer = untouched;
    let invalid = radix(-12.75, 37, &mut buffer[..5]).unwrap_err();
    assert_eq!(invalid, FormatError::InvalidRadix);
    assert!(invalid.source().is_none());
    assert_eq!(invalid.to_string(), "radix must be between 2 and 36");
    assert_eq!(buffer, untouched);

    for (value, base, spelling) in [
        (-12.75, 10, "-12.75"),
        (-1e-7, 10, "-1e-7"),
        (0.0625, 2, "0.0001"),
        (f64::NEG_INFINITY, 16, "-Infinity"),
    ] {
        let mut buffer = untouched;
        let width = spelling.len();
        for size in 0..width {
            let short = radix(value, base, &mut buffer[..size]).unwrap_err();
            let FormatError::Capacity(cause) = short else {
                panic!("missing capacity error");
            };
            assert_eq!(short.source().unwrap().downcast_ref(), Some(&cause));
            assert_eq!(short.to_string(), "Number output buffer too small");
            assert_eq!(buffer, untouched);
        }
        assert_eq!(
            radix(value, base, &mut buffer[..width]).unwrap(),
            spelling.as_bytes()
        );
        assert_eq!(buffer[width..], untouched[width..]);
    }
}

/// The rounding interval for 2^67 extends 8192 below and 16384 above.
/// On the 27^3 grid the nearer candidate misses by 9326 below, while
/// the one 10357 above rounds back. No multiple of 27^4 rounds back.
#[test]
fn asymmetric_integer_interval() {
    let mut bytes = [0; 15];
    assert_eq!(
        radix(2_f64.powi(67), 27, &mut bytes).unwrap(),
        b"19b5f5f5fpid000"
    );
    assert_eq!(
        decimal(-2_f64.powi(896)).unwrap().as_bytes(),
        b"-5.282945311356653e+269"
    );
}

/// Both nearest coefficients for 1.5 in base 27 round back at 12 digits.
/// The even coefficient ends in the odd digit d.
#[test]
fn odd_radix_tie_uses_whole_coefficient() {
    assert_eq!(radix(1.5, 27, &mut [0; 13]).unwrap(), b"1.ddddddddddd");
}
