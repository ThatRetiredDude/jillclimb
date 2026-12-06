#![forbid(unsafe_code)]
#![cfg(test)]

use std::cmp::Ordering;
use std::convert::Infallible;

use bigint::{BigInt, Error};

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
    assert_eq!(
        smaller.compare(larger, &mut || Err(17)),
        Err(Error::Interrupted(17))
    );
}
