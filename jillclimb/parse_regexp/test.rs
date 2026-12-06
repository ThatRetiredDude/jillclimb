#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::fmt;
use std::future::{Future, pending};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use parse_core::ParseError;
use parse_regexp::{PatternHost, PatternSlot, check};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use syntax::{Kind, Node, Span};

#[derive(Default)]
struct Storage {
    mode: Cell<Mode>,
    cancelled: Cell<bool>,
    requests: Cell<usize>,
}

impl Host for Storage {
    type Error = fmt::Error;
    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

impl PatternHost for Storage {
    type PatternBuffer = Vec<PatternSlot>;
    async fn regexp_pattern(&self, slots: usize) -> Result<Self::PatternBuffer, Self::Error> {
        self.requests.set(self.requests.get() + 1);
        match self.mode.get() {
            Mode::Allow => Ok(vec![PatternSlot::default(); slots]),
            Mode::Refuse => Err(fmt::Error),
            Mode::Invalid => Ok(Vec::new()),
            Mode::Suspend => pending().await,
        }
    }
}

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Allow,
    Refuse,
    Invalid,
    Suspend,
}

fn literal(start: u32, end: u32) -> Node {
    Node {
        kind: Kind::RegExp,
        token: Span { start, end },
        ..Node::default()
    }
}

fn finish<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(result) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    result
}

fn released(budget: &Budget) {
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert_eq!(budget.used(Resource::HostOperations), 0);
}

/// Unreachable literals have early errors. A single scratch allocation
/// serves every token, and a script without patterns requests none.
#[test]
fn check_all_literals() {
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    assert_eq!(
        finish(check(&host, &mut budget, "", &[Node::default()])),
        Ok(())
    );
    assert_eq!(host.requests.get(), 0);
    let source = "/./g; if (false) /(?<a>x)(?<a>y)/u";
    let nodes = [literal(0, 4), literal(17, 34)];
    assert_eq!(
        finish(check(&host, &mut budget, source, &nodes)),
        Err(ParseError::Syntax(17))
    );
    assert_eq!(host.requests.get(), 1);
    released(&budget);
    assert_eq!(
        finish(check(&host, &mut budget, "", &nodes)),
        Err(ParseError::Fault(Fault::InvalidState))
    );
    released(&budget);
}

/// Storage refusal and invalid capacity preserve the typed error,
/// refund live quotas and allow retry in both policies.
#[test]
fn refusal_and_retry() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        for (mode, expected) in [
            (
                Mode::Refuse,
                Err(ParseError::Fault(Fault::Host(fmt::Error))),
            ),
            (Mode::Invalid, Err(ParseError::Fault(Fault::Capacity))),
            (Mode::Allow, Ok(())),
        ] {
            host.mode.set(mode);
            assert_eq!(
                finish(check(&host, &mut budget, "/x/", &[literal(0, 3)])),
                expected
            );
            released(&budget);
        }
    }
}

/// Storage and work quotas use inclusive limits and cannot turn into syntax errors.
#[test]
fn boundaries() {
    let host = Storage::default();
    let nodes = [literal(0, 3)];
    let mut budget = Budget::new(&Policy::permissive());
    finish(check(&host, &mut budget, "/x/", &nodes)).unwrap();
    for (resource, needed) in [
        (Resource::ParseWork, budget.used(Resource::ParseWork)),
        (Resource::HostOperations, 1),
        (Resource::MemoryBytes, 10 * size_of::<PatternSlot>()),
    ] {
        for limit in [0, needed - 1, needed] {
            let mut policy = Policy::permissive();
            policy.set(resource, Limit::Finite(limit));
            let mut budget = Budget::new(&policy);
            let observed = finish(check(&host, &mut budget, "/x/", &nodes));
            if limit == needed {
                assert_eq!(observed, Ok(()));
            } else {
                assert_eq!(observed, Err(ParseError::Fault(Fault::Exhausted(resource))));
            }
            released(&budget);
        }
    }
}

/// Dropping a pending request or cancelling between polls returns both
/// reservations without refunding work, even under permissive limits.
#[test]
fn suspended_request() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        host.mode.set(Mode::Suspend);
        let mut budget = Budget::new(&policy);
        let nodes = [literal(0, 3)];
        let mut context = Context::from_waker(Waker::noop());
        for cancel in [false, true] {
            {
                let mut future = pin!(check(&host, &mut budget, "/x/", &nodes));
                assert!(future.as_mut().poll(&mut context).is_pending());
                if cancel {
                    host.cancelled.set(true);
                    assert_eq!(
                        future.as_mut().poll(&mut context),
                        Poll::Ready(Err(ParseError::Fault(Fault::Cancelled)))
                    );
                }
            }
            released(&budget);
            assert!(budget.used(Resource::ParseWork) > 0);
        }
    }
}
