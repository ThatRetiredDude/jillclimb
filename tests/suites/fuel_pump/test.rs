//! Credit delivery to suspended tasks through the public host API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;
use std::task::{Context, Poll, Waker};
use std::thread;

use jillclimb::{FuelPump, GrantError, PumpError, Refillable, Request};
use jillclimb_host::{RealmFuel, Wakes, run};

/// Partial credit stays parked. Only the current ticket can change the
/// allowance, and a grant at the exact maximum wakes just once.
#[test]
fn progress_and_admission() {
    let pump = FuelPump::<RealmFuel>::new();
    let request = Request::shortfall(Refillable::MemoryBytes, 0, 2).unwrap();
    let wakes = Arc::new(Wakes::default());
    let waker = Waker::from(Arc::clone(&wakes));
    let mut cx = Context::from_waker(&waker);
    let mut task = pin!(pump.refill(request));
    assert!(pump.request().is_none());
    assert!(task.as_mut().poll(&mut cx).is_pending());
    let ticket = pump.request().unwrap();
    assert_eq!(ticket.request(), request);
    assert_eq!(run(pump.refill(request)), Err(PumpError::Busy));
    pump.request().unwrap().grant(NonZeroUsize::MIN).unwrap();
    assert_eq!(ticket.grant(NonZeroUsize::MIN), Err(GrantError::Stale));
    let ticket = pump.request().unwrap();
    let balance = ticket.request();
    assert_eq!(balance.minimum(), NonZeroUsize::MIN);
    assert_eq!(balance.maximum().get(), usize::MAX - 1);
    assert_eq!(
        pump.request().unwrap().grant(NonZeroUsize::MAX),
        Err(GrantError::Overflow)
    );
    assert_eq!(wakes.0.load(SeqCst), 0);
    pump.request().unwrap().grant(balance.maximum()).unwrap();
    assert!(pump.request().is_none());
    assert_eq!(wakes.0.load(SeqCst), 1);
    assert_eq!(ticket.grant(NonZeroUsize::MIN), Err(GrantError::Stale));
    // A cancellation wake racing the completed grant cannot wake the task twice
    // or discard credit before the executor observes it.
    pump.wake();
    assert_eq!(wakes.0.load(SeqCst), 1);
    assert_eq!(task.poll(&mut cx), Poll::Ready(Ok(NonZeroUsize::MAX)));
    assert!(pump.request().is_none());
    assert!(Request::shortfall(Refillable::Fuel, usize::MAX, usize::MAX).is_none());
    assert!(Request::shortfall(Refillable::Fuel, 1, 0).is_none());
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
    let pump = FuelPump::<RealmFuel>::default();
    let request = Request::shortfall(Refillable::Fuel, 0, 1).unwrap();
    let wakes = Arc::new(Wakes::default());
    let waker = Waker::from(Arc::clone(&wakes));
    let mut cx = Context::from_waker(&waker);
    for fund in [false, true] {
        let (ticket, stale) = {
            let mut task = pin!(pump.refill(request));
            assert!(task.as_mut().poll(&mut cx).is_pending());
            let ticket = pump.request().unwrap();
            let stale = pump.request().unwrap();
            if fund {
                pump.request().unwrap().grant(NonZeroUsize::MIN).unwrap();
            }
            (ticket, stale)
        };
        assert!(pump.request().is_none());
        assert_eq!(ticket.grant(NonZeroUsize::MIN), Err(GrantError::Stale));
        let mut retry = pin!(pump.refill(request));
        assert!(retry.as_mut().poll(&mut cx).is_pending());
        assert_eq!(stale.grant(NonZeroUsize::MIN), Err(GrantError::Stale));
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
    let pump = FuelPump::<RealmFuel>::new();
    let request = Request::shortfall(Refillable::Fuel, usize::MAX - 1, usize::MAX).unwrap();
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
        let other = pump.request().unwrap();
        let result = thread::scope(|scope| {
            let left = scope.spawn(|| ticket.grant(NonZeroUsize::MIN));
            let right = scope.spawn(|| other.grant(NonZeroUsize::MIN));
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

/// Granting part of a shortfall is equivalent to starting with that
/// much more credit. Extra capacity depends only on the original target.
#[test]
fn partial_grants_preserve_capacity() {
    let bounds = [0, 1, 2, usize::MAX / 2, usize::MAX - 1, usize::MAX];
    for allowance in bounds {
        for target in bounds {
            let kind = Refillable::MemoryBytes;
            let Some(request) = Request::shortfall(kind, allowance, target) else {
                assert!(target <= allowance);
                continue;
            };
            assert_eq!(request.minimum().get(), target - allowance);
            assert_eq!(request.maximum().get(), usize::MAX - allowance);
            for amount in bounds.into_iter().filter_map(NonZeroUsize::new) {
                let remaining = request.remaining(amount);
                if let Some(total) = allowance.checked_add(amount.get()) {
                    assert_eq!(remaining.unwrap(), Request::shortfall(kind, total, target));
                } else {
                    assert_eq!(remaining, Err(jillclimb::ExcessGrant));
                }
            }
        }
    }
}

/// A host that unwinds after editing must not orphan a registration or
/// lose the only wakeup for a committed grant or cancellation.
#[cfg(panic = "unwind")]
#[test]
fn interrupted_host_update() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;

    static INTERRUPT: AtomicBool = AtomicBool::new(false);
    struct Interrupt;
    impl jillclimb::FuelLock for Interrupt {
        type Slot<S: Send> = Mutex<S>;

        fn occupied<S>(state: S) -> Mutex<S>
        where
            S: Send,
        {
            Mutex::new(state)
        }

        fn with<S, T>(slot: &Mutex<S>, edit: impl FnOnce(&mut S) -> T) -> T
        where
            S: Send,
        {
            let result = edit(&mut slot.lock().unwrap());
            assert!(!INTERRUPT.swap(false, SeqCst), "interrupted after edit");
            result
        }
    }

    let pump = FuelPump::<Interrupt>::new();
    let request = Request::shortfall(Refillable::Fuel, 0, 1).unwrap();
    let wakes = Arc::new(Wakes::default());
    let waker = Waker::from(Arc::clone(&wakes));
    let mut cx = Context::from_waker(&waker);
    INTERRUPT.store(true, SeqCst);
    catch_unwind(AssertUnwindSafe(|| {
        pin!(pump.refill(request)).poll(&mut cx)
    }))
    .unwrap_err();
    assert!(pump.request().is_none());

    let mut task = pin!(pump.refill(request));
    assert!(task.as_mut().poll(&mut cx).is_pending());
    INTERRUPT.store(true, SeqCst);
    catch_unwind(|| pump.wake()).unwrap_err();
    assert_eq!(wakes.0.load(SeqCst), 1);
    assert!(task.as_mut().poll(&mut cx).is_pending());
    let ticket = pump.request().unwrap();
    INTERRUPT.store(true, SeqCst);
    catch_unwind(|| ticket.grant_minimum()).unwrap_err();
    assert_eq!(wakes.0.load(SeqCst), 2);
    assert_eq!(task.poll(&mut cx), Poll::Ready(Ok(NonZeroUsize::MIN)));
}
