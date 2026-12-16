#![cfg(test)]
#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::convert::Infallible;
use std::error::Error;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_policy::{Budget, Cancellation, Fault, Limit, Policy, Resource, Stop};
use jillclimb_stable_sort::{SortError, Step, slots, start};
use jillclimb_value::{ObjectId, Value};

#[derive(Default)]
struct Local(AtomicBool);

impl Cancellation for Local {
    fn is_cancelled(&self) -> bool {
        self.0.load(Relaxed)
    }
}

fn finish<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("standalone sort cannot request execution credit")
    };
    value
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
        let mut step = finish(start(&host, &mut budget, &mut values, len)).unwrap();
        while let Step::Compare {
            left,
            right,
            resume,
        } = step
        {
            let order = keys[object(left)].cmp(&keys[object(right)]);
            step = finish(resume.accept(&host, &mut budget, &mut values, order)).unwrap();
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
    let overflow = finish(start(&host, &mut budget, &mut values, usize::MAX)).unwrap_err();
    assert_eq!(overflow, SortError::Overflow);
    assert_eq!(Fault::<Infallible>::from(overflow), Fault::Overflow);
    let short = finish(start(&host, &mut budget, &mut values[..3], 2)).unwrap_err();
    assert_eq!(short, SortError::Capacity);
    assert_eq!(Fault::<Infallible>::from(short), Fault::Capacity);
    assert!(short.source().is_none());
    assert_ne!(short.to_string(), overflow.to_string());
    let Step::Compare { resume, .. } = finish(start(&host, &mut budget, &mut values, 2)).unwrap()
    else {
        panic!("missing comparison")
    };
    assert!(matches!(
        finish(resume.accept(&host, &mut budget, &mut values[..3], Ordering::Equal)),
        Err(SortError::Capacity)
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
    let Step::Compare { resume, .. } = finish(start(&host, &mut budget, &mut values, 2)).unwrap()
    else {
        panic!("missing comparison")
    };
    assert!(matches!(
        finish(resume.accept(&host, &mut budget, &mut values, Ordering::Equal)),
        Err(SortError::Stopped(Stop::Exhausted(Resource::Fuel)))
    ));
    let mut budget = Budget::new(&Policy::permissive());
    let Step::Compare { resume, .. } = finish(start(&host, &mut budget, &mut values, 2)).unwrap()
    else {
        panic!("missing comparison")
    };
    host.0.store(true, Relaxed);
    assert!(matches!(
        finish(resume.accept(&host, &mut budget, &mut values, Ordering::Equal)),
        Err(SortError::Stopped(Stop::Cancelled))
    ));
}

/// Inconsistent guest comparison can scramble order, but cannot lose values
/// or read stale scratch data. Fuel bounds replay even a hostile comparator.
#[test]
fn inconsistent_comparison() {
    for len in 0..128u32 {
        let count = len as usize;
        let capacity = slots(count).unwrap();
        let host = Local::default();
        let mut values: Vec<_> = (0..len).map(|i| Value::Object(ObjectId::new(i))).collect();
        values.resize(capacity + 1, Value::Null);
        let mut budget = Budget::new(&Policy::permissive());
        let mut state = finish(start(&host, &mut budget, &mut values, count)).unwrap();
        let mut random = 0xc932_17afu32;
        loop {
            match state {
                Step::Compare {
                    left,
                    right,
                    resume,
                } => {
                    assert!(object(left) < count && object(right) < count);
                    random ^= random << 13;
                    random ^= random >> 17;
                    random ^= random << 5;
                    let order = (random % 3).cmp(&1);
                    state = finish(resume.accept(&host, &mut budget, &mut values, order)).unwrap();
                }
                Step::Done {
                    first,
                    count: found,
                } => {
                    assert_eq!(found, count);
                    let mut order: Vec<_> = values[first..first + count]
                        .iter()
                        .copied()
                        .map(object)
                        .collect();
                    order.sort();
                    assert_eq!(order, (0..count).collect::<Vec<_>>());
                    break;
                }
            }
        }
        assert_eq!(values[capacity], Value::Null);
        assert!(budget.used(Resource::Fuel) <= 3 * 7 * count);
    }
}

/// Both budget presets stop at the same merge boundary. Resuming with
/// a cancelled signal cannot replace an earlier terminal fuel error.
#[test]
fn exact_fuel_and_first_cause() {
    let host = Local::default();
    for mut policy in [Policy::default(), Policy::permissive()] {
        for fuel in [3, 4] {
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let mut budget = Budget::new(&policy);
            let mut values = [Value::Null, Value::Undefined, Value::Null, Value::Null];
            let Step::Compare { resume, .. } =
                finish(start(&host, &mut budget, &mut values, 2)).unwrap()
            else {
                panic!("missing comparison")
            };
            let result = finish(resume.accept(&host, &mut budget, &mut values, Ordering::Greater));
            assert_eq!(budget.used(Resource::Fuel), fuel);
            if fuel == 4 {
                assert!(matches!(result.unwrap(), Step::Done { first: 2, count: 2 }));
                assert_eq!(values[2..], [Value::Undefined, Value::Null]);
            } else {
                let error = result.unwrap_err();
                assert_eq!(
                    error.source().unwrap().downcast_ref::<Stop>(),
                    Some(&Stop::Exhausted(Resource::Fuel))
                );
                assert_eq!(
                    Fault::<Infallible>::from(error),
                    Fault::Exhausted(Resource::Fuel)
                );
                let cancelled = Local(AtomicBool::new(true));
                assert!(matches!(
                    finish(resume.accept(&cancelled, &mut budget, &mut [], Ordering::Less)),
                    Err(SortError::Stopped(Stop::Exhausted(Resource::Fuel)))
                ));
            }
        }
    }
}
