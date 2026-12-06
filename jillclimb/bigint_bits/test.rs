#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;

use bigint::{BigInt, Error};
use bigint_bits::{Bitwise, Width};

fn integer(value: i128, scratch: &mut [u32; 4]) -> BigInt<'_> {
    let mut magnitude = value.unsigned_abs();
    for word in &mut *scratch {
        *word = u32::try_from(magnitude & u128::from(u32::MAX)).unwrap();
        magnitude >>= 32;
    }
    BigInt::finish(value < 0, scratch, &mut || Ok::<_, Infallible>(())).unwrap()
}

fn check(result: BigInt<'_>, value: i128) {
    let mut words = [0; 4];
    let expected = integer(value, &mut words);
    assert_eq!(result.negative(), expected.negative());
    assert_eq!(result.limbs(), expected.limbs());
}

/// Infinite sign extension and carrying on negation must agree with native
/// signed bitwise operations across full-word boundaries.
#[test]
fn boolean_operations() {
    let edge = [
        i128::MIN,
        i128::MAX,
        1 << 64,
        -(1 << 64),
        -1,
        -2,
        0,
        1,
        i128::from(u32::MAX),
    ];
    let mut tick = || Ok::<_, Infallible>(());
    for a in edge {
        for b in edge {
            let (mut x, mut y) = ([0; 4], [0; 4]);
            let left = integer(a, &mut x);
            let right = integer(b, &mut y);
            for (op, value) in [
                (Bitwise::And, a & b),
                (Bitwise::Or, a | b),
                (Bitwise::Xor, a ^ b),
            ] {
                let mut buffer = vec![17; op.capacity(left, right).unwrap()];
                check(
                    op.apply(left, right, &mut buffer, &mut tick).unwrap(),
                    value,
                );
                if buffer.pop().is_some() {
                    assert_eq!(
                        op.apply(left, right, &mut buffer, &mut tick).unwrap_err(),
                        Error::Capacity
                    );
                }
            }
        }
    }
}

/// Narrowing modulo 2ⁿ preserves the requested sign bit, including
/// non-word widths and negative multiples of the modulus.
#[test]
fn widths() {
    let mut tick = || Ok::<_, Infallible>(());
    for value in [
        i128::MIN,
        i128::MAX,
        1 << 64,
        -(1 << 64),
        -1,
        -2,
        0,
        1,
        i128::from(u32::MAX),
    ] {
        let mut x = [0; 4];
        let input = integer(value, &mut x);
        for n in 0..=126 {
            let modulus = 1_i128 << n;
            let unsigned = value.rem_euclid(modulus);
            let signed = if unsigned != 0 && unsigned >= modulus >> 1 {
                unsigned - modulus
            } else {
                unsigned
            };
            for (op, expected) in [(Width::Unsigned(n), unsigned), (Width::Signed(n), signed)] {
                let mut buf = vec![17; op.capacity(input)];
                check(op.apply(input, &mut buf, &mut tick).unwrap(), expected);
            }
        }
        check(
            Width::Signed(usize::MAX)
                .apply(input, &mut [17; 4], &mut tick)
                .unwrap(),
            value,
        );
    }
}

/// Negative values require all high sign-extension words in unsigned form.
/// Capacity is checked before writing, and cancellation propagates.
#[test]
fn unsigned_negative() {
    let mut tick = || Ok::<_, Infallible>(());
    let op = Width::Unsigned(257);
    let mut buf = [17; 9];
    let value = op.apply(BigInt::NEG_ONE, &mut buf, &mut tick).unwrap();
    assert!(!value.negative());
    assert_eq!(value.limbs().last(), Some(&1));
    assert_eq!(&value.limbs()[..8], &[u32::MAX; 8]);
    assert_eq!(
        Width::Unsigned(usize::MAX)
            .apply(BigInt::NEG_ONE, &mut buf, &mut tick)
            .unwrap_err(),
        Error::Capacity
    );
    assert_eq!(
        op.apply(BigInt::NEG_ONE, &mut buf, &mut || Err(7))
            .unwrap_err(),
        Error::Interrupted(7)
    );
}
