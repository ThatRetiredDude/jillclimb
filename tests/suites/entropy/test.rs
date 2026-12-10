//! An entropy consumer with no storage or other host services.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error;
use std::fmt;
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_entropy::{Entropy, EntropyHost, random};
use jillclimb_policy::{Budget, Cancellation, Fault, Limit, Policy, Resource};

#[derive(Default)]
struct Control {
    source: Source,
    lookups: AtomicUsize,
}

impl Cancellation for Control {
    fn is_cancelled(&self) -> bool {
        self.source.cancelled.load(Relaxed)
    }
}

impl EntropyHost<io::Error> for Control {
    type Entropy = Source;

    fn entropy(&self) -> &Source {
        self.lookups.fetch_add(1, Relaxed);
        &self.source
    }
}

#[derive(Default)]
struct Source {
    cancel_on_start: bool,
    cancelled: AtomicBool,
    polls: AtomicUsize,
}

impl Entropy for Source {
    type Error = Refusal;

    fn random_bits(&self) -> impl Future<Output = Result<Option<u64>, Refusal>> + Send {
        self.cancelled.store(self.cancel_on_start, Relaxed);
        async move {
            self.polls.fetch_add(1, Relaxed);
            Err(Refusal([11, 12, 13]))
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
struct Refusal([u64; 3]);

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("entropy refused")
    }
}

impl Error for Refusal {}

impl From<Refusal> for io::Error {
    fn from(cause: Refusal) -> Self {
        Self::other(cause)
    }
}

fn request<H, E>(host: &H, budget: &mut Budget) -> Result<f64, Fault<E>>
where
    H: Cancellation + EntropyHost<E>,
    E: Error + Send + 'static,
{
    fn movable(_: &impl Send) {}
    let mut future = pin!(random(host, budget));
    movable(&future);
    let Poll::Ready(result) = future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    else {
        panic!("unexpected suspension");
    };
    result
}

/// A narrow client preserves a distinct local service error through conversion.
#[test]
fn typed_refusal() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Control::default();
        let mut budget = Budget::new(&policy);
        let Err(Fault::Host(error)) = request(&host, &mut budget) else {
            panic!("expected typed service refusal");
        };
        assert_eq!(
            error.get_ref().unwrap().downcast_ref::<Refusal>(),
            Some(&Refusal([11, 12, 13]))
        );
        assert_eq!(host.lookups.load(Relaxed), 1);
        assert_eq!(host.source.polls.load(Relaxed), 1);
    }
}

/// Quota exhaustion precedes provider selection. Cancellation during future
/// construction prevents its first poll and remains terminal after cleanup.
#[test]
fn admission_and_cancellation() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut host = Control::default();
        host.source.cancel_on_start = true;
        {
            let quota = Resource::Fuel;
            let mut limited = policy.clone();
            limited.set(quota, Limit::Finite(0));
            let mut budget = Budget::new(&limited);
            assert!(
                matches!(request(&host, &mut budget), Err(Fault::Exhausted(actual)) if actual == quota)
            );
            assert_eq!(host.lookups.load(Relaxed), 0);
        }
        let mut budget = Budget::new(&policy);
        assert!(matches!(request(&host, &mut budget), Err(Fault::Cancelled)));
        host.source.cancelled.store(false, Relaxed);
        assert!(matches!(request(&host, &mut budget), Err(Fault::Cancelled)));
        assert_eq!(host.lookups.load(Relaxed), 1);
        assert_eq!(host.source.polls.load(Relaxed), 0);
    }
}
