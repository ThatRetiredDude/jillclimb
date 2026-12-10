#![forbid(unsafe_code)]
#![cfg(test)]

use std::cmp::Ordering;
use std::convert::Infallible;
use std::error::Error as StdError;
use std::io;

use jillclimb_bigint::{Arithmetic, BigInt, Error, Power};
use jillclimb_host::run;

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
    assert_eq!(run(smaller.compare(larger, &mut tick)), Ok(Ordering::Less));
    assert_eq!(
        run(smaller.negated().compare(larger.negated(), &mut tick)),
        Ok(Ordering::Greater)
    );
    assert_eq!(
        run(smaller.negated().compare(larger, &mut tick)),
        Ok(Ordering::Less)
    );
    assert_eq!(
        run(smaller.compare(smaller, &mut tick)),
        Ok(Ordering::Equal)
    );
    assert_eq!(run(smaller.compare(larger, &mut || Err(17))), Err(17));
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
            let result: Result<Ordering, &io::Error> = run(lhs.compare(rhs, &mut || {
                calls += 1;
                if calls > limit { Err(refused) } else { Ok(()) }
            }));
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
    assert_eq!(run(a.compare(b, &mut tick)).unwrap(), x.cmp(&y));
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
                run(op.apply(a, b, &mut [], &mut tick)).unwrap_err(),
                Error::ZeroDivisor
            );
            continue;
        };
        let mut buffer = vec![u32::MAX; op.capacity(a, b).unwrap()];
        let result = run(op.apply(a, b, &mut buffer, &mut tick)).unwrap();
        let wanted = integer(value, &mut expected);
        assert_eq!(
            result.negative(),
            wanted.negative(),
            "{left} {op:?} {right}"
        );
        assert_eq!(result.limbs(), wanted.limbs(), "{left} {op:?} {right}");
        if buffer.pop().is_some() {
            assert_eq!(
                run(op.apply(a, b, &mut buffer, &mut tick)).unwrap_err(),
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
    let square = run(Arithmetic::Multiply.apply(a, a, &mut product, &mut tick)).unwrap();
    let mut expected = [0; 32];
    expected[0] = 1;
    expected[16] = u32::MAX - 1;
    expected[17..].fill(u32::MAX);
    assert!(!square.negative());
    assert_eq!(square.limbs(), expected);
    let mut buffer = [42; 48];
    let quotient = run(Arithmetic::Divide.apply(square, a, &mut buffer, &mut tick)).unwrap();
    assert!(quotient.negative());
    assert_eq!(quotient.limbs(), a.limbs());
    let remainder = run(Arithmetic::Remainder.apply(square, a, &mut buffer, &mut tick)).unwrap();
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
        let expected = run(op.apply(a, b, &mut reference, &mut || {
            count += 1;
            Ok::<_, Infallible>(())
        }))
        .unwrap();
        let mut buffer = [0; 3];
        for stop in 0..count {
            let mut used = 0;
            let error = run(op.apply(a, b, &mut buffer, &mut || {
                if used == stop {
                    return Err(stop);
                }
                used += 1;
                Ok(())
            }))
            .unwrap_err();
            assert_eq!(error, Error::Interrupted(stop));
            let result = run(op.apply(a, b, &mut buffer, &mut || Ok::<_, Infallible>(()))).unwrap();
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
    let error =
        run(Arithmetic::Add.apply(n, n, &mut [0; 2], &mut || Err(io::Error::other("private"))))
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
            let value = run(op.apply(&mut buffer, &mut tick)).unwrap();
            let expected = integer(result, &mut want);
            assert!(value.limbs().len() >= op.minimum());
            assert_eq!(value.negative(), expected.negative());
            assert_eq!(value.limbs(), expected.limbs());
            if buffer.pop().is_some() {
                assert_eq!(
                    run(op.apply(&mut buffer, &mut tick)).unwrap_err(),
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
    let value = run(plan.apply(&mut buffer, &mut tick)).unwrap();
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
        let value = run(op.apply(&mut buf, &mut tick)).unwrap();
        assert_eq!(run(value.compare(expected, &mut tick)), Ok(Ordering::Equal));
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

/// Binary powers reserve exactly the result and charge once per word,
/// including zeros, across limb boundaries and both sign parities.
#[test]
fn binary_powers() {
    let wide = Power::new(
        BigInt::new(false, &[2]).unwrap(),
        BigInt::new(false, &[0, 1]).unwrap(),
    )
    .unwrap();
    assert_eq!(wide.capacity(), (1 << 27) + 1);
    assert_eq!(wide.minimum(), wide.capacity());
    for bit in 1..64 {
        for exponent in [2, 3, 31, 32, 33, 513] {
            for negative in [false, true] {
                let mut limbs = [0; 4];
                let sign = if negative { -1 } else { 1 };
                let base = integer(sign << bit, &mut limbs);
                let n = [exponent];
                let power = Power::new(base, BigInt::new(false, &n).unwrap()).unwrap();
                let target = usize::try_from(bit * exponent).unwrap();
                let count = target / 32 + 1;
                assert_eq!(power.capacity(), count);
                assert_eq!(power.minimum(), count);
                let mut output = vec![17; count + 1];
                let mut ticks = 0;
                let mut tick = || {
                    ticks += 1;
                    Ok::<_, Infallible>(())
                };
                let result = run(power.apply(&mut output, &mut tick)).unwrap();
                assert_eq!(ticks, 1 + count);
                assert_eq!(result.negative(), negative && exponent % 2 != 0);
                assert_eq!(result.limbs().len(), count);
                let (top, zeros) = result.limbs().split_last().unwrap();
                assert_eq!(*top, 1 << (target % 32));
                assert!(zeros.iter().all(|&word| word == 0));
                assert_eq!(output[count], 17);
            }
        }
    }
}

/// A rejected step leaves the unpaid portion of the output untouched,
/// and the same plan remains usable with a new scratch reservation.
#[test]
fn binary_power_interrupted() {
    let power = Power::new(
        BigInt::new(true, &[0, 1]).unwrap(),
        BigInt::new(false, &[5]).unwrap(),
    )
    .unwrap();
    for paid in 0usize..=6 {
        let mut output = [17; 6];
        let mut remaining = paid;
        let mut tick = || {
            remaining = remaining.checked_sub(1).ok_or(paid)?;
            Ok(())
        };
        assert_eq!(
            run(power.apply(&mut output, &mut tick)).unwrap_err(),
            Error::Interrupted(paid),
        );
        let (written, untouched) = output.split_at(paid.saturating_sub(1));
        assert!(written.iter().all(|&word| word == 0));
        assert!(untouched.iter().all(|&word| word == 17));
    }
    let mut output = [17; 6];
    let mut tick = || Ok::<_, Infallible>(());
    let result = run(power.apply(&mut output, &mut tick)).unwrap();
    assert!(result.negative());
    assert_eq!(result.limbs(), [0, 0, 0, 0, 0, 1]);
}

/// The square of Bⁿ−1 has a closed-form carry chain across every
/// result word. Every transform phase can also be interrupted.
#[test]
fn dense_square() {
    let base = vec![u32::MAX; 1024];
    let power = Power::new(
        BigInt::new(true, &base).unwrap(),
        BigInt::new(false, &[2]).unwrap(),
    )
    .unwrap();
    assert_eq!(power.capacity(), 8192);
    let mut scratch = vec![17; power.capacity() + 1];
    let steps = 2 + 1024 + 2048 + 4096 * 13 + 2048;
    for stop in [1027, 3201, 29_000, 40_000, steps - 1, steps] {
        let mut calls = 0;
        let mut tick = || {
            if calls == stop {
                return Err(stop);
            }
            calls += 1;
            Ok(())
        };
        let result = run(power.apply(&mut scratch, &mut tick));
        assert_eq!(calls, stop);
        if stop < steps {
            assert_eq!(result.unwrap_err(), Error::Interrupted(stop));
        } else {
            let square = result.unwrap();
            assert!(!square.negative());
            let words = square.limbs();
            assert_eq!(words.len(), 2048);
            assert_eq!(words[0], 1);
            assert!(words[1..1024].iter().all(|&word| word == 0));
            assert_eq!(words[1024], u32::MAX - 1);
            assert!(words[1025..].iter().all(|&word| word == u32::MAX));
        }
        assert_eq!(scratch[power.capacity()], 17);
    }
}

/// Squaring B^k + 1 leaves one unused high word. Canonicalize that
/// result on either side of the crossover and of a padding boundary.
#[test]
fn padded_power() {
    for (len, expected) in [(1023, 4092), (1024, 8192), (1025, 16_384)] {
        let mut base = vec![0; len];
        base[0] = 1;
        base[len - 1] = 1;
        let power = Power::new(
            BigInt::new(true, &base).unwrap(),
            BigInt::new(false, &[2]).unwrap(),
        )
        .unwrap();
        assert_eq!(power.capacity(), expected);
        let mut scratch = vec![u32::MAX; expected];
        let mut tick = || Ok::<_, Infallible>(());
        assert_eq!(
            run(power.apply(&mut scratch[..expected - 1], &mut tick)).unwrap_err(),
            Error::Capacity
        );
        assert!(scratch.iter().all(|&n| n == u32::MAX));
        let result = run(power.apply(&mut scratch, &mut tick)).unwrap();
        let mut want = vec![0; len * 2 - 1];
        want[0] = 1;
        want[len - 1] = 2;
        want[2 * len - 2] = 1;
        assert!(!result.negative());
        assert_eq!(result.limbs(), want);
        assert_eq!(result.limbs().len(), power.minimum());
    }
}
