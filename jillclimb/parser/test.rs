#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::future::{Future, pending};
use std::io;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use parser::{Kind, Node, ParseError, ParseFrame, ParseHost, parse};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};

#[derive(Default)]
struct Storage {
    requests: Cell<usize>,
    fail_at: usize,
    mode: Mode,
    cancelled: Cell<bool>,
}

impl Storage {
    async fn slots<T>(&self, n: usize) -> io::Result<Vec<T>>
    where
        T: Default + Clone,
    {
        let index = self.requests.get() + 1;
        self.requests.set(index);
        if self.fail_at == index {
            match self.mode {
                Mode::Refuse => return Err(io::ErrorKind::OutOfMemory.into()),
                Mode::Short => return Ok(vec![T::default(); n - 1]),
                Mode::Suspend => pending::<()>().await,
            }
        }
        Ok(vec![T::default(); n])
    }
}

impl Host for Storage {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

impl ParseHost for Storage {
    type ParseNodes = Vec<Node>;
    type ParseFrames = Vec<ParseFrame>;
    async fn parse_nodes(&self, slots: usize) -> io::Result<Self::ParseNodes> {
        self.slots(slots).await
    }
    async fn parse_frames(&self, slots: usize) -> io::Result<Self::ParseFrames> {
        self.slots(slots).await
    }
}

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Refuse,
    Short,
    Suspend,
}

fn run<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    value
}

/// Binary precedence, source ranges and child order survive stack unwinding.
#[test]
fn arithmetic() {
    let source = "1 + 2 * 3;";
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let tree = run(parse(&host, &mut budget, source, false, false)).unwrap();
    let nodes = tree.nodes().unwrap();
    assert_eq!(
        nodes.iter().map(|n| n.kind).collect::<Vec<_>>(),
        [
            Kind::Number,
            Kind::Number,
            Kind::Number,
            Kind::Binary,
            Kind::Binary,
            Kind::ExpressionStatement,
            Kind::Script
        ]
    );
    assert_eq!(nodes[3].token.text(source), Some("*"));
    assert_eq!(nodes[4].span.text(source), Some("1 + 2 * 3"));
    assert_eq!(nodes[0].next.unwrap().index(), 3);
    assert_eq!(budget.used(Resource::HostOperations), 0);
    assert_eq!(budget.used(Resource::MemoryBytes), 8 * size_of::<Node>());
}

/// Deep nesting and destruction both use the host's flat storage.
#[test]
fn nesting() {
    let n = 10_000;
    let source = format!("{}1{}", "(".repeat(n), ")".repeat(n));
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::permissive());
    let tree = run(parse(&host, &mut budget, &source, false, false)).unwrap();
    assert_eq!(tree.nodes().unwrap().len(), n + 3);
}

/// Every initial request and growth can fail, suspend, be cancelled or
/// dropped without leaking reservations or exposing a partial tree.
#[test]
fn storage_failures() {
    let source = "(((((((((3)))))))))";
    for policy in [Policy::default(), Policy::permissive()] {
        let count = Storage::default();
        run(parse(
            &count,
            &mut Budget::new(&policy),
            source,
            false,
            false,
        ))
        .unwrap();
        assert!(count.requests.get() >= 4);
        for fail_at in 1..=count.requests.get() {
            for mode in [Mode::Refuse, Mode::Short, Mode::Suspend] {
                let host = Storage {
                    fail_at,
                    mode,
                    ..Storage::default()
                };
                let mut budget = Budget::new(&policy);
                {
                    let mut future = pin!(parse(&host, &mut budget, source, false, false));
                    let mut cx = Context::from_waker(Waker::noop());
                    let result = future.as_mut().poll(&mut cx);
                    match mode {
                        Mode::Refuse => assert!(matches!(
                            result,
                            Poll::Ready(Err(ParseError::Fault(Fault::Host(_))))
                        )),
                        Mode::Short => assert!(matches!(
                            result,
                            Poll::Ready(Err(ParseError::Fault(Fault::Capacity)))
                        )),
                        Mode::Suspend => {
                            assert!(result.is_pending());
                            host.cancelled.set(true);
                            assert!(matches!(
                                future.poll(&mut cx),
                                Poll::Ready(Err(ParseError::Fault(Fault::Cancelled)))
                            ));
                        }
                    }
                }
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
                assert_eq!(budget.used(Resource::HostOperations), 0);
                host.cancelled.set(false);
                run(parse(
                    &host,
                    &mut Budget::new(&policy),
                    source,
                    false,
                    false,
                ))
                .unwrap();
            }
            let host = Storage {
                fail_at,
                mode: Mode::Suspend,
                ..Storage::default()
            };
            let mut budget = Budget::new(&policy);
            assert!(
                pin!(parse(&host, &mut budget, source, false, false))
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            assert_eq!(budget.used(Resource::HostOperations), 0);
        }
    }
}

/// Source, work, live memory and host requests have independent inclusive
/// limits. Exhaustion is a terminal fault even under an otherwise open policy.
#[test]
fn boundaries() {
    let host = Storage::default();
    let source = "1 + 2 * 3;";
    let mut baseline = Budget::new(&Policy::permissive());
    run(parse(&host, &mut baseline, source, false, false)).unwrap();
    for (resource, bound) in [
        (Resource::SourceBytes, source.len()),
        (Resource::ParseWork, baseline.used(Resource::ParseWork)),
        (
            Resource::MemoryBytes,
            8 * (size_of::<Node>() + size_of::<ParseFrame>()),
        ),
        (Resource::HostOperations, 1),
    ] {
        for max in [0, bound - 1, bound] {
            let mut policy = Policy::permissive();
            policy.set(resource, Limit::Finite(max));
            let mut budget = Budget::new(&policy);
            let result = run(parse(&host, &mut budget, source, false, false));
            if max == bound {
                result.unwrap();
            } else {
                assert!(
                    matches!(result,Err(ParseError::Fault(Fault::Exhausted(r))) if r==resource)
                );
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
                assert_eq!(budget.used(Resource::HostOperations), 0);
            }
        }
    }
}
