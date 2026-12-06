#![cfg(test)]
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::cmp::Ordering;
use std::convert::Infallible;

use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use stable_sort::{Step, slots, start};
use value::{ObjectId, Value};

#[derive(Default)]
struct Local(Cell<bool>);

impl Host for Local {
    type Error = Infallible;
    fn cancelled(&self) -> bool {
        self.0.get()
    }
}

fn object(value: Value) -> usize {
    let Value::Object(id) = value else {
        panic!("uninitialized or corrupted item")
    };
    usize::try_from(id.index()).unwrap()
}

/// Compare equal-key ordering and every identity against the host's
/// stable sort across empty, odd, even, and partial final runs.
#[test]
fn seeded_stability() {
    let host = Local::default();
    let mut seed = 17u32;
    for len in (0..100).chain([255, 256, 257, 513, 2048, 8191]) {
        let mut budget = Budget::new(&Policy::default());
        let mut keys = Vec::new();
        let mut expected = Vec::new();
        for n in 0..len {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            keys.push(seed >> 29);
            expected.push(Value::Object(ObjectId::new(u32::try_from(n).unwrap())));
        }
        let capacity = slots(len).unwrap();
        let mut values = expected.clone();
        values.resize(capacity + 1, Value::Null);
        expected.sort_by_key(|item| keys[object(*item)]);
        let mut step = start(&host, &mut budget, &mut values, len).unwrap();
        while let Step::Compare {
            left,
            right,
            resume,
        } = step
        {
            let order = keys[object(left)].cmp(&keys[object(right)]);
            step = resume
                .accept(&host, &mut budget, &mut values, order)
                .unwrap();
        }
        let Step::Done { first, count } = step else {
            panic!("sort did not finish")
        };
        assert_eq!(count, len);
        assert_eq!(values[first..first + count], expected);
        assert_eq!(values[capacity], Value::Null);
    }
}

/// Capacity is checked on entry and after a guest comparator returns.
#[test]
fn workspace_bounds() {
    let host = Local::default();
    let mut budget = Budget::new(&Policy::default());
    let mut values = [Value::Null; 4];
    assert_eq!(slots(usize::MAX), None);
    assert!(matches!(
        start(&host, &mut budget, &mut values, usize::MAX),
        Err(Fault::Overflow)
    ));
    assert!(matches!(
        start(&host, &mut budget, &mut values[..3], 2),
        Err(Fault::Capacity)
    ));
    let Step::Compare { resume, .. } = start(&host, &mut budget, &mut values, 2).unwrap() else {
        panic!("missing comparison")
    };
    assert!(matches!(
        resume.accept(&host, &mut budget, &mut values[..3], Ordering::Equal),
        Err(Fault::Capacity)
    ));
}

/// Suspension preserves the fuel charge and cancellation is still
/// checked with every optional quota disabled.
#[test]
fn stop_on_resume() {
    let host = Local::default();
    let mut values = [Value::Null; 4];
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(1));
    let mut budget = Budget::new(&policy);
    let Step::Compare { resume, .. } = start(&host, &mut budget, &mut values, 2).unwrap() else {
        panic!("missing comparison")
    };
    assert!(matches!(
        resume.accept(&host, &mut budget, &mut values, Ordering::Equal),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    let mut budget = Budget::new(&Policy::permissive());
    let Step::Compare { resume, .. } = start(&host, &mut budget, &mut values, 2).unwrap() else {
        panic!("missing comparison")
    };
    host.0.set(true);
    assert!(matches!(
        resume.accept(&host, &mut budget, &mut values, Ordering::Equal),
        Err(Fault::Cancelled)
    ));
}
