//! Credit delivery to suspended tasks through the public host API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;
use std::task::{Context, Poll, Waker};
use std::thread;

use jillclimb_host::{RealmSlot, Wakes, run};
use jillclimb_interpreter::{FuelPump, FuelState, GrantError, PumpError, Request, Resource};

/// Partial credit stays parked. Only the current ticket can change the
/// allowance, and a grant at the exact maximum wakes just once.
#[test]
fn progress_and_admission() {
    let pump = FuelPump::<RealmSlot<FuelState>>::new();
    let request = Request {
        resource: Resource::MemoryBytes,
        minimum: NonZeroUsize::new(2).unwrap(),
        maximum: NonZeroUsize::MAX,
    };
    let wakes = Arc::new(Wakes::default());
    let waker = Waker::from(Arc::clone(&wakes));
    let mut cx = Context::from_waker(&waker);
    let mut task = pin!(pump.refill(request));
    assert!(pump.request().is_none());
    assert!(task.as_mut().poll(&mut cx).is_pending());
    let ticket = pump.request().unwrap();
    assert_eq!(ticket.request(), request);
    assert_eq!(run(pump.refill(request)), Err(PumpError::Busy));
    ticket.grant(NonZeroUsize::MIN).unwrap();
    assert_eq!(ticket.grant(NonZeroUsize::MIN), Err(GrantError::Stale));
    let ticket = pump.request().unwrap();
    let balance = ticket.request();
    assert_eq!(balance.minimum, NonZeroUsize::MIN);
    assert_eq!(balance.maximum.get(), usize::MAX - 1);
    assert_eq!(ticket.grant(NonZeroUsize::MAX), Err(GrantError::Overflow));
    assert_eq!(wakes.0.load(SeqCst), 0);
    ticket.grant(balance.maximum).unwrap();
    assert!(pump.request().is_none());
    assert_eq!(wakes.0.load(SeqCst), 1);
    assert_eq!(ticket.grant(NonZeroUsize::MIN), Err(GrantError::Stale));
    assert_eq!(task.poll(&mut cx), Poll::Ready(Ok(NonZeroUsize::MAX)));
    assert!(pump.request().is_none());
    let impossible = Request {
        maximum: NonZeroUsize::MIN,
        ..request
    };
    assert_eq!(run(pump.refill(impossible)), Err(PumpError::InvalidState));
}

/// Host diagnostics distinguish retrying with a fresh ticket from
/// reducing the size of a grant without depending on the exact wording.
#[test]
fn grant_failures_have_distinct_diagnostics() {
    let stale = GrantError::Stale.to_string();
    let overflow = GrantError::Overflow.to_string();
    assert!(!stale.is_empty());
    assert!(!overflow.is_empty());
    assert_ne!(stale, overflow);
}

/// Dropping a wait withdraws its waker, tickets and unclaimed grants.
/// An identical successor needs independent authorization.
#[test]
fn cancellation_withdraws_credit() {
    let pump = FuelPump::<RealmSlot<FuelState>>::default();
    let request = Request {
        resource: Resource::Fuel,
        minimum: NonZeroUsize::MIN,
        maximum: NonZeroUsize::MAX,
    };
    let wakes = Arc::new(Wakes::default());
    let waker = Waker::from(Arc::clone(&wakes));
    let mut cx = Context::from_waker(&waker);
    for fund in [false, true] {
        let ticket = {
            let mut task = pin!(pump.refill(request));
            assert!(task.as_mut().poll(&mut cx).is_pending());
            let ticket = pump.request().unwrap();
            if fund {
                ticket.grant(NonZeroUsize::MIN).unwrap();
            }
            ticket
        };
        assert!(pump.request().is_none());
        assert_eq!(ticket.grant(NonZeroUsize::MIN), Err(GrantError::Stale));
        let mut retry = pin!(pump.refill(request));
        assert!(retry.as_mut().poll(&mut cx).is_pending());
        assert_eq!(ticket.grant(NonZeroUsize::MIN), Err(GrantError::Stale));
        let before = wakes.0.load(SeqCst);
        pump.wake();
        assert_eq!(wakes.0.load(SeqCst), before + 1);
        assert!(retry.as_mut().poll(&mut cx).is_pending());
        pump.request().unwrap().grant(NonZeroUsize::MIN).unwrap();
        assert_eq!(retry.poll(&mut cx), Poll::Ready(Ok(NonZeroUsize::MIN)));
    }
    pump.wake();
    assert_eq!(wakes.0.load(SeqCst), 5);
}

/// Credit racing with executor migration is either ready on the second
/// poll or wakes the new executor. Exactly one grant commits.
#[test]
fn competing_grants_during_waker_change() {
    let pump = FuelPump::<RealmSlot<FuelState>>::new();
    let request = Request {
        resource: Resource::Fuel,
        minimum: NonZeroUsize::MIN,
        maximum: NonZeroUsize::MIN,
    };
    for _ in 0..64 {
        let a = Arc::new(Wakes::default());
        let b = Arc::new(Wakes::default());
        let first = Waker::from(Arc::clone(&a));
        let second = Waker::from(Arc::clone(&b));
        let mut cx = Context::from_waker(&second);
        let mut task = pin!(pump.refill(request));
        assert!(
            task.as_mut()
                .poll(&mut Context::from_waker(&first))
                .is_pending()
        );
        let ticket = pump.request().unwrap();
        let result = thread::scope(|scope| {
            let left = scope.spawn(|| ticket.grant(NonZeroUsize::MIN));
            let right = scope.spawn(|| ticket.grant(NonZeroUsize::MIN));
            let result = task.as_mut().poll(&mut cx);
            let grants = [left.join().unwrap(), right.join().unwrap()];
            assert!(grants.contains(&Ok(())));
            assert!(grants.contains(&Err(GrantError::Stale)));
            result
        });
        assert_eq!(a.0.load(SeqCst) + b.0.load(SeqCst), 1);
        if result.is_pending() {
            assert_eq!(b.0.load(SeqCst), 1);
            assert_eq!(task.poll(&mut cx), Poll::Ready(Ok(NonZeroUsize::MIN)));
        } else {
            assert_eq!(result, Poll::Ready(Ok(NonZeroUsize::MIN)));
        }
    }
}
