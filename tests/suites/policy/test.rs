#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::error::Error;
use std::future::{Future, pending, poll_fn, ready};
use std::pin::pin;
use std::str::ParseBoolError;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_clock::{Clock, NoClock};
use jillclimb_entropy::{Entropy, NoEntropy};
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Limit, Policy, Resource, Stop};

struct Signal(AtomicBool);

impl Cancellation for Signal {
    fn is_cancelled(&self) -> bool {
        self.0.load(Relaxed)
    }
}

struct TestHost(bool);

impl Host for TestHost {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        self.0
    }
}

struct Cancellable(AtomicBool);

impl Host for Cancellable {
    type Error = ParseBoolError;

    fn cancelled(&self) -> bool {
        self.0.load(Relaxed)
    }
}

#[derive(Debug)]
struct Disjoint {
    read: [u8; 1],
    write: [u8; 1],
}

impl AsRef<[u8]> for Disjoint {
    fn as_ref(&self) -> &[u8] {
        &self.read
    }
}

impl AsMut<[u8]> for Disjoint {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.write
    }
}

#[derive(Debug)]
struct CancelView<'a> {
    cancel: &'a AtomicBool,
    on_read: bool,
    slot: [u8; 1],
}

impl AsRef<[u8]> for CancelView<'_> {
    fn as_ref(&self) -> &[u8] {
        self.cancel.store(self.on_read, Relaxed);
        &self.slot
    }
}

impl AsMut<[u8]> for CancelView<'_> {
    fn as_mut(&mut self) -> &mut [u8] {
        assert!(!self.cancel.load(Relaxed));
        self.cancel.store(true, Relaxed);
        &mut self.slot
    }
}

struct CancelOnDrop<'a>(&'a AtomicBool);

impl CancelOnDrop<'_> {
    fn cancelled(&self) -> bool {
        self.0.load(Relaxed)
    }
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

fn finish<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(result) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("expected immediate result");
    };
    result
}

/// Checking a required charge leaves usage unchanged. A failed check is
/// terminal even if no storage was requested.
#[test]
fn preflight_charge() {
    let host = TestHost(false);
    let work = Resource::ParseWork;
    let mut policy = Policy::permissive();
    policy.set(work, Limit::Finite(4));
    let mut budget = Budget::new(&policy);
    budget.charge(&host, work, 1).unwrap();
    assert_eq!(budget.check_charge(&host, work, 3), Ok(4));
    assert_eq!(budget.used(work), 1);
    assert_eq!(
        budget.check_charge(&host, work, 4),
        Err(Fault::Exhausted(work))
    );
    assert_eq!(budget.used(work), 1);
    assert_eq!(budget.check(&host), Err(Fault::Exhausted(work)));
}

/// Every quota has a finite default, an independent override, and inclusive bounds.
#[test]
fn all_boundaries() {
    let host = TestHost(false);
    for &resource in Resource::ALL {
        let mut policy = Policy::default();
        let Limit::Finite(bound) = policy.limit(resource) else {
            panic!("missing finite default");
        };
        let mut budget = Budget::new(&policy);
        budget.charge(&host, resource, bound).unwrap();
        assert_eq!(
            budget.charge(&host, resource, 1),
            Err(Fault::Exhausted(resource))
        );
        assert_eq!(budget.used(resource), bound);
        assert_eq!(
            budget.charge(&host, Resource::Fuel, 0),
            Err(Fault::Exhausted(resource))
        );
        policy.set(resource, Limit::Unlimited);
        Budget::new(&policy)
            .charge(&host, resource, bound + 1)
            .unwrap();

        let mut trusted = Policy::permissive();
        assert_eq!(trusted.limit(resource), Limit::Unlimited);
        trusted.set(resource, Limit::Finite(0));
        for &other in Resource::ALL {
            if resource != other {
                assert_eq!(policy.limit(other), Policy::default().limit(other));
                assert_eq!(trusted.limit(other), Limit::Unlimited);
            }
        }
        let mut budget = Budget::new(&trusted);
        budget.charge(&host, resource, 0).unwrap();
        assert_eq!(
            budget.charge(&host, resource, 1),
            Err(Fault::Exhausted(resource))
        );
    }
}

/// Cancellation still latches with all quotas removed. Only live gauges can be refunded.
#[test]
fn cancellation_and_cleanup() {
    let active = TestHost(false);
    for &resource in Resource::ALL {
        let mut budget = Budget::new(&Policy::permissive());
        budget.charge(&active, resource, 1).unwrap();
        if resource.is_live() {
            assert_eq!(budget.check(&TestHost(true)), Err(Fault::Cancelled));
            budget.release::<Infallible>(resource, 1).unwrap();
            assert_eq!(budget.used(resource), 0);
            assert_eq!(budget.check(&active), Err(Fault::Cancelled));
        } else {
            assert_eq!(
                budget.release::<Infallible>(resource, 1),
                Err(Fault::InvalidState)
            );
            assert_eq!(budget.used(resource), 1);
            assert_eq!(budget.check(&active), Err(Fault::InvalidState));
        }
    }
}

/// Overflow and invalid releases never wrap counters, even without optional limits.
#[test]
fn representation_bounds() {
    let active = TestHost(false);
    let mut budget = Budget::new(&Policy::permissive());
    budget.charge(&active, Resource::Fuel, usize::MAX).unwrap();
    assert_eq!(
        budget.charge(&active, Resource::Fuel, 1),
        Err(Fault::Overflow)
    );
    assert_eq!(budget.used(Resource::Fuel), usize::MAX);
    let mut budget = Budget::new(&Policy::permissive());
    assert_eq!(
        budget.release::<Infallible>(Resource::Frames, 1),
        Err(Fault::InvalidState)
    );
    assert_eq!(budget.used(Resource::Frames), 0);
}

/// Only reservations still owned by a guard are refunded during unwinding.
#[test]
fn nested_reservations() {
    let host = TestHost(false);
    let bytes = Resource::MemoryBytes;
    let mut budget = Budget::new(&Policy::default());
    {
        let mut outer = budget.reserve(&host, bytes, 2).unwrap();
        outer.reserve(&host, bytes, 5).unwrap().keep();
        let mut inner = outer.reserve(&host, bytes, 3).unwrap();
        assert_eq!(inner.used(bytes), 10);
        inner.charge(&host, Resource::Fuel, 12).unwrap();
        assert_eq!(
            inner.release::<Infallible>(bytes, 6),
            Err(Fault::InvalidState)
        );
    }
    assert_eq!(budget.used(bytes), 5);
    assert_eq!(budget.used(Resource::Fuel), 12);
    budget.release::<Infallible>(bytes, 5).unwrap();
    assert_eq!(budget.used(bytes), 0);
    assert_eq!(budget.check(&host), Err(Fault::InvalidState));
}

/// Refused requests and malformed buffers release the memory reservation.
/// A retry only charges for the accepted storage.
#[test]
fn refused_or_invalid_storage() {
    let host = Cancellable(AtomicBool::new(false));
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let error = finish(budget.storage(&host, 1, || {
            ready(Err::<[u32; 1], _>("".parse::<bool>().unwrap_err()))
        }))
        .unwrap_err();
        assert_eq!(error.to_string(), "host failure");
        assert!(error.source().unwrap().is::<ParseBoolError>());
        for slots in [0, 2] {
            assert_eq!(
                finish(budget.storage(&host, slots, || ready(Ok::<_, ParseBoolError>([42_u32]))))
                    .unwrap_err(),
                Fault::Capacity
            );
        }
        assert_eq!(
            finish(
                budget.storage(&host, 1, || ready(Ok::<_, ParseBoolError>(Disjoint {
                    read: [1],
                    write: [2]
                })))
            )
            .unwrap_err(),
            Fault::Capacity
        );
        let (buffer, guard) =
            finish(budget.storage(&host, 1, || ready(Ok::<_, ParseBoolError>([42_u32])))).unwrap();
        assert_eq!(buffer, [42]);
        assert_eq!(guard.used(Resource::MemoryBytes), 4);
        drop(guard);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// Zero limits and unrepresentable requests stop before invoking the host.
#[test]
fn denial_precedes_host_effects() {
    let host = TestHost(false);
    let calls = AtomicUsize::new(0);
    let start = || {
        calls.fetch_add(1, Relaxed);
        ready(Ok::<_, Infallible>([0_u32]))
    };
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(0));
    let mut budget = Budget::new(&policy);
    let error = finish(budget.storage(&host, 1, start)).unwrap_err();
    assert_eq!(error, Fault::Exhausted(Resource::MemoryBytes));
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    let mut budget = Budget::new(&Policy::permissive());
    assert_eq!(
        finish(budget.storage(&host, usize::MAX, start)).unwrap_err(),
        Fault::Overflow
    );
    assert_eq!(calls.load(Relaxed), 0);
}

/// Dropping a suspended request refunds all live reservations, never spent work.
#[test]
fn drop_during_storage() {
    let host = TestHost(false);
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        budget.charge(&host, Resource::Fuel, 7).unwrap();
        {
            let request = budget.storage(&host, 2, pending::<Result<[u32; 2], Infallible>>);
            assert!(
                pin!(request)
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::Fuel), 7);
        budget.check(&host).unwrap();
    }
}

/// Cancellation wins over a ready value and prevents polling a suspended
/// request again. Cleanup must work while the failure is latched.
#[test]
fn cancel_during_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        for suspend in [true, false] {
            let host = Cancellable(AtomicBool::new(false));
            let mut budget = Budget::new(&policy);
            {
                let mut request = pin!(budget.storage(&host, 1, || poll_fn(|_| {
                    assert!(!host.cancelled());
                    if suspend {
                        Poll::Pending
                    } else {
                        host.0.store(true, Relaxed);
                        Poll::Ready(Ok::<_, ParseBoolError>([1_u8]))
                    }
                })));
                let mut cx = Context::from_waker(Waker::noop());
                if suspend {
                    assert!(request.as_mut().poll(&mut cx).is_pending());
                    host.0.store(true, Relaxed);
                }
                assert!(matches!(
                    request.as_mut().poll(&mut cx),
                    Poll::Ready(Err(Fault::Cancelled))
                ));
            }
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            host.0.store(false, Relaxed);
            assert_eq!(budget.check(&host), Err(Fault::Cancelled));
        }
    }
}

/// Growth counts the old and new buffers together. Failure leaves preexisting
/// charges untouched, and an inner guard cannot release its parent's charge.
#[test]
fn resize_reservations() {
    let host = TestHost(false);
    let bytes = Resource::MemoryBytes;
    let mut policy = Policy::permissive();
    policy.set(bytes, Limit::Finite(12));
    let mut budget = Budget::new(&policy);
    {
        let mut parent = budget.reserve(&host, bytes, 3).unwrap();
        {
            let mut child = parent.reserve(&host, bytes, 3).unwrap();
            child.grow(&host, 6).unwrap();
            assert_eq!(child.used(bytes), 12);
            child.shrink::<Infallible>(3).unwrap();
            assert_eq!(child.used(bytes), 9);
            assert_eq!(child.grow(&host, 4), Err(Fault::Exhausted(bytes)));
            assert_eq!(child.used(bytes), 9);
            child.shrink::<Infallible>(5).unwrap();
        }
        assert_eq!(parent.used(bytes), 3);
    }
    assert_eq!(budget.used(bytes), 0);
    assert_eq!(budget.check(&host), Err(Fault::Exhausted(bytes)));

    let mut budget = Budget::new(&policy);
    {
        let mut parent = budget.reserve(&host, bytes, 3).unwrap();
        let mut child = parent.reserve(&host, bytes, 1).unwrap();
        assert_eq!(child.shrink::<Infallible>(2), Err(Fault::InvalidState));
        assert_eq!(child.used(bytes), 4);
    }
    assert_eq!(budget.used(bytes), 0);
    assert_eq!(budget.check(&host), Err(Fault::InvalidState));
}

/// A reservation can stage multiple arrays. Cancelling or refusing a later
/// request cannot refund earlier arrays or release the parent reservation.
#[test]
fn staged_storage() {
    let host = TestHost(false);
    let bytes = Resource::MemoryBytes;
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        {
            let mut parent = budget.reserve(&host, bytes, 1).unwrap();
            let (first, mut stage) =
                finish(parent.storage(&host, 1, || ready(Ok::<_, Infallible>([3_u32])))).unwrap();
            assert_eq!(stage.used(bytes), 5);
            {
                let request =
                    stage.extend_storage(&host, 2, pending::<Result<[u16; 2], Infallible>>);
                assert!(
                    pin!(request)
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
            }
            assert_eq!(
                finish(stage.extend_storage(&host, 2, || ready(Ok::<_, Infallible>([0_u16])))),
                Err(Fault::Capacity)
            );
            assert_eq!(stage.used(bytes), 5);

            let second =
                finish(stage.extend_storage(&host, 3, || ready(Ok::<_, Infallible>([7_u16; 3]))))
                    .unwrap();
            assert_eq!(first, [3]);
            assert_eq!(second, [7; 3]);
            assert_eq!(stage.used(bytes), 11);
            stage.keep();
            assert_eq!(parent.used(bytes), 11);
        }
        assert_eq!(budget.used(bytes), 10);
        budget.release::<Infallible>(bytes, 10).unwrap();
        budget.status::<Infallible>().unwrap();
        assert_eq!(budget.used(bytes), 0);
    }
}

/// An outer guard takes ownership of kept nested buffers without charging
/// twice at an exact limit. Only its own bytes are freed when it drops.
#[test]
fn reclaim_nested_storage() {
    let host = TestHost(false);
    let bytes = Resource::MemoryBytes;
    let mut policy = Policy::default();
    policy.set(bytes, Limit::Finite(10));
    for policy in [policy, Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        budget.charge(&host, bytes, 1).unwrap();
        {
            let mut parent = budget.reserve(&host, bytes, 2).unwrap();
            {
                let mut outer = parent.reserve(&host, bytes, 3).unwrap();
                outer.charge(&host, Resource::ParseWork, 7).unwrap();
                outer.reserve(&host, bytes, 4).unwrap().keep();
                outer.reclaim_storage::<Infallible>(4).unwrap();
                assert_eq!(outer.used(bytes), 10);
                assert_eq!(outer.storage_bytes(), Some(7));
            }
            assert_eq!(parent.used(bytes), 3);
        }
        assert_eq!(budget.used(bytes), 1);
        assert_eq!(budget.used(Resource::ParseWork), 7);
        budget.check(&host).unwrap();
    }
}

/// Reclaiming an already guarded or absent charge is terminal and atomic.
/// A work counter or a frame guard cannot be converted to a storage guard.
#[test]
fn reject_invalid_reclaims() {
    let host = TestHost(false);
    let bytes = Resource::MemoryBytes;
    for resource in [bytes, Resource::Frames] {
        let mut budget = Budget::new(&Policy::permissive());
        {
            let mut parent = budget.reserve(&host, bytes, 2).unwrap();
            let mut outer = parent.reserve(&host, resource, 1).unwrap();
            if resource == Resource::Frames {
                assert_eq!(outer.storage_bytes(), None);
            }
            assert_eq!(
                outer.reclaim_storage::<Infallible>(1),
                Err(Fault::InvalidState)
            );
        }
        assert_eq!(budget.used(bytes), 0);
        assert_eq!(budget.used(Resource::Frames), 0);
        assert_eq!(budget.check(&host), Err(Fault::InvalidState));
    }
    let mut budget = Budget::new(&Policy::permissive());
    let mut outer = budget.reserve(&host, bytes, 1).unwrap();
    assert_eq!(
        outer.reclaim_storage::<Infallible>(usize::MAX),
        Err(Fault::Overflow)
    );
    assert_eq!(outer.used(bytes), 1);
}

/// Growth respects representation bounds and peak memory. Rejecting
/// speculative doubling never stops an otherwise feasible request.
#[test]
fn growth_falls_back_to_exact_capacity() {
    let host = TestHost(false);
    let bytes = Resource::MemoryBytes;
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        budget.charge(&host, bytes, 8).unwrap();
        assert_eq!(budget.growth::<u16, Infallible>(4, 3, 12), Ok(4));
        assert_eq!(budget.growth::<u16, Infallible>(4, 5, 12), Ok(8));
        assert_eq!(budget.growth::<u16, Infallible>(4, 5, 7), Ok(5));
        assert_eq!(budget.growth::<u16, Infallible>(4, 12, 12), Ok(12));
        assert_eq!(
            budget.growth::<u16, Infallible>(4, 13, 12),
            Err(Fault::Overflow)
        );
        assert_eq!(budget.status::<Infallible>(), Err(Fault::Overflow));
        assert_eq!(budget.used(bytes), 8);
    }

    let mut policy = Policy::permissive();
    policy.set(bytes, Limit::Finite(18));
    let mut budget = Budget::new(&policy);
    budget.charge(&host, bytes, 8).unwrap();
    assert_eq!(budget.growth::<u16, Infallible>(4, 5, 12), Ok(5));
    assert_eq!(
        budget.growth::<u16, Infallible>(4, 6, 12),
        Err(Fault::Exhausted(bytes))
    );
    assert_eq!(budget.used(bytes), 8);
    let mut budget = Budget::new(&Policy::permissive());
    let current = (isize::MAX as usize / 2) + 1;
    budget.charge(&host, bytes, current).unwrap();
    assert_eq!(
        budget.growth::<u8, Infallible>(current, current + 1, usize::MAX),
        Ok(current + 1)
    );
    assert_eq!(
        budget.growth::<u8, Infallible>(current, usize::MAX, usize::MAX),
        Err(Fault::Overflow)
    );
}

/// When doubling is too expensive, growth uses at least half the
/// affordable spare capacity without exceeding the peak or spending it.
#[test]
fn growth_uses_available_headroom() {
    let host = TestHost(false);
    let current = 128usize;
    let required = current + 1;
    for spare in 0..current {
        let available = required + spare;
        let bytes = Resource::MemoryBytes;
        let peak = (current + available) * size_of::<u16>();
        let mut policy = Policy::default();
        policy.set(bytes, Limit::Finite(peak));
        let mut budget = Budget::new(&policy);
        let live = current * size_of::<u16>();
        budget.charge(&host, bytes, live).unwrap();
        let capacity = budget
            .growth::<u16, Infallible>(current, required, usize::MAX)
            .unwrap();
        assert!((required + spare.div_ceil(2)..=available).contains(&capacity));
        assert_eq!(budget.used(bytes), live);
        budget
            .charge(&host, bytes, capacity * size_of::<u16>())
            .unwrap();
    }
}

/// Even a permissive resource policy leaves nondeterministic services disabled.
#[test]
fn no_ambient_services() {
    let host = TestHost(false);
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        assert_eq!(
            finish(budget.host_call(&host, || NoClock::<Infallible>::DENIED.utc_millis())),
            Ok(None)
        );
        assert_eq!(
            finish(budget.host_call(&host, || NoEntropy::<Infallible>::DENIED.random_bits())),
            Ok(None)
        );
    }
}

/// Cancellation during host buffer validation prevents commitment and
/// stops before requesting another view, even if the capacity is valid.
#[test]
fn cancellation_in_storage_views() {
    for policy in [Policy::default(), Policy::permissive()] {
        for on_read in [true, false] {
            let host = Cancellable(AtomicBool::new(false));
            let mut budget = Budget::new(&policy);
            let error = finish(budget.storage(&host, 1, || {
                ready(Ok::<_, ParseBoolError>(CancelView {
                    cancel: &host.0,
                    on_read,
                    slot: [0],
                }))
            }))
            .unwrap_err();
            assert_eq!(error, Fault::Cancelled);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// A ready request can still cancel the operation in its destructor.
#[test]
fn cancellation_on_completion() {
    let host = Cancellable(AtomicBool::new(false));
    let mut budget = Budget::new(&Policy::permissive());
    let polled = AtomicBool::new(false);
    let result = finish(budget.host_call(&host, || {
        let marker = CancelOnDrop(&host.0);
        let polled = &polled;
        poll_fn(move |_| {
            polled.store(true, Relaxed);
            assert!(!marker.cancelled());
            Poll::Ready(Ok::<_, ParseBoolError>(()))
        })
    }));
    assert!(polled.load(Relaxed));
    assert_eq!(result, Err(Fault::Cancelled));
}

/// Cancellation inside a provider poll outranks its result. Cancellation
/// during later cleanup must latch without hiding an admitted refusal.
#[test]
fn cancellation_after_refusal() {
    for policy in [Policy::default(), Policy::permissive()] {
        for during_poll in [false, true] {
            let signal = Signal(AtomicBool::new(false));
            let mut budget = Budget::new(&policy);
            budget.spend(&signal, Resource::Fuel, 7).unwrap();
            let error = finish(budget.storage(&signal, 1, || {
                let marker = CancelOnDrop(&signal.0);
                poll_fn(move |_| {
                    assert!(!marker.cancelled());
                    if during_poll {
                        marker.0.store(true, Relaxed);
                    }
                    Poll::Ready(Err::<[u64; 1], _>("".parse::<bool>().unwrap_err()))
                })
            }))
            .unwrap_err();
            if during_poll {
                assert_eq!(error, Fault::Cancelled);
            } else {
                assert_eq!(error, Fault::Host("".parse::<bool>().unwrap_err()));
            }
            assert_eq!(budget.used(Resource::MemoryBytes), 0);

            assert_eq!(budget.used(Resource::Fuel), 7);
            assert!(signal.0.swap(false, Relaxed));
            assert_eq!(budget.poll(&signal), Err(Stop::Cancelled));
        }
    }
}

// One page of host-owned scratch lives across the suspension.
async fn staged_page() -> Result<[u8; 1], Infallible> {
    let page = [19u8; 4096];
    let mut first = true;
    poll_fn(|context| {
        if first {
            context.waker().wake_by_ref();
            first = false;
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    Ok([std::hint::black_box(&page)[7]])
}

/// A host may have its own state across a wait. The storage request
/// resumes and refunds its charge when released.
#[test]
fn bounded_staging_future() {
    let host = TestHost(false);
    let mut budget = Budget::new(&Policy::default());
    {
        let mut guard = budget.reserve(&host, Resource::MemoryBytes, 0).unwrap();
        {
            let mut request = pin!(guard.extend_storage(&host, 1, staged_page));
            let mut context = Context::from_waker(Waker::noop());
            assert!(request.as_mut().poll(&mut context).is_pending());
            assert_eq!(request.as_mut().poll(&mut context), Poll::Ready(Ok([19])));
        }
        assert_eq!(guard.storage_bytes(), Some(1));
    }
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// Synchronous charges and reservations share the first failure. Releasing
/// scratch refunds storage and leaves work already performed charged.
#[test]
fn synchronous_work_uses_the_same_meter() {
    let host = TestHost(false);
    let cancelled = TestHost(true);
    let work = Resource::VerifyWork;
    let scratch = Resource::MemoryBytes;
    for mut policy in [Policy::default(), Policy::permissive()] {
        for limit in [0, 3] {
            policy.set(work, Limit::Finite(limit));
            let mut budget = Budget::new(&policy);
            {
                let mut guard = budget.reserve(&host, scratch, 5).unwrap();
                assert_eq!(guard.check_charge(&host, work, limit), Ok(limit));
                assert_eq!(guard.used(work), 0);
                assert_eq!(guard.spend(&host, work, limit), Ok(()));
                assert_eq!(guard.spend(&host, work, 0), Ok(()));
                assert_eq!(guard.spend(&host, work, 1), Err(Stop::Exhausted(work)));
                assert_eq!(guard.check(&cancelled), Err(Fault::Exhausted(work)));
            }
            assert_eq!(budget.used(work), limit);
            assert_eq!(budget.used(scratch), 0);
            assert_eq!(budget.charge(&host, work, 0), Err(Fault::Exhausted(work)));
        }
        let mut budget = Budget::new(&policy);
        assert_eq!(budget.spend(&cancelled, work, 0), Err(Stop::Cancelled));
        assert_eq!(budget.check_charge(&host, work, 1), Err(Fault::Cancelled));
        assert_eq!(budget.used(work), 0);
    }
}

/// Unlimited work retains representation checks. Converting a small terminal
/// cause preserves its variant and message without host or guest data.
#[test]
fn synchronous_failures_are_small_and_lossless() {
    let host = TestHost(false);
    let mut budget = Budget::new(&Policy::permissive());
    let fuel = Resource::Fuel;
    assert_eq!(budget.spend(&host, fuel, usize::MAX), Ok(()));
    assert_eq!(budget.spend(&host, fuel, 1), Err(Stop::Overflow));
    assert_eq!(budget.used(fuel), usize::MAX);
    let mut invalid = Budget::new(&Policy::permissive());
    invalid.invalidate();
    assert_eq!(invalid.spend(&host, fuel, 0), Err(Stop::InvalidState));
    assert!(size_of::<Stop>() <= 4);
    for (stop, fault) in [
        (Stop::Cancelled, Fault::<Infallible>::Cancelled),
        (Stop::Exhausted(fuel), Fault::Exhausted(fuel)),
        (Stop::Overflow, Fault::Overflow),
        (Stop::InvalidState, Fault::InvalidState),
    ] {
        assert_eq!(stop.fault(), fault);
        assert_eq!(stop.to_string(), fault.to_string());
        assert!(stop.source().is_none());
    }
}

/// A cancellation provider needs no service grants or common host error.
/// Refusal and cancellation unwind nested charges while preserving spent fuel.
#[test]
fn independent_request_errors() {
    for policy in [Policy::default(), Policy::permissive()] {
        let signal = Signal(AtomicBool::new(false));
        let mut budget = Budget::new(&policy);
        budget.spend(&signal, Resource::Fuel, 3).unwrap();
        {
            let mut frame = budget.reserve_live(&signal, Resource::Frames, 1).unwrap();
            let (_, mut memory) =
                finish(frame.storage(&signal, 1, || ready(Ok::<_, Infallible>([41_u16])))).unwrap();
            let refusal = "".parse::<bool>().unwrap_err();
            assert!(matches!(
                finish(memory.extend_storage(&signal, 2, || ready(Err::<[u8; 2], _>(refusal)))),
                Err(Fault::Host(_))
            ));
            assert_eq!(memory.used(Resource::MemoryBytes), 2);
            let mut pending =
                pin!(memory.extend_storage(&signal, 1, pending::<Result<[u32; 1], Infallible>>));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(pending.as_mut().poll(&mut cx).is_pending());
            signal.0.store(true, Relaxed);
            assert_eq!(
                pending.as_mut().poll(&mut cx),
                Poll::Ready(Err(Fault::Cancelled))
            );
        }
        assert_eq!(budget.used(Resource::Fuel), 3);
        for resource in [Resource::Frames, Resource::MemoryBytes] {
            assert_eq!(budget.used(resource), 0);
        }
        signal.0.store(false, Relaxed);
        assert_eq!(budget.poll(&signal), Err(Stop::Cancelled));
    }
}
