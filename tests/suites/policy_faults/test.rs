//! The embedder sees the original fault even when later cleanup also fails.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error;
use std::fmt;
use std::future::{Future, ready};
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use jillclimb::{Budget, Capability, CompileError, Fault, Host, Limit, Policy, Resource, live};

struct Services;

impl Host for Services {
    type Error = fmt::Error;

    fn cancelled(&self) -> bool {
        false
    }
}

fn finish<T>(future: impl Future<Output = T>) -> T {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("ready service suspended"),
    }
}

/// Overflow of the local or enclosing reservation cannot take ownership of
/// a charge, refund existing bytes, or erase the first stop during cleanup.
#[test]
fn overflow_at_each_guard_boundary() {
    let bytes = Resource::MemoryBytes;
    for policy in [Policy::default(), Policy::permissive()] {
        for initial in [0, 1] {
            for reclaim in [true, false] {
                let mut meter = Budget::new(&policy);
                let mut outer = meter.reserve(&Services, live::MemoryBytes, 1).unwrap();
                let mut inner = outer
                    .reserve(&Services, live::MemoryBytes, initial)
                    .unwrap();
                let result = if reclaim {
                    inner.reclaim_storage(usize::MAX)
                } else {
                    inner.grow(&Services, usize::MAX)
                };
                assert_eq!(result, Err(Fault::Overflow));
                assert_eq!(inner.storage_bytes(), initial);
                assert_eq!(inner.used(bytes), 1 + initial);
                drop(inner);
                assert_eq!(outer.used(bytes), 1);
                outer.invalidate();
                drop(outer);
                assert_eq!(meter.used(bytes), 0);
                assert_eq!(meter.check(&Services), Err(Fault::Overflow));
            }
        }
    }
}

/// Replacing a borrowed meter is a type error. A plain release still
/// needs a runtime check against the protected balance of both guards.
#[test]
fn nested_release_preserves_protected_charges() {
    let bytes = Resource::MemoryBytes;
    for policy in [Policy::default(), Policy::permissive()] {
        let mut meter = Budget::new(&policy);
        let mut outer = meter.reserve(&Services, live::MemoryBytes, 2).unwrap();
        let mut inner = outer.reserve(&Services, live::MemoryBytes, 1).unwrap();
        assert_eq!(
            inner.release::<fmt::Error>(live::MemoryBytes, 1),
            Err(Fault::InvalidState)
        );
        assert_eq!(inner.used(bytes), 3);
        drop(inner);
        assert_eq!(outer.check(&Services), Err(Fault::InvalidState));
        assert_eq!(outer.used(bytes), 2);
        drop(outer);
        assert_eq!(meter.check(&Services), Err(Fault::InvalidState));
        assert_eq!(meter.used(bytes), 0);
    }
}

/// Embedding errors preserve a host's typed cause. Policy faults expose no
/// nested cause, and resource exhaustion stays terminal even during cleanup.
#[test]
fn embedding_error_sources() {
    use jillclimb::{NoStringCompilation, StringCompilationPermission};

    assert!(!NoStringCompilation.granted());
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let mut meter = Budget::new(&policy);
    let failure =
        finish(meter.host_call(&Services, || ready(Err::<(), _>(fmt::Error)))).unwrap_err();
    let wrapped = CompileError::from(failure);
    assert!(wrapped.to_string().starts_with("host failure"));
    let fault = wrapped.source().unwrap();
    assert!(fault.is::<Fault<fmt::Error>>());
    assert!(fault.source().unwrap().is::<fmt::Error>());
    meter.check(&Services).unwrap();
    let exhausted = meter.charge(&Services, Resource::Fuel, 1).unwrap_err();
    meter.invalidate();
    assert_eq!(
        meter.check(&Services),
        Err(Fault::Exhausted(Resource::Fuel))
    );
    for (fault, expected) in [
        (exhausted, "resource exhausted: Fuel"),
        (Fault::Cancelled, "cancelled"),
        (Fault::Capacity, "invalid host storage capacity"),
        (Fault::Overflow, "representation bound exceeded"),
        (Fault::InvalidState, "invalid interpreter state"),
        (Fault::Unsupported, "unsupported operation"),
        (
            Fault::MissingCapability(Capability::StringCompilation),
            "missing host capability: StringCompilation",
        ),
    ] {
        let wrapped = CompileError::from(fault);
        assert_eq!(wrapped.to_string(), expected);
        let cause = wrapped.source().unwrap();
        assert!(cause.is::<Fault<fmt::Error>>());
        assert!(cause.source().is_none());
    }
}

/// Overflow must stop the request before allocation. A malformed host
/// buffer must be dropped without transferring its temporary reservation.
#[test]
fn failed_transfer_drops_temporary_storage() {
    let bytes = Resource::MemoryBytes;
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(bytes, Limit::Unlimited);
        let mut meter = Budget::new(&policy);
        // Only the accounting limit is exercised. No backing store is needed.
        let mut guard = meter
            .reserve(&Services, live::MemoryBytes, usize::MAX)
            .unwrap();
        let slot = Arc::new(42_u8);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let request = || {
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            ready(Ok::<_, fmt::Error>([Arc::clone(&slot)]))
        };
        assert_eq!(
            finish(guard.extend_storage(&Services, 1, request)),
            Err(Fault::Overflow)
        );
        assert_eq!(Arc::strong_count(&slot), 1);
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert_eq!(guard.used(bytes), usize::MAX);
        drop(guard);
        assert_eq!(meter.used(bytes), 0);
        assert_eq!(meter.check(&Services), Err(Fault::Overflow));

        policy.set(bytes, Limit::Finite(size_of_val(&slot)));
        let mut fresh = Budget::new(&policy);
        let mut guard = fresh.reserve(&Services, live::MemoryBytes, 0).unwrap();
        assert_eq!(
            finish(guard.extend_storage(&Services, 0, request)),
            Err(Fault::Capacity)
        );
        assert_eq!(Arc::strong_count(&slot), 1);
        assert_eq!(guard.used(bytes), 0);
        let buffer = finish(guard.extend_storage(&Services, 1, request)).unwrap();
        assert!(Arc::ptr_eq(&buffer[0], &slot));
        assert_eq!(guard.used(bytes), size_of_val(&slot));
        drop(buffer);
        drop(guard);
        assert_eq!(Arc::strong_count(&slot), 1);
        assert_eq!(fresh.used(bytes), 0);
        fresh.check(&Services).unwrap();
    }
}
