//! Identical-strength UCA comparisons and their scratch and work budgets.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::mpsc::SendError;
use std::thread;

use jillclimb_interpreter::{Budget, Ducet, Fault, Host, Limit, Policy, Resource};

#[derive(Default)]
struct TestHost {
    checks: AtomicUsize,
    cancel_at: Option<usize>,
}

impl Host for TestHost {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        self.cancel_at == Some(self.checks.fetch_add(1, AtomicOrdering::Relaxed))
    }
}

struct WideHost;

impl Host for WideHost {
    type Error = SendError<[u8; 1024]>;

    fn cancelled(&self) -> bool {
        false
    }
}

fn compare<H>(
    order: Ducet,
    host: &H,
    budget: &mut Budget,
    left: &[u16],
    right: &[u16],
) -> Result<Ordering, Fault<H::Error>>
where
    H: Host,
{
    let size = Ducet::capacity(host, budget, left, right)?;
    order.compare(host, budget, left, right, &mut vec![0; size])
}

fn check(order: Ducet, left: &[u16], right: &[u16], expected: Ordering) {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    assert_eq!(
        compare(order, &host, &mut budget, left, right),
        Ok(expected)
    );
    assert_eq!(
        compare(order, &host, &mut budget, right, left),
        Ok(expected.reverse())
    );
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// DUCET shifts symbols as well as punctuation. At the fourth level the
/// original variable primary wins over code point order (UTS #10 table 11).
#[test]
fn shifted_variables() {
    check(Ducet::NonIgnorable, &[0x2b, 0x62], &[0x61], Ordering::Less);
    check(Ducet::Shifted, &[0x2b, 0x62], &[0x61], Ordering::Greater);
    check(Ducet::Shifted, &[0x2d], &[0x21], Ordering::Less);
    check(Ducet::Shifted, &[0x2d, 0, 0x301], &[0x21], Ordering::Less);
    check(Ducet::Shifted, &[0x301], &[0x2d, 0x301], Ordering::Greater);
    check(
        Ducet::Shifted,
        &[0x61, 0x20],
        &[0x20, 0x61],
        Ordering::Greater,
    );
    check(
        Ducet::Shifted,
        &[0x4e00, 0x20],
        &[0x4e00],
        Ordering::Greater,
    );
}

/// The final level orders original NFD code points. It distinguishes
/// position even for zero weights and places the separator below NUL.
#[test]
fn identical_level() {
    for order in [Ducet::NonIgnorable, Ducet::Shifted] {
        check(order, &[], &[], Ordering::Equal);
        check(order, &[0xe9], &[0x65, 0x301], Ordering::Equal);
        check(order, &[0xd800], &[0xd801], Ordering::Less);
        check(order, &[0xfffe, 0], &[0, 0xfffe], Ordering::Less);
        check(order, &[0xfeff], &[0xdb40, 0xdc01], Ordering::Less);
        // Both match Cyrillic и + breve. Moving the discontiguous
        // breve before the cedilla would reverse the identical order.
        check(
            order,
            &[0x438, 0x327, 0x306],
            &[0x438, 0x306, 0x34f, 0x327],
            Ordering::Greater,
        );
    }
}

/// Preflight and comparison check memory independently. Invalid scratch
/// yields no comparison and releases the reservation for a safe retry.
#[test]
fn memory_and_capacity() {
    let host = TestHost::default();
    let left = &[0xe9];
    let right = &[0x65, 0x301];
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        assert_eq!(Ducet::capacity(&host, &mut budget, left, right), Ok(4));
        for size in [0, 3, 5] {
            let result =
                Ducet::Shifted.compare(&host, &mut budget, left, right, &mut vec![0; size]);
            assert_eq!(result, Err(Fault::Capacity));
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
        assert_eq!(
            compare(Ducet::Shifted, &host, &mut budget, left, right),
            Ok(Ordering::Equal)
        );
        for bytes in [0, 7] {
            policy.set(Resource::MemoryBytes, Limit::Finite(bytes));
            let mut budget = Budget::new(&policy);
            assert_eq!(
                Ducet::capacity(&host, &mut budget, left, right),
                Err(Fault::Exhausted(Resource::MemoryBytes))
            );
            let mut budget = Budget::new(&policy);
            assert_eq!(
                Ducet::Shifted.compare(&host, &mut budget, left, right, &mut [0; 4]),
                Err(Fault::Exhausted(Resource::MemoryBytes))
            );
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
        policy.set(Resource::MemoryBytes, Limit::Finite(8));
        let mut budget = Budget::new(&policy);
        assert_eq!(
            compare(Ducet::Shifted, &host, &mut budget, left, right),
            Ok(Ordering::Equal)
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// Interrupt all phases, through the final check. Fuel is cumulative
/// across preflight and comparison, and cancellation is sticky.
#[test]
fn interruptions() {
    let left = &[0x438, 0x327, 0x306, 0x4e00, 0x2d, 0x301];
    let right = &[0x439, 0x327, 0x4e00, 0x2d, 0x301];
    for mut policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        assert_eq!(
            compare(Ducet::Shifted, &host, &mut budget, left, right),
            Ok(Ordering::Equal)
        );
        let fuel = budget.used(Resource::Fuel);
        assert!(fuel > 0);
        for n in 0..host.checks.load(AtomicOrdering::Relaxed) {
            let host = TestHost {
                cancel_at: Some(n),
                ..TestHost::default()
            };
            let mut budget = Budget::new(&policy);
            assert_eq!(
                compare(Ducet::Shifted, &host, &mut budget, left, right),
                Err(Fault::Cancelled)
            );
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            assert_eq!(budget.check(&host), Err(Fault::Cancelled));
        }
        for units in [0, fuel - 1, fuel] {
            policy.set(Resource::Fuel, Limit::Finite(units));
            let mut budget = Budget::new(&policy);
            let result = compare(Ducet::Shifted, &host, &mut budget, left, right);
            if units == fuel {
                assert_eq!(result, Ok(Ordering::Equal));
            } else {
                assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
            }
            assert_eq!(budget.used(Resource::Fuel), units);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// A wide host error must not inflate each inner comparison frame.
/// Normal completion and a late interruption use the same bounded stack.
#[test]
fn wide_errors_on_a_bounded_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let left = [0x438, 0x327, 0x306, 0x4e00, 0x2d, 0x301].repeat(256);
            let right = [0x439, 0x327, 0x4e00, 0x2d, 0x301].repeat(256);
            let mut policy = Policy::default();
            let mut budget = Budget::new(&policy);
            assert_eq!(
                compare(Ducet::Shifted, &WideHost, &mut budget, &left, &right),
                Ok(Ordering::Equal)
            );
            policy.set(
                Resource::Fuel,
                Limit::Finite(budget.used(Resource::Fuel) - 1),
            );
            let mut budget = Budget::new(&policy);
            assert_eq!(
                compare(Ducet::Shifted, &WideHost, &mut budget, &left, &right),
                Err(Fault::Exhausted(Resource::Fuel))
            );
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        })
        .unwrap()
        .join()
        .unwrap();
}
