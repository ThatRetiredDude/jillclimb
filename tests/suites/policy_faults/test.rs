//! The embedder sees the original fault even when later cleanup also fails.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error;
use std::fmt;
use std::future::{Future, ready};
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use jillclimb_interpreter::{
    Budget, Capability, CompileError, Fault, Host, Limit, Policy, Resource,
};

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
                let mut outer = meter.reserve(&Services, bytes, 1).unwrap();
                let mut inner = outer.reserve(&Services, bytes, initial).unwrap();
                let result = if reclaim {
                    inner.reclaim_storage(usize::MAX)
                } else {
                    inner.grow(&Services, usize::MAX)
                };
                assert_eq!(result, Err(Fault::Overflow));
                assert_eq!(inner.storage_bytes(), Some(initial));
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

/// A non-memory reservation must reject storage before invoking the host.
/// Cumulative work cannot enter the refundable reservation path at all.
#[test]
fn resource_kinds_are_not_interchangeable() {
    for policy in [Policy::default(), Policy::permissive()] {
        for &resource in Resource::ALL {
            if resource == Resource::MemoryBytes {
                continue;
            }
            let mut meter = Budget::new(&policy);
            meter.charge(&Services, resource, 1).unwrap();
            if resource.is_live() {
                let mut guard = meter.reserve(&Services, resource, 1).unwrap();
                let mut called = false;
                let result = finish(guard.extend_storage(&Services, 1, || {
                    called = true;
                    ready(Ok([0u8]))
                }));
                assert_eq!(result, Err(Fault::InvalidState));
                assert!(!called);
                assert_eq!(guard.used(resource), 2);
            } else {
                assert_eq!(
                    meter.reserve(&Services, resource, 0).unwrap_err(),
                    Fault::InvalidState
                );
            }
            assert_eq!(meter.check(&Services), Err(Fault::InvalidState));
            assert_eq!(meter.used(resource), 1);
            assert_eq!(meter.used(Resource::MemoryBytes), 0);
        }
    }
}

/// If a caller replaces the underlying meter, cleanup must fail closed on
/// underflow without refunding charges that cannot cover the enclosing guard.
#[test]
fn nested_cleanup_detects_inconsistent_accounting() {
    let bytes = Resource::MemoryBytes;
    for policy in [Policy::default(), Policy::permissive()] {
        let mut meter = Budget::new(&policy);
        let mut outer = meter.reserve(&Services, bytes, 2).unwrap();
        let mut inner = outer.reserve(&Services, bytes, 1).unwrap();
        *inner = Budget::new(&policy);
        inner.charge(&Services, bytes, 1).unwrap();
        drop(inner);
        assert_eq!(outer.check(&Services), Err(Fault::InvalidState));
        assert_eq!(outer.used(bytes), 1);
        drop(outer);
        assert_eq!(meter.check(&Services), Err(Fault::InvalidState));
        assert_eq!(meter.used(bytes), 1);
    }
}

/// Embedding errors preserve a host's typed cause. Policy faults expose no
/// nested cause, and resource exhaustion stays terminal even during cleanup.
#[test]
fn embedding_error_sources() {
    assert!(!Services.allow_string_compilation());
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
    assert_eq!(meter.used(Resource::HostOperations), 0);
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

/// A host that replaces a borrowed meter can make a new allocation fit the
/// meter but overflow the old reservation. Reject the transfer, drop the
/// buffer and preserve the first failure through both guards' cleanup.
#[test]
fn failed_transfer_drops_temporary_storage() {
    let bytes = Resource::MemoryBytes;
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(bytes, Limit::Unlimited);
        let mut meter = Budget::new(&policy);
        // This creates only a logical reservation. The host allocates one slot.
        let mut guard = meter.reserve(&Services, bytes, usize::MAX).unwrap();
        *guard = Budget::new(&policy);
        let slot = Arc::new(42_u8);
        let request = || ready(Ok([Arc::clone(&slot)]));
        assert_eq!(
            finish(guard.extend_storage(&Services, 1, request)),
            Err(Fault::Overflow)
        );
        assert_eq!(Arc::strong_count(&slot), 1);
        assert_eq!(guard.used(bytes), 0);
        assert_eq!(guard.used(Resource::HostOperations), 0);
        drop(guard);
        assert_eq!(meter.check(&Services), Err(Fault::Overflow));

        policy.set(bytes, Limit::Finite(size_of_val(&slot)));
        let mut fresh = Budget::new(&policy);
        let mut guard = fresh.reserve(&Services, bytes, 0).unwrap();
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
