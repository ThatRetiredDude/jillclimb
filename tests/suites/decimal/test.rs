//! Buffer boundaries for decimal and arbitrary-radix output.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_decimal::{Capacity, Decimal, Notation, write_into};

fn check(digits: &[u8], exponent: i32, notation: Notation, expected: &[u8]) {
    let negative = expected.starts_with(b"-");
    let inline = Decimal::<25>::write(negative, digits, exponent, notation).unwrap();
    assert_eq!(inline.as_bytes(), expected);
    for length in 0..=expected.len() + 1 {
        let mut destination = vec![b'?'; length];
        let result = write_into(&mut destination, negative, digits, exponent, notation);
        if length < expected.len() {
            assert_eq!(result, Err(Capacity));
            assert!(destination.iter().all(|byte| *byte == b'?'));
        } else {
            let written = result.unwrap();
            assert_eq!(&destination[..written], expected);
            assert!(destination[written..].iter().all(|byte| *byte == b'?'));
        }
    }
}

/// Every position of the point preserves significant trailing zeros and sign.
#[test]
fn fixed() {
    check(b"120", -3, Notation::Fixed, b"0.00120");
    check(b"120", -1, Notation::Fixed, b"-0.120");
    check(b"120", 0, Notation::Fixed, b"1.20");
    check(b"120", 1, Notation::Fixed, b"-12.0");
    check(b"120", 2, Notation::Fixed, b"120");
    check(b"120", 4, Notation::Fixed, b"-12000");
    check(b"fe", 0, Notation::Fixed, b"f.e");
}

/// Even the minimum signed exponent fits. Zero keeps an explicit positive sign.
#[test]
fn scientific() {
    check(b"0", 0, Notation::Scientific, b"0e+0");
    check(b"900", 10, Notation::Scientific, b"-9.00e+10");
    check(b"42", -324, Notation::Scientific, b"4.2e-324");
    check(b"1", i32::MIN, Notation::Scientific, b"1e-2147483648");
    check(b"1", i32::MAX, Notation::Scientific, b"1e+2147483647");
}

/// Outsize padding or missing digits fails without mutating destination contents.
#[test]
fn invalid_length() {
    let mut destination = *b"retained";
    for exponent in [i32::MIN, i32::MAX] {
        let result = write_into(&mut destination, true, b"1", exponent, Notation::Fixed);
        assert_eq!(result, Err(Capacity));
        assert_eq!(&destination, b"retained");
    }
    let result = write_into(&mut destination, true, b"", 0, Notation::Scientific);
    assert_eq!(result, Err(Capacity));
    assert_eq!(&destination, b"retained");
    assert_eq!(Decimal::<8>::new(b"-Infinity"), Err(Capacity));
    assert_eq!(
        Decimal::<9>::new(b"-Infinity").unwrap().as_bytes(),
        b"-Infinity"
    );
}

/// The smallest negative binary64 subnormal needs 1077 bytes in base two.
#[test]
fn binary_subnormal() {
    let mut destination = vec![b'?'; 1077];
    assert_eq!(
        write_into(&mut destination, true, b"1", -1074, Notation::Fixed),
        Ok(1077)
    );
    assert_eq!(&destination[..3], b"-0.");
    assert!(destination[3..1076].iter().all(|byte| *byte == b'0'));
    assert_eq!(destination[1076], b'1');
}
