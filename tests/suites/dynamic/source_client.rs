//! Meter guest source bytes without a parser, bytecode allocator or VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_guest_source::{DynamicHost, SourceAccess, reserve};
use jillclimb_policy::{Budget, Cancellation, Fault, Limit, Policy, Resource};

struct Pair;

impl DynamicHost for Pair {
    type Error = Infallible;
    type SourceBuffer = [u8; 2];

    async fn source_buffer(&self, bytes: usize) -> Result<[u8; 2], Infallible> {
        assert_eq!(bytes, 2);
        Ok([0; 2])
    }
}

#[derive(Default)]
struct Caller(AtomicUsize);

impl Cancellation for Caller {
    fn is_cancelled(&self) -> bool {
        false
    }
}

impl SourceAccess for Caller {
    type SourceError = Infallible;
    type Sources = Pair;

    fn source_provider(&self) -> &Pair {
        self.0.fetch_add(1, Relaxed);
        &Pair
    }
}

/// Each live quota is admitted before selection. The operation ends when
/// the bytes arrive, while the memory charge lasts as long as the lease.
#[test]
fn select_after_admission() {
    for policy in [Policy::default(), Policy::permissive()] {
        {
            let (resource, needed) = (Resource::MemoryBytes, 2);
            for cap in 0..=needed + 1 {
                let mut policy = policy.clone();
                policy.set(resource, Limit::Finite(cap));
                let mut budget = Budget::new(&policy);
                let host = Caller::default();
                {
                    let request = pin!(reserve(&host, &mut budget, 2));
                    let result = request.poll(&mut Context::from_waker(Waker::noop()));
                    if cap < needed {
                        assert!(
                            matches!(result, Poll::Ready(Err(Fault::Exhausted(r))) if r == resource)
                        );
                        assert_eq!(host.0.load(Relaxed), 0);
                    } else {
                        let Poll::Ready(Ok((bytes, lease))) = result else {
                            panic!("an admitted pair must arrive");
                        };
                        assert_eq!(bytes, [0; 2]);
                        assert_eq!(lease.used(Resource::MemoryBytes), 2);

                        assert_eq!(host.0.load(Relaxed), 1);
                    }
                }
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
        }
    }
}
