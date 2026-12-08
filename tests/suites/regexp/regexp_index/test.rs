#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_heap_test_host::Local;
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_regexp_index::{Modes, advance};

/// Public flags may be arbitrary, duplicated or mutually incompatible.
#[test]
fn observable_flags() {
    let flags = [0xdc00, 0x67, 0x67, 0x76, 0x75, 0x79];
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(flags.len()));
    let mut budget = Budget::new(&policy);
    let modes = Modes::scan(&Local, &mut budget, &flags).unwrap();
    assert!(modes.global && modes.unicode && modes.sticky);
    assert!(matches!(
        Modes::scan(&Local, &mut budget, &[0x67]),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    let mut budget = Budget::new(&policy);
    assert_eq!(
        Modes::scan(&Local, &mut budget, &[0x167, 0x175, 0x179]).unwrap(),
        Modes::default()
    );
}

/// A valid pair advances by two only from its leading unit in Unicode mode.
/// Empty matches at the end must advance past it, including after `ToLength`.
#[test]
fn advance_empty_match() {
    let input = [0xd800, 0xd83d, 0xdc1b, 0xdc00];
    for index in 0..=input.len() {
        assert_eq!(advance(&input, index, false), Some(index + 1));
        assert_eq!(
            advance(&input, index, true),
            Some(if index == 1 { 3 } else { index + 1 })
        );
    }
    assert_eq!(advance(&input, (1 << 53) - 1, true), Some(1 << 53));
    assert_eq!(advance(&input, usize::MAX, true), None);
}
