//! Exact squaring cross-checked against independent column multiplication.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bigint_square::{Error, Square};

fn check(input: &[u32]) {
    let capacity = Square::capacity(input.len()).unwrap();
    let mut scratch = vec![0xbad0_cafe; capacity + 1];
    scratch[..input.len()].copy_from_slice(input);
    let mut job = Square::new(&mut scratch, input.len()).unwrap();
    let mut steps = 0;
    let count = loop {
        steps += 1;
        if let Some(len) = job.step().unwrap() {
            break len;
        }
    };
    assert_eq!(job.step().unwrap(), Some(count));
    assert_eq!(count, input.len() * 2);
    let n = capacity >> 1;
    assert_eq!(
        steps,
        n / 2 + n * (1 + usize::try_from(n.ilog2()).unwrap()) + count
    );
    assert_eq!(scratch[capacity], 0xbad0_cafe);

    let mut carry = 0u128;
    for (column, &actual) in scratch[..count].iter().enumerate() {
        for (pos, &a) in input.iter().enumerate().take(column + 1) {
            if let Some(&b) = input.get(column - pos) {
                carry += u128::from(a) * u128::from(b);
            }
        }
        assert_eq!(actual, u32::try_from(carry & 0xffff_ffff).unwrap());
        carry >>= 32;
    }
    assert_eq!(carry, 0);
}

/// Zero, dense and random magnitudes produce exactly twice their input
/// width, including a leading zero, around each transform size boundary.
#[test]
fn convolution() {
    let mut seed = 0x791a_7dc9u32;
    for len in (1..=33).chain([63, 64, 65, 127, 128, 129, 255, 256, 257, 511, 512, 513]) {
        let mut input = vec![0; len];
        check(&input);
        input.fill(u32::MAX);
        check(&input);
        for word in &mut input {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *word = seed;
        }
        check(&input);
    }
}

/// Invalid sizes and short storage are rejected before any write.
#[test]
fn checked_layout() {
    let mut short = [17; 15];
    for len in [0, (1 << 30) + 1, usize::MAX] {
        assert_eq!(Square::capacity(len), None);
        assert_eq!(Square::new(&mut short, len).err(), Some(Error::Size));
    }
    assert_eq!(Square::capacity(1 << 30), Some(1 << 33));
    assert_eq!(Square::capacity(2), Some(16));
    assert_eq!(Square::new(&mut short, 2).err(), Some(Error::Capacity));
    assert_eq!(short, [17; 15]);
    for error in [Error::Capacity, Error::Size] {
        assert!(!error.to_string().is_empty());
        assert!(std::error::Error::source(&error).is_none());
    }
}
