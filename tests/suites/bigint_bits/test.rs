#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;

use jillclimb_bigint::{BigInt, Error};
use jillclimb_bigint_bits::{Bitwise, Shift, Width};
use jillclimb_host::run;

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
                let plan = op.plan(left, right).unwrap();
                let mut buffer = vec![17; plan.capacity()];
                check(run(plan.apply(&mut buffer, &mut tick)).unwrap(), value);
                if buffer.pop().is_some() {
                    assert_eq!(
                        run(plan.apply(&mut buffer, &mut tick)).unwrap_err(),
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
                let plan = op.plan(input);
                let mut buf = vec![17; plan.capacity()];
                check(run(plan.apply(&mut buf, &mut tick)).unwrap(), expected);
            }
        }
        check(
            run(Width::Signed(usize::MAX)
                .plan(input)
                .apply(&mut [17; 4], &mut tick))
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
    let value = run(op.plan(BigInt::NEG_ONE).apply(&mut buf, &mut tick)).unwrap();
    assert!(!value.negative());
    assert_eq!(value.limbs().last(), Some(&1));
    assert_eq!(&value.limbs()[..8], &[u32::MAX; 8]);
    assert_eq!(
        run(Width::Unsigned(usize::MAX)
            .plan(BigInt::NEG_ONE)
            .apply(&mut buf, &mut tick))
        .unwrap_err(),
        Error::Capacity
    );
    assert_eq!(
        run(op.plan(BigInt::NEG_ONE).apply(&mut buf, &mut || Err(7))).unwrap_err(),
        Error::Interrupted(7)
    );
}

/// Positive and negative distances agree with native signed shifts
/// across word boundaries. Negative right shifts round down.
#[test]
fn shift_directions() {
    let mut tick = || Ok::<_, Infallible>(());
    for value in [i64::MIN, i64::MAX, -1, 0, 1, -0x1_0000_0001, 0x8000_0000] {
        let mut left = [0; 4];
        let value = i128::from(value);
        let input = integer(value, &mut left);
        for count in -64_i32..=64 {
            let mut right = [0; 4];
            let amount = integer(i128::from(count), &mut right);
            for (op, distance) in [(Shift::Left, count), (Shift::Right, -count)] {
                let expected = if distance >= 0 {
                    value << distance
                } else {
                    value >> -distance
                };
                let plan = op.plan(input, amount).unwrap();
                let mut buf = vec![17; plan.capacity()];
                check(run(plan.apply(&mut buf, &mut tick)).unwrap(), expected);
            }
        }
    }
}

/// A very large right shift becomes zero or minus one; a very large
/// left shift of a nonzero value exceeds representation bounds.
#[test]
fn shifts_beyond_machine_count() {
    let mut tick = || Ok::<_, Infallible>(());
    let amount = BigInt::new(false, &[0, 0, 0, 1]).unwrap();
    let mut buf = [17; 1];
    for (op, count) in [(Shift::Right, amount), (Shift::Left, amount.negated())] {
        check(
            run(op
                .plan(BigInt::NEG_ONE, count)
                .unwrap()
                .apply(&mut buf, &mut tick))
            .unwrap(),
            -1,
        );
        check(
            run(op
                .plan(BigInt::ONE, count)
                .unwrap()
                .apply(&mut buf, &mut tick))
            .unwrap(),
            0,
        );
        check(
            run(op
                .plan(BigInt::ZERO, count.negated())
                .unwrap()
                .apply(&mut buf, &mut tick))
            .unwrap(),
            0,
        );
        assert_eq!(
            op.plan(BigInt::ONE, count.negated()).err(),
            Some(Error::SizeOverflow)
        );
    }
    let negative = BigInt::new(true, &[1, u32::MAX]).unwrap();
    let count = BigInt::new(false, &[32]).unwrap();
    check(
        run(Shift::Right
            .plan(negative, count)
            .unwrap()
            .apply(&mut [17; 2], &mut tick))
        .unwrap(),
        -(1 << 32),
    );
}
