//! Observe both sides of a matcher scratch replacement.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_policy::{Budget, Cancellation, Fault, Limit, Policy, Reservation, Resource, Stop};
use jillclimb_regexp_stack::{MatchFrame, MatchHost, MatchStack};

const OLD: usize = 257;
const NEXT: usize = OLD + 1;

struct Provider(Arc<Trace>);

impl Provider {
    fn check(&self, guard: &Reservation<'_>, released: usize, retained: usize) {
        let bytes = retained * size_of::<MatchFrame>();
        assert_eq!(self.0.last_drop.load(Relaxed), released);
        assert_eq!(guard.storage_bytes(), Some(bytes));
        assert_eq!(guard.used(Resource::MemoryBytes), bytes);
    }
}

impl Cancellation for Provider {
    fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Relaxed)
    }
}

impl MatchHost for Provider {
    type Error = TryReserveError;
    type MatchBuffer = Frames;

    async fn regexp_match(&self, count: usize) -> Result<Frames, Self::Error> {
        let mut slots = Vec::new();
        slots.try_reserve_exact(count)?;
        slots.resize(count, MatchFrame::default());
        Ok(Frames {
            slots,
            trace: Arc::clone(&self.0),
            checked: false,
        })
    }
}

struct Frames {
    slots: Vec<MatchFrame>,
    trace: Arc<Trace>,
    checked: bool,
}

impl AsRef<[MatchFrame]> for Frames {
    fn as_ref(&self) -> &[MatchFrame] {
        &self.slots
    }
}

impl AsMut<[MatchFrame]> for Frames {
    fn as_mut(&mut self) -> &mut [MatchFrame] {
        if self.checked && self.trace.short && self.slots.len() == NEXT {
            return &mut self.slots[..OLD];
        }
        self.checked = true;
        &mut self.slots
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        self.trace.last_drop.store(self.slots.len(), Relaxed);
        if self.trace.cancel_on_drop == self.slots.len() {
            self.trace.cancelled.store(true, Relaxed);
        }
    }
}

#[derive(Default)]
struct Trace {
    short: bool,
    cancel_on_drop: usize,
    cancelled: AtomicBool,
    last_drop: AtomicUsize,
}

fn budget(policy: &Policy, copy_fuel: usize) -> Budget {
    let mut limits = policy.clone();
    limits.set(
        Resource::MemoryBytes,
        Limit::Finite((OLD + NEXT) * size_of::<MatchFrame>()),
    );
    limits.set(Resource::Fuel, Limit::Finite(OLD + NEXT + copy_fuel));
    Budget::new(&limits)
}

fn complete<F>(request: F) -> F::Output
where
    F: Future + Send,
{
    match pin!(request).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("unexpected suspension"),
    }
}

/// Recheck the mutable view before copying. A refused final chunk releases
/// only the replacement and retains the first fault even if release cancels.
#[test]
fn failure_before_swap() {
    for policy in [Policy::default(), Policy::permissive()] {
        for short in [false, true] {
            let signal = Provider(Arc::new(Trace {
                short,
                cancel_on_drop: NEXT,
                ..Trace::default()
            }));
            let mut budget = budget(&policy, OLD - 1);
            {
                let mut guard = budget
                    .reserve_live(&signal, Resource::MemoryBytes, 0)
                    .unwrap();
                let mut stack = MatchStack::empty();
                complete(stack.grow(&signal, &mut guard, OLD)).unwrap();
                let result = complete(stack.grow(&signal, &mut guard, NEXT));
                if short {
                    assert!(matches!(result, Err(Fault::Capacity)));
                    assert_eq!(guard.used(Resource::Fuel), OLD + NEXT);
                    assert_eq!(guard.poll(&signal), Err(Stop::Cancelled));
                } else {
                    assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
                    assert_eq!(guard.used(Resource::Fuel), OLD + NEXT + OLD - 1);
                    assert_eq!(guard.poll(&signal), Err(Stop::Exhausted(Resource::Fuel)));
                }
                assert!(signal.is_cancelled());
                signal.check(&guard, NEXT, OLD);
            }
            assert_eq!(signal.0.last_drop.load(Relaxed), OLD);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// At the exact peak and copy cost, the old buffer drops on publication.
/// Cancellation from its destructor leaves the replacement fully charged.
#[test]
fn cancellation_after_swap() {
    for policy in [Policy::default(), Policy::permissive()] {
        for cancel in [false, true] {
            let signal = Provider(Arc::new(Trace {
                cancel_on_drop: if cancel { OLD } else { 0 },
                ..Trace::default()
            }));
            let mut budget = budget(&policy, OLD);
            {
                let mut guard = budget
                    .reserve_live(&signal, Resource::MemoryBytes, 0)
                    .unwrap();
                let mut stack = MatchStack::empty();
                complete(stack.grow(&signal, &mut guard, OLD)).unwrap();
                let result = complete(stack.grow(&signal, &mut guard, NEXT));
                if cancel {
                    assert!(matches!(result, Err(Fault::Cancelled)));
                } else {
                    result.unwrap();
                    assert_eq!(stack.frames(&signal, &mut guard).unwrap().len(), NEXT);
                }
                assert_eq!(signal.is_cancelled(), cancel);
                assert_eq!(guard.used(Resource::Fuel), OLD + NEXT + OLD);
                signal.check(&guard, OLD, NEXT);
            }
            assert_eq!(signal.0.last_drop.load(Relaxed), NEXT);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}
