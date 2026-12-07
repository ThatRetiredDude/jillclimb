//! Lossless forwarding of pure operation failures to the embedding API.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::error::Error;
use std::str::ParseBoolError;
use std::sync::atomic::{AtomicUsize, Ordering};

use jillclimb_interpreter::bytecode::BytecodeError;
use jillclimb_interpreter::{Budget, Capability, Fault, Host, Limit, Policy, Resource, Stop};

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
