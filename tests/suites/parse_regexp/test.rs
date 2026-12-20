#![forbid(unsafe_code)]
#![cfg(test)]

use std::fmt;
use std::future::{Future, pending};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_parse_core::{ParseError, RegExpSyntax};
use jillclimb_parse_regexp::{PatternHost, PatternSlot, check};
use jillclimb_policy::{Budget, Cancellation, Fault, Limit, Policy, Resource, Stop};
use jillclimb_syntax::{Kind, Node, Span};

#[derive(Default)]
struct Storage {
    mode: Mutex<Mode>,
    cancelled: Arc<AtomicBool>,
    requests: AtomicUsize,
}

impl Cancellation for Storage {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl PatternHost for Storage {
    type Error = fmt::Error;
    type PatternBuffer = Buffer;
    async fn regexp_pattern(&self, slots: usize) -> Result<Self::PatternBuffer, Self::Error> {
        self.requests.fetch_add(1, Relaxed);
        let mode = *self.mode.lock().unwrap();
        let (size, cancel) = match mode {
            Mode::Allow | Mode::Resize(_) => (slots, None),
            Mode::CancelOnDrop => (slots, Some(Arc::clone(&self.cancelled))),
            Mode::Refuse => return Err(fmt::Error),
            Mode::Invalid => (0, None),
            Mode::Suspend => return pending().await,
        };
        Ok(Buffer {
            cells: vec![PatternSlot::default(); size],
            cancel,
            mode,
            validated: false,
        })
    }
}

struct Buffer {
    cells: Vec<PatternSlot>,
    cancel: Option<Arc<AtomicBool>>,
    mode: Mode,
    validated: bool,
}

impl AsRef<[PatternSlot]> for Buffer {
    fn as_ref(&self) -> &[PatternSlot] {
        &self.cells
    }
}

impl AsMut<[PatternSlot]> for Buffer {
    fn as_mut(&mut self) -> &mut [PatternSlot] {
        if self.validated
            && let Mode::Resize(change) = self.mode
        {
            let count = self.cells.len().checked_add_signed(change).unwrap();
            self.cells.resize(count, PatternSlot::default());
        }
        self.validated = true;
        &mut self.cells
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Relaxed);
        }
    }
}

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Allow,
    CancelOnDrop,
    Refuse,
    Invalid,
    Resize(isize),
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
    assert_eq!(host.requests.load(Relaxed), 0);
    let source = include_str!("cases/check_all_literals.raw.js");
    let nodes = [literal(0, 4), literal(17, 34)];
    assert_eq!(
        finish(check(&host, &mut budget, source, &nodes)),
        Err(ParseError::RegExp {
            offset: 17,
            cause: RegExpSyntax::Pattern
        })
    );
    assert_eq!(host.requests.load(Relaxed), 1);
    released(&budget);
    assert_eq!(
        finish(check(&host, &mut budget, "", &nodes)),
        Err(ParseError::Fault(Fault::InvalidState))
    );
    released(&budget);
}

/// Refusal and invalid capacities at allocation or later use preserve
/// the typed error, refund live quotas and allow retry in both policies.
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
            (Mode::Resize(-1), Err(ParseError::Fault(Fault::Capacity))),
            (Mode::Resize(1), Err(ParseError::Fault(Fault::Capacity))),
            (Mode::Allow, Ok(())),
        ] {
            *host.mode.lock().unwrap() = mode;
            assert_eq!(
                finish(check(
                    &host,
                    &mut budget,
                    include_str!("cases/refusal_and_retry.raw.js"),
                    &[literal(0, 3)]
                )),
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
    finish(check(
        &host,
        &mut budget,
        include_str!("cases/refusal_and_retry.raw.js"),
        &nodes,
    ))
    .unwrap();
    for (resource, needed) in [
        (Resource::ParseWork, budget.used(Resource::ParseWork)),
        (Resource::MemoryBytes, 10 * size_of::<PatternSlot>()),
    ] {
        for limit in [0, needed - 1, needed] {
            let mut policy = Policy::permissive();
            policy.set(resource, Limit::Finite(limit));
            let mut budget = Budget::new(&policy);
            let observed = finish(check(
                &host,
                &mut budget,
                include_str!("cases/refusal_and_retry.raw.js"),
                &nodes,
            ));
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
        *host.mode.lock().unwrap() = Mode::Suspend;
        let mut budget = Budget::new(&policy);
        let nodes = [literal(0, 3)];
        let mut context = Context::from_waker(Waker::noop());
        for cancel in [false, true] {
            {
                let mut future = pin!(check(
                    &host,
                    &mut budget,
                    include_str!("cases/refusal_and_retry.raw.js"),
                    &nodes
                ));
                assert!(future.as_mut().poll(&mut context).is_pending());
                if cancel {
                    host.cancelled.store(true, Relaxed);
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

/// A cancellation signalled by releasing scratch storage takes precedence
/// over both successful parsing and a guest syntax error.
#[test]
fn cancelled_on_release() {
    for policy in [Policy::default(), Policy::permissive()] {
        for source in [
            include_str!("cases/cancelled_on_release.raw.js"),
            include_str!("cases/cancelled_on_release_2.raw.js"),
            include_str!("cases/cancelled_on_release_3.raw.js"),
            include_str!("cases/cancelled_on_release_4.raw.js"),
            include_str!("cases/cancelled_on_release_5.raw.js"),
        ] {
            let host = Storage::default();
            *host.mode.lock().unwrap() = Mode::CancelOnDrop;
            let mut budget = Budget::new(&policy);
            let token = literal(0, u32::try_from(source.len()).unwrap());
            assert_eq!(
                finish(check(&host, &mut budget, source, &[token])),
                Err(ParseError::Fault(Fault::Cancelled))
            );
            released(&budget);
            assert!(budget.used(Resource::ParseWork) > 0);
        }
    }
}

/// Work exhaustion in a later pattern stays terminal when release signals
/// cancellation. At the exact work bound cancellation beats the syntax error.
#[test]
fn late_error_keeps_first_stop() {
    for (source, cause) in [
        (
            include_str!("cases/late_error_keeps_first_stop.raw.js"),
            RegExpSyntax::UnclosedGroup,
        ),
        (
            include_str!("cases/late_error_keeps_first_stop_2.raw.js"),
            RegExpSyntax::Backreference,
        ),
    ] {
        let end = u32::try_from(source.len()).unwrap();
        let nodes = [literal(0, 3), literal(5, 14), literal(16, end)];
        for mut policy in [Policy::default(), Policy::permissive()] {
            let host = Storage::default();
            let mut budget = Budget::new(&policy);
            assert_eq!(
                finish(check(&host, &mut budget, source, &nodes)),
                Err(ParseError::RegExp { offset: 16, cause })
            );
            released(&budget);
            let total = budget.used(Resource::ParseWork);
            for (cap, expected) in [
                (total - 1, Fault::Exhausted(Resource::ParseWork)),
                (total, Fault::Cancelled),
            ] {
                let host = Storage::default();
                *host.mode.lock().unwrap() = Mode::CancelOnDrop;
                policy.set(Resource::ParseWork, Limit::Finite(cap));
                let mut budget = Budget::new(&policy);
                let result = finish(check(&host, &mut budget, source, &nodes));
                assert!(host.is_cancelled());
                assert_eq!(host.requests.load(Relaxed), 1);
                assert_eq!(budget.used(Resource::ParseWork), cap);
                assert_eq!(
                    budget.poll(&host).map_err(Stop::fault).as_ref(),
                    Err(&expected)
                );
                assert_eq!(result, Err(ParseError::Fault(expected)));
                released(&budget);
            }
        }
    }
}

/// A malformed braced suffix still pays for its final grammar step.
/// Only an adequately funded check can publish the typed syntax cause.
#[test]
fn quantifier_error_requires_full_work() {
    let host = Storage::default();
    let source = include_str!("cases/quantifier_error_requires_full_work.raw.js");
    let tokens = [literal(0, u32::try_from(source.len()).unwrap())];
    let mut budget = Budget::new(&Policy::permissive());
    let error = finish(check(&host, &mut budget, source, &tokens)).unwrap_err();
    released(&budget);
    assert_eq!(
        error,
        ParseError::RegExp {
            offset: 0,
            cause: RegExpSyntax::Quantifier
        }
    );
    assert_eq!(
        error.to_string(),
        "syntax error at byte 0: invalid quantifier"
    );
    let cause = std::error::Error::source(&error).unwrap();
    assert_eq!(
        cause.downcast_ref::<RegExpSyntax>(),
        Some(&RegExpSyntax::Quantifier)
    );
    let work = budget.used(Resource::ParseWork);
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::ParseWork, Limit::Finite(work - 1));
        let mut budget = Budget::new(&policy);
        assert_eq!(
            finish(check(&host, &mut budget, source, &tokens)),
            Err(ParseError::Fault(Fault::Exhausted(Resource::ParseWork)))
        );
        released(&budget);
        policy.set(Resource::ParseWork, Limit::Finite(work));
        let mut budget = Budget::new(&policy);
        assert_eq!(
            finish(check(&host, &mut budget, source, &tokens)).unwrap_err(),
            error
        );
        released(&budget);
    }
}

/// The longest spelling can use less space than a shorter pattern. Validate each
/// token even if their relative lengths change after sizing.
#[test]
fn shared_scratch_for_unequal_spellings() {
    let padded = format!(
        include_str!("cases/shared_scratch_for_unequal_spellings.js.in"),
        "0".repeat(512)
    );
    let dense = format!(
        include_str!("cases/shared_scratch_for_unequal_spellings_2.js.in"),
        "x".repeat(64)
    );
    for (first, second) in [(&padded, &dense), (&dense, &padded)] {
        let source = format!(
            include_str!("cases/shared_scratch_for_unequal_spellings_3.js.in"),
            first = first,
            second = second
        );
        let end = u32::try_from(first.len()).unwrap();
        let nodes = [
            literal(0, end),
            literal(end + 1, u32::try_from(source.len()).unwrap()),
        ];
        let bytes = (3 * dense.len() + 1) * size_of::<PatternSlot>();
        for mut policy in [Policy::default(), Policy::permissive()] {
            policy.set(Resource::MemoryBytes, Limit::Finite(bytes));
            let host = Storage::default();
            for (mode, expected) in [
                (Mode::Resize(-1), Err(ParseError::Fault(Fault::Capacity))),
                (Mode::Resize(1), Err(ParseError::Fault(Fault::Capacity))),
                (Mode::Allow, Ok(())),
            ] {
                let mut budget = Budget::new(&policy);
                *host.mode.lock().unwrap() = mode;
                assert_eq!(finish(check(&host, &mut budget, &source, &nodes)), expected);
                released(&budget);
            }
            assert_eq!(host.requests.load(Relaxed), 3);
            policy.set(Resource::MemoryBytes, Limit::Finite(bytes - 1));
            let mut budget = Budget::new(&policy);
            assert_eq!(
                finish(check(&host, &mut budget, &source, &nodes)),
                Err(ParseError::Fault(Fault::Exhausted(Resource::MemoryBytes)))
            );
            assert_eq!(host.requests.load(Relaxed), 3);
            released(&budget);
        }
    }
}
