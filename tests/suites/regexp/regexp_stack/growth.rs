//! Observe both sides of a matcher scratch replacement.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_policy::{Budget, Cancellation, Fault, Limit, OwnedBudget, Policy, Resource, Stop};
use jillclimb_regexp_stack::{MatchFrame, MatchHost, MatchStack};

const OLD: usize = 257;
const NEXT: usize = OLD + 1;

struct Provider(Arc<Trace>);

impl Provider {
    fn check(&self, stack: &mut MatchStack<'_, Frames>, released: usize, retained: usize) {
        let bytes = retained * size_of::<MatchFrame>();
        assert_eq!(self.0.last_drop.load(Relaxed), released);
        assert_eq!(stack.storage_bytes(), bytes);
        assert_eq!(stack.budget().used(Resource::MemoryBytes), bytes);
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
        if self.checked && self.trace.pulse.load(Relaxed) == self.slots.len() {
            self.trace.cancelled.store(true, Relaxed);
        }
        &self.slots
    }
}

impl AsMut<[MatchFrame]> for Frames {
    fn as_mut(&mut self) -> &mut [MatchFrame] {
        if self.trace.pulse.load(Relaxed) == self.slots.len() {
            self.trace.cancelled.store(false, Relaxed);
        }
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
        assert_ne!(
            self.slots.len(),
            self.trace.unwind_on_drop,
            "retired frames"
        );
        if self.trace.cancel_on_drop == self.slots.len() {
            self.trace.cancelled.store(true, Relaxed);
        }
    }
}

#[derive(Default)]
struct Trace {
    short: bool,
    pulse: AtomicUsize,
    unwind_on_drop: usize,
    cancel_on_drop: usize,
    cancelled: AtomicBool,
    last_drop: AtomicUsize,
}

fn budget(policy: &Policy, copy_fuel: usize) -> OwnedBudget {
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
                let mut stack = MatchStack::new(&signal, &mut budget).unwrap();
                complete(stack.grow(&signal, OLD)).unwrap();
                let result = complete(stack.grow(&signal, NEXT));
                if short {
                    assert!(matches!(result, Err(Fault::Capacity)));
                    assert_eq!(stack.budget().used(Resource::Fuel), OLD + NEXT);
                    assert_eq!(stack.budget().poll(&signal), Err(Stop::Cancelled));
                } else {
                    assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
                    assert_eq!(stack.budget().used(Resource::Fuel), OLD + NEXT + OLD - 1);
                    assert_eq!(
                        stack.budget().poll(&signal),
                        Err(Stop::Exhausted(Resource::Fuel))
                    );
                }
                assert!(signal.is_cancelled());
                signal.check(&mut stack, NEXT, OLD);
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
                let mut stack = MatchStack::new(&signal, &mut budget).unwrap();
                complete(stack.grow(&signal, OLD)).unwrap();
                let result = complete(stack.grow(&signal, NEXT));
                if cancel {
                    assert!(matches!(result, Err(Fault::Cancelled)));
                } else {
                    result.unwrap();
                    assert_eq!(stack.frames(&signal).unwrap().0.len(), NEXT);
                }
                assert_eq!(signal.is_cancelled(), cancel);
                assert_eq!(stack.budget().used(Resource::Fuel), OLD + NEXT + OLD);
                signal.check(&mut stack, OLD, NEXT);
            }
            assert_eq!(signal.0.last_drop.load(Relaxed), NEXT);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Exchanging two populated stacks carries each reservation with its buffer.
#[test]
fn growth_follows_the_original_payer() {
    for policy in [Policy::default(), Policy::permissive()] {
        let provider = Provider(Arc::new(Trace::default()));
        let mut first = budget(&policy, OLD);
        let mut second = budget(&policy, OLD);
        let mut left = MatchStack::new(&provider, &mut first).unwrap();
        let mut right = MatchStack::new(&provider, &mut second).unwrap();
        complete(left.grow(&provider, OLD)).unwrap();
        complete(right.grow(&provider, OLD)).unwrap();
        std::mem::swap(&mut left, &mut right);
        complete(left.grow(&provider, NEXT)).unwrap();
        provider.check(&mut left, OLD, NEXT);
        provider.check(&mut right, OLD, OLD);
        drop((left, right));
        assert_eq!(first.used(Resource::Fuel), OLD);
        assert_eq!(second.used(Resource::Fuel), OLD + NEXT + OLD);
        assert_eq!(first.used(Resource::MemoryBytes), 0);
        assert_eq!(second.used(Resource::MemoryBytes), 0);
    }
}

/// Catching retirement leaves only the committed frames protected and usable.
#[test]
fn unwind_after_swap() {
    let provider = Provider(Arc::new(Trace {
        unwind_on_drop: OLD,
        ..Trace::default()
    }));
    let mut budget = budget(&Policy::default(), OLD);
    let mut stack = MatchStack::new(&provider, &mut budget).unwrap();
    complete(stack.grow(&provider, OLD)).unwrap();
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        complete(stack.grow(&provider, NEXT))
    }));
    failure.unwrap_err();
    assert_eq!(stack.frames(&provider).unwrap().0.len(), NEXT);
    provider.check(&mut stack, OLD, NEXT);
    assert_eq!(stack.budget().used(Resource::Fuel), OLD + NEXT + OLD);
    drop(stack);
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// A mutable view could clear cancellation raised by its preceding read.
#[test]
fn stop_between_frame_views() {
    for policy in [Policy::default(), Policy::permissive()] {
        for retained in [true, false] {
            let signal = Provider(Arc::new(Trace::default()));
            let mut budget = budget(&policy, OLD);
            {
                let mut stack = MatchStack::new(&signal, &mut budget).unwrap();
                complete(stack.grow(&signal, OLD)).unwrap();
                if retained {
                    signal.0.pulse.store(OLD, Relaxed);
                    assert!(matches!(stack.frames(&signal), Err(Fault::Cancelled)));
                    signal.check(&mut stack, 0, OLD);
                    assert_eq!(stack.budget().used(Resource::Fuel), OLD);
                } else {
                    signal.0.pulse.store(NEXT, Relaxed);
                    assert!(matches!(
                        complete(stack.grow(&signal, NEXT)),
                        Err(Fault::Cancelled)
                    ));
                    signal.check(&mut stack, NEXT, OLD);
                    assert_eq!(stack.budget().used(Resource::Fuel), OLD + NEXT);
                }
                assert!(signal.is_cancelled());
                signal.0.cancelled.store(false, Relaxed);
                assert_eq!(stack.budget().poll(&signal), Err(Stop::Cancelled));
            }
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}
