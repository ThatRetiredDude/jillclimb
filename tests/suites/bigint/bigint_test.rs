#![forbid(unsafe_code)]
#![cfg(test)]

use std::cmp::Ordering;
use std::convert::Infallible;
use std::error::Error as StdError;
use std::io;

use jillclimb_bigint::{Arithmetic, BigInt, Error, Power};

/// Stored values require a minimal magnitude and a unique zero.
#[test]
fn canonical() {
    let mut tick = || Ok::<(), Infallible>(());
    assert!(BigInt::new(true, &[]).is_none());
    assert!(BigInt::new(false, &[0]).is_none());
    assert!(BigInt::new(false, &[42, 0]).is_none());
    let zero = BigInt::finish(true, &[0, 0], &mut tick).unwrap();
    assert!(!zero.negative());
    assert!(!zero.negated().negative());
    assert!(zero.limbs().is_empty());
}

/// The most significant differing limb determines order, reversed for negatives.
#[test]
fn ordering() {
    let mut tick = || Ok::<(), Infallible>(());
    let smaller = BigInt::new(false, &[u32::MAX, 1]).unwrap();
    let larger = BigInt::new(false, &[0, 2]).unwrap();
    assert_eq!(smaller.compare(larger, &mut tick), Ok(Ordering::Less));
    assert_eq!(
        smaller.negated().compare(larger.negated(), &mut tick),
        Ok(Ordering::Greater)
    );
    assert_eq!(
        smaller.negated().compare(larger, &mut tick),
        Ok(Ordering::Less)
    );
    assert_eq!(smaller.compare(smaller, &mut tick), Ok(Ordering::Equal));
    assert_eq!(smaller.compare(larger, &mut || Err(17)), Err(17));
}

/// Sign, size and the first differing limb determine the work charged.
/// Refusal at any step returns the original borrowed error immediately.
#[test]
fn comparison_stops() {
    let lhs = BigInt::new(true, &[1, 2, 3]).unwrap();
    let refused = &io::Error::other("meter stopped");
    for (rhs, steps, order) in [
        (lhs.negated(), 1, Ordering::Less),
        (BigInt::NEG_ONE, 1, Ordering::Less),
        (BigInt::new(true, &[0, 0, 4]).unwrap(), 2, Ordering::Greater),
        (BigInt::new(true, &[2, 2, 3]).unwrap(), 4, Ordering::Greater),
        (lhs, 4, Ordering::Equal),
    ] {
        for limit in 0..=steps {
            let mut calls = 0;
            let result: Result<Ordering, &io::Error> = lhs.compare(rhs, &mut || {
                calls += 1;
                if calls > limit { Err(refused) } else { Ok(()) }
            });
            if limit == steps {
                assert_eq!(result.unwrap(), order);
                assert_eq!(calls, steps);
            } else {
                assert!(std::ptr::eq(result.unwrap_err(), refused));
                assert_eq!(calls, limit + 1);
            }
        }
    }
}

fn integer(value: i128, buffer: &mut [u32; 4]) -> BigInt<'_> {
    let mut magnitude = value.unsigned_abs();
    for limb in &mut *buffer {
        *limb = u32::try_from(magnitude & u128::from(u32::MAX)).unwrap();
        magnitude >>= 32;
    }
    BigInt::finish(value < 0, buffer, &mut || Ok::<_, Infallible>(())).unwrap()
}

fn check(left: i64, right: i64) {
    let x = i128::from(left);
    let y = i128::from(right);
    let mut lhs = [0; 4];
    let mut rhs = [0; 4];
    let mut expected = [0; 4];
    let a = integer(x, &mut lhs);
    let b = integer(y, &mut rhs);
    let mut tick = || Ok::<_, Infallible>(());
    assert_eq!(a.compare(b, &mut tick).unwrap(), x.cmp(&y));
    for (op, value) in [
        (Arithmetic::Add, Some(x + y)),
        (Arithmetic::Subtract, Some(x - y)),
        (Arithmetic::Multiply, Some(x * y)),
        (Arithmetic::Divide, x.checked_div(y)),
        (Arithmetic::Remainder, x.checked_rem(y)),
    ] {
        let Some(value) = value else {
            assert_eq!(op.capacity(a, b), Err(Error::ZeroDivisor));
            assert_eq!(
                op.apply(a, b, &mut [], &mut tick).unwrap_err(),
                Error::ZeroDivisor
            );
            continue;
        };
        let mut buffer = vec![u32::MAX; op.capacity(a, b).unwrap()];
        let result = op.apply(a, b, &mut buffer, &mut tick).unwrap();
        let wanted = integer(value, &mut expected);
        assert_eq!(
            result.negative(),
            wanted.negative(),
            "{left} {op:?} {right}"
        );
        assert_eq!(result.limbs(), wanted.limbs(), "{left} {op:?} {right}");
        if buffer.pop().is_some() {
            assert_eq!(
                op.apply(a, b, &mut buffer, &mut tick).unwrap_err(),
                Error::Capacity
            );
        }
    }
}

/// Exercise carries, borrows, truncation and the signs of zero and remainder
/// against widened native integer operations at signed and limb boundaries.
#[test]
fn arithmetic() {
    let edge = [
        i64::MIN,
        -0x1_0000_0001,
        -1,
        0,
        1,
        0xffff_ffff,
        0x1_0000_0000,
        i64::MAX,
    ];
    for left in edge {
        for right in edge {
            check(left, right);
        }
    }
    let mut seed = 0x8910_a673_231d_2ab5_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        i64::from_le_bytes(seed.to_le_bytes())
    };
    for _ in 0..1024 {
        check(next(), next());
    }
}

/// A 512-bit all-ones input propagates maximal carries in the product and
/// exercises the extra carry bit in the remainder during long division.
#[test]
fn wide_arithmetic() {
    let mut tick = || Ok::<_, Infallible>(());
    let a = BigInt::new(true, &[u32::MAX; 16]).unwrap();
    let mut product = [42; 32];
    let square = Arithmetic::Multiply
        .apply(a, a, &mut product, &mut tick)
        .unwrap();
    let mut expected = [0; 32];
    expected[0] = 1;
    expected[16] = u32::MAX - 1;
    expected[17..].fill(u32::MAX);
    assert!(!square.negative());
    assert_eq!(square.limbs(), expected);
    let mut buffer = [42; 48];
    let quotient = Arithmetic::Divide
        .apply(square, a, &mut buffer, &mut tick)
        .unwrap();
    assert!(quotient.negative());
    assert_eq!(quotient.limbs(), a.limbs());
    let remainder = Arithmetic::Remainder
        .apply(square, a, &mut buffer, &mut tick)
        .unwrap();
    assert!(remainder.limbs().is_empty());
}

/// Every failed work charge interrupts the operation and leaves the operands
/// intact. A retry with the partially written buffer yields the same result.
#[test]
fn interruption() {
    let a = BigInt::new(false, &[0, u32::MAX]).unwrap();
    let b = BigInt::new(true, &[u32::MAX]).unwrap();
    for op in [
        Arithmetic::Add,
        Arithmetic::Subtract,
        Arithmetic::Multiply,
        Arithmetic::Divide,
        Arithmetic::Remainder,
    ] {
        let mut reference = [0; 3];
        let mut count = 0;
        let expected = op
            .apply(a, b, &mut reference, &mut || {
                count += 1;
                Ok::<_, Infallible>(())
            })
            .unwrap();
        let mut buffer = [0; 3];
        for stop in 0..count {
            let mut used = 0;
            let error = op
                .apply(a, b, &mut buffer, &mut || {
                    if used == stop {
                        return Err(stop);
                    }
                    used += 1;
                    Ok(())
                })
                .unwrap_err();
            assert_eq!(error, Error::Interrupted(stop));
            let result = op
                .apply(a, b, &mut buffer, &mut || Ok::<_, Infallible>(()))
                .unwrap();
            assert_eq!(result.negative(), expected.negative());
            assert_eq!(result.limbs(), expected.limbs());
        }
    }
}

/// Work failures retain their cause without displaying its payload.
/// Local arithmetic failures have distinct diagnostics and no source.
#[test]
fn error_diagnostics() {
    let n = BigInt::new(false, &[3]).unwrap();
    let error = Arithmetic::Add
        .apply(n, n, &mut [0; 2], &mut || Err(io::Error::other("private")))
        .unwrap_err();
    assert_eq!(error.to_string(), "BigInt operation interrupted");
    assert!(error.source().unwrap().is::<io::Error>());

    for (error, detail) in [
        (Error::<Infallible>::Capacity, "storage"),
        (Error::SizeOverflow, "representation"),
        (Error::ZeroDivisor, "division by zero"),
        (Error::NegativeExponent, "exponent"),
        (Error::InvalidRadix, "radix"),
        (Error::InvalidSyntax, "syntax"),
        (Error::NonIntegral, "non-integral"),
    ] {
        assert!(error.to_string().contains(detail));
        assert!(error.source().is_none());
    }
}

/// Powers agree with widened signed integers, including zero to the
/// zeroth power, negative bases and very wide intermediate squares.
#[test]
fn powers() {
    let mut tick = || Ok::<_, Infallible>(());
    for base in [-0x1_0000_0001_i128, -13, -2, -1, 0, 1, 2, 13, 0x1_0000_0001] {
        for n in 0..=127 {
            let Some(result) = base.checked_pow(n) else {
                continue;
            };
            let (mut lhs, mut rhs, mut want) = ([0; 4], [0; 4], [0; 4]);
            let op = Power::new(integer(base, &mut lhs), integer(i128::from(n), &mut rhs)).unwrap();
            let mut buffer = vec![17; op.capacity()];
            let value = op.apply(&mut buffer, &mut tick).unwrap();
            let expected = integer(result, &mut want);
            assert!(value.limbs().len() >= op.minimum());
            assert_eq!(value.negative(), expected.negative());
            assert_eq!(value.limbs(), expected.limbs());
            if buffer.pop().is_some() {
                assert_eq!(
                    op.apply(&mut buffer, &mut tick).unwrap_err(),
                    Error::Capacity
                );
            }
        }
    }
    let plan = Power::new(
        BigInt::new(true, &[2]).unwrap(),
        BigInt::new(false, &[1025]).unwrap(),
    )
    .unwrap();
    let mut buffer = vec![17; plan.capacity()];
    let value = plan.apply(&mut buffer, &mut tick).unwrap();
    assert!(value.negative());
    assert_eq!(value.limbs().len(), 33);
    assert_eq!(value.limbs()[32], 2);
    assert_eq!(&value.limbs()[..32], &[0; 32]);
}

/// Arbitrarily large exponents are valid for bases with magnitude at
/// most one. Negative exponents always raise a guest error first.
#[test]
fn unbounded_exponent() {
    let mut tick = || Ok::<_, Infallible>(());
    let odd = BigInt::new(false, &[1, 0, 0, 7]).unwrap();
    let even = BigInt::new(false, &[0, 0, 0, 7]).unwrap();
    for (x, y, expected) in [
        (BigInt::ZERO, odd, BigInt::ZERO),
        (BigInt::ONE, odd, BigInt::ONE),
        (BigInt::NEG_ONE, odd, BigInt::NEG_ONE),
        (BigInt::NEG_ONE, even, BigInt::ONE),
    ] {
        let op = Power::new(x, y).unwrap();
        let mut buf = [17; 1];
        let value = op.apply(&mut buf, &mut tick).unwrap();
        assert_eq!(value.compare(expected, &mut tick), Ok(Ordering::Equal));
        assert!(matches!(
            Power::new(x, y.negated()),
            Err(Error::NegativeExponent)
        ));
    }
    assert!(matches!(
        Power::new(BigInt::new(false, &[2]).unwrap(), odd),
        Err(Error::SizeOverflow)
    ));
}
