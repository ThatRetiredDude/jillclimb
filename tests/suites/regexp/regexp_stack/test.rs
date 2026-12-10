//! Match scratch without any object, pattern or execution service.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::future::pending;
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_policy::{Budget, Cancellation, Fault, Limit, Policy, Resource};
use jillclimb_regexp::{Flags, Slot, capacity, parse};
use jillclimb_regexp_stack::{MatchAccess, MatchFrame, MatchHost, MatchStack};

#[derive(Default)]
struct Signals {
    provider: Frames,
    selections: AtomicUsize,
}

impl Cancellation for Signals {
    fn is_cancelled(&self) -> bool {
        false
    }
}

impl MatchAccess for Signals {
    type MatchError = io::Error;
    type MatchBuffer = Vec<MatchFrame>;
    type Matches = Frames;

    fn match_provider(&self) -> &Frames {
        self.selections.fetch_add(1, Relaxed);
        &self.provider
    }
}

#[derive(Default)]
enum Frames {
    #[default]
    Exact,
    Refused,
    Pending,
    Short,
}

impl MatchHost for Frames {
    type Error = io::Error;
    type MatchBuffer = Vec<MatchFrame>;

    async fn regexp_match(&self, slots: usize) -> io::Result<Vec<MatchFrame>> {
        let len = match self {
            Self::Exact => slots,
            Self::Refused => return Err(io::ErrorKind::PermissionDenied.into()),
            Self::Short => slots - 1,
            Self::Pending => pending().await,
        };
        let mut frames = Vec::new();
        frames.try_reserve_exact(len).map_err(io::Error::other)?;
        frames.resize(len, MatchFrame::default());
        Ok(frames)
    }
}

fn ready<F>(future: F) -> F::Output
where
    F: Future + Send,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected pending request")
    };
    value
}

/// Check admission before selection, including the exact one-frame boundary.
/// An invalid or unnecessary growth must leave the reservation untouched.
#[test]
fn admission() {
    for policy in [Policy::default(), Policy::permissive()] {
        for (resource, needed) in [
            (Resource::Fuel, 1),
            (Resource::MemoryBytes, size_of::<MatchFrame>()),
        ] {
            for limit in [0, needed - 1, needed] {
                let host = Signals::default();
                let mut policy = policy.clone();
                policy.set(resource, Limit::Finite(limit));
                let mut budget = Budget::new(&policy);
                {
                    let mut live = budget
                        .reserve_live(&host, Resource::MemoryBytes, 0)
                        .unwrap();
                    let mut stack = MatchStack::empty();
                    assert!(matches!(
                        ready(stack.grow(&host, &mut live, 0)),
                        Err(Fault::InvalidState)
                    ));
                    assert_eq!(live.used(Resource::Fuel), 0);
                    let result = ready(stack.grow(&host, &mut live, 1));
                    if limit == needed {
                        result.unwrap();
                        assert_eq!(host.selections.load(Relaxed), 1);
                        assert_eq!(live.storage_bytes(), Some(size_of::<MatchFrame>()));
                    } else {
                        assert!(matches!(result, Err(Fault::Exhausted(r)) if r == resource));
                        assert_eq!(host.selections.load(Relaxed), 0);
                        assert_eq!(live.storage_bytes(), Some(0));
                    }
                }
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
        }
    }
}

/// A failed or dropped replacement leaves the original captures and live
/// charge intact. The retry copies that prefix without refunding spent fuel.
#[test]
fn failed_growth_preserves_captures() {
    let source: Vec<_> = "(a+)(b)?".encode_utf16().collect();
    let input: Vec<_> = "xaaaab".encode_utf16().collect();
    let mut slots = vec![Slot::default(); capacity(source.len()).unwrap()];
    let pattern = parse(&source, Flags::default(), &mut slots, || {
        Ok::<_, Infallible>(())
    })
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut host = Signals::default();
        let mut budget = Budget::new(&policy);
        {
            let mut live = budget
                .reserve_live(&host, Resource::MemoryBytes, 0)
                .unwrap();
            let mut stack = MatchStack::empty();
            let found = ready(stack.run(&host, &mut live, &input, pattern, 0))
                .unwrap()
                .unwrap();
            assert_eq!(found.capture(0), Some(1..6));
            let saved = found.descriptor();
            let frames = stack.frames(&host, &mut live).unwrap();
            let len = frames.len();
            let bytes = size_of_val(frames);
            let fuel = live.used(Resource::Fuel);
            for mode in [Frames::Refused, Frames::Short, Frames::Pending] {
                host.provider = mode;
                {
                    let future = pin!(stack.grow(&host, &mut live, len + 1));
                    let result = future.poll(&mut Context::from_waker(Waker::noop()));
                    match host.provider {
                        Frames::Refused => assert!(
                            matches!(result, Poll::Ready(Err(Fault::Host(e))) if e.kind() == io::ErrorKind::PermissionDenied)
                        ),
                        Frames::Short => {
                            assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))))
                        }
                        Frames::Pending => assert!(result.is_pending()),
                        Frames::Exact => unreachable!(),
                    }
                }
                assert_eq!(live.used(Resource::MemoryBytes), bytes);
                assert_eq!(live.storage_bytes(), Some(bytes));

                assert_eq!(stack.frames(&host, &mut live).unwrap().len(), len);
            }
            host.provider = Frames::Exact;
            ready(stack.grow(&host, &mut live, len + 1)).unwrap();
            assert_eq!(live.used(Resource::MemoryBytes), 2 * bytes);
            assert_eq!(live.used(Resource::Fuel), fuel + 9 * len);
            let found = saved.bind(stack.frames(&host, &mut live).unwrap()).unwrap();
            assert_eq!(found.capture(1), Some(1..5));
            assert_eq!(found.capture(2), Some(5..6));
            assert!(
                ready(stack.run(&host, &mut live, &[], pattern, 0))
                    .unwrap()
                    .is_none()
            );
        }
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}
