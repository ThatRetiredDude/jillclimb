//! Lossless forwarding of pure operation failures to the embedding API.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::error::Error;
use std::str::ParseBoolError;
use std::sync::atomic::{AtomicUsize, Ordering};

use jillclimb::bytecode::BytecodeError;
use jillclimb::{
    BindingError, Budget, Capability, Fault, Host, Limit, Policy, Resource, SnapshotError, Stop,
    live,
};

#[derive(Default)]
struct CancelOnSecondPoll(AtomicUsize);

impl Host for CancelOnSecondPoll {
    type Error = ParseBoolError;

    fn cancelled(&self) -> bool {
        self.0.fetch_add(1, Ordering::Relaxed) == 1
    }
}

/// An uncharged poll leaves all counters untouched. Once a stop latches,
/// further polls and checks cannot replace it or call the host again.
#[test]
fn uncharged_poll() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(0));
        let host = CancelOnSecondPoll::default();
        let mut budget = Budget::new(&policy);
        assert_eq!(budget.poll(&host), Ok(()));
        let stop = budget.poll(&host).unwrap_err();
        assert_eq!(stop, Stop::Cancelled);
        assert_eq!(stop.fault::<Infallible>(), Fault::Cancelled);
        assert_eq!(budget.poll(&host), Err(stop));
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
        assert_eq!(host.0.load(Ordering::Relaxed), 2);
        for &resource in Resource::ALL {
            assert_eq!(budget.used(resource), 0);
        }

        let host = CancelOnSecondPoll::default();
        let mut budget = Budget::new(&policy);
        let stop = budget.spend(&host, Resource::Fuel, 1).unwrap_err();
        assert_eq!(stop, Stop::Exhausted(Resource::Fuel));
        assert_eq!(stop.fault::<Infallible>(), Fault::Exhausted(Resource::Fuel));
        assert_eq!(budget.poll(&host), Err(stop));
        assert_eq!(host.0.load(Ordering::Relaxed), 1);
    }
}

/// Both admission paths use the same guard. Even a nested request for
/// zero units polls cancellation and cannot take the outer reservation.
#[test]
fn live_reservation_cancellation_keeps_outer_charge() {
    let memory = Resource::MemoryBytes;
    for policy in [Policy::default(), Policy::permissive()] {
        let host = CancelOnSecondPoll::default();
        let mut budget = Budget::new(&policy);
        {
            let mut outer = budget.reserve(&host, live::MemoryBytes, 7).unwrap();
            assert_eq!(
                outer.reserve_live(&host, live::MemoryBytes, 0).unwrap_err(),
                Stop::Cancelled
            );
            assert_eq!(outer.used(memory), 7);
            assert_eq!(outer.storage_bytes(), 7);
        }
        assert_eq!(budget.used(memory), 0);
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
        assert_eq!(host.0.load(Ordering::Relaxed), 2);
    }
}

/// Keeping a compact reservation transfers exactly its charge. A failed
/// admission leaves that charge releasable and repeats its original cause.
#[test]
fn live_reservation_boundary_and_transfer() {
    let memory = Resource::MemoryBytes;
    for mut policy in [Policy::default(), Policy::permissive()] {
        for limit in [0, 7] {
            policy.set(memory, Limit::Finite(limit));
            let mut budget = Budget::new(&policy);
            let first = CancelOnSecondPoll::default();
            let second = CancelOnSecondPoll::default();
            budget
                .reserve_live(&first, live::MemoryBytes, limit)
                .unwrap()
                .keep();
            assert_eq!(
                budget
                    .reserve_live(&second, live::MemoryBytes, 1)
                    .unwrap_err(),
                Stop::Exhausted(memory)
            );
            assert_eq!(budget.used(memory), limit);
            budget
                .release::<Infallible>(live::MemoryBytes, limit)
                .unwrap();
            assert_eq!(budget.used(memory), 0);
            assert_eq!(
                budget.reserve(&first, live::MemoryBytes, 0).unwrap_err(),
                Fault::Exhausted(memory)
            );
            assert_eq!(first.0.load(Ordering::Relaxed), 1);
            assert_eq!(second.0.load(Ordering::Relaxed), 1);
        }
    }
}

/// Widening changes only the uninhabited host payload. Keep the specific
/// failure, redacted message and concrete source of each compact cause.
#[test]
fn preserve_causes() {
    assert!(size_of::<Fault<Infallible>>() <= size_of::<usize>());
    let bytecode = BytecodeError::ControlFlow;
    let capability = Capability::StringCompilation;
    let quota = Resource::VerifyWork;
    for (compact, expected) in [
        (Fault::Bytecode(bytecode), Fault::Bytecode(bytecode)),
        (
            Fault::MissingCapability(capability),
            Fault::MissingCapability(capability),
        ),
        (Fault::Cancelled, Fault::Cancelled),
        (Fault::Exhausted(quota), Fault::Exhausted(quota)),
        (Fault::Capacity, Fault::Capacity),
        (Fault::Overflow, Fault::Overflow),
        (Fault::InvalidState, Fault::InvalidState),
        (Fault::Unsupported, Fault::Unsupported),
    ] {
        let message = compact.to_string();
        let wide = compact.widen::<ParseBoolError>();
        assert_eq!(wide, expected);
        let remapped: Fault<Infallible> = wide.map_host(|_| panic!("unexpected conversion"));
        let wide = remapped.widen::<ParseBoolError>();
        assert_eq!(wide, expected);
        assert_eq!(wide.to_string(), message);
        if wide == Fault::Bytecode(bytecode) {
            assert_eq!(
                wide.source().unwrap().downcast_ref::<BytecodeError>(),
                Some(&bytecode)
            );
        } else {
            assert!(wide.source().is_none());
        }
    }
}

/// Forwarding a rejected authority request preserves its reason and
/// redacted message without substituting a guest exception or a host error.
#[test]
fn rejected_grant_preserves_its_cause() {
    let reason = BindingError::WrongArgument;
    let compact = Fault::SharedBinding(BindingError::WrongArgument);
    let message = compact.to_string();
    let wide = compact.widen::<ParseBoolError>();
    assert_eq!(wide.to_string(), message);
    assert_eq!(
        wide.source().unwrap().downcast_ref::<BindingError>(),
        Some(&reason)
    );
    assert_eq!(wide, Fault::SharedBinding(reason));
    let remapped: Fault<Infallible> = wide.map_host(|_| panic!("unexpected conversion"));
    let error = SnapshotError::<_, Infallible>::require_link(Err(remapped)).unwrap_err();
    assert_eq!(error.to_string(), message);
    assert!(matches!(
        error,
        SnapshotError::Fault(Fault::SharedBinding(BindingError::WrongArgument))
    ));
}

/// Adapting a binding error at the public boundary preserves the exact
/// reason and only widens an underlying fault.
#[test]
fn binding_adapts_only_faults() {
    for reason in [
        BindingError::Busy,
        BindingError::WrongKind,
        BindingError::Incompatible,
        BindingError::AlreadyBound,
        BindingError::PendingWait,
        BindingError::WrongArgument,
    ] {
        let message = reason.to_string();
        let wide: BindingError<Fault<ParseBoolError>> =
            reason.map_fault(|_: Fault<Infallible>| panic!("expected a binding reason"));
        assert_eq!(wide.reason().unwrap().to_string(), message);
    }
    let error = BindingError::Fault(Fault::<Infallible>::Capacity).map_fault(Fault::widen);
    let expected = Fault::<ParseBoolError>::Capacity;
    assert_eq!(
        error
            .source()
            .unwrap()
            .downcast_ref::<Fault<ParseBoolError>>(),
        Some(&expected)
    );
    assert_eq!(error.reason().unwrap_err(), expected);
}

/// Converting an owned provider error preserves its concrete cause and
/// redacted display. Compact interpreter faults can still widen in const code.
#[test]
fn provider_error_conversion() {
    const LIMIT: Fault<ParseBoolError> = Fault::Exhausted(Resource::Frames).widen();
    assert_eq!(LIMIT, Fault::Exhausted(Resource::Frames));
    let refusal = "invalid".parse::<bool>().unwrap_err();
    let mapped = Fault::Host(refusal).map_host(std::io::Error::other);
    assert_eq!(mapped.to_string(), "host failure");
    let cause = mapped
        .source()
        .unwrap()
        .downcast_ref::<std::io::Error>()
        .unwrap();
    assert!(cause.get_ref().unwrap().is::<ParseBoolError>());
}
