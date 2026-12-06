#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::pending;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use bytecode::{CodeHost, CompileOptions, Constant, ConstantId};
use lower::{LowerFrame, LowerHost, lower};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use syntax::{Id, Kind, Node, Span};

#[derive(Default)]
struct Storage {
    pause_code: bool,
}

impl Host for Storage {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl CodeHost for Storage {
    type BytecodeBuffer = Vec<u8>;

    async fn bytecode_buffer(&self, bytes: usize) -> Result<Self::BytecodeBuffer, Self::Error> {
        if self.pause_code {
            pending::<()>().await;
        }
        let mut code = Vec::new();
        code.try_reserve_exact(bytes)?;
        code.resize(bytes, 0);
        Ok(code)
    }
}

impl LowerHost for Storage {
    type LowerFrames = Vec<LowerFrame>;

    async fn lower_frames(&self, slots: usize) -> Result<Self::LowerFrames, Self::Error> {
        let mut frames = Vec::new();
        frames.try_reserve_exact(slots)?;
        frames.resize(slots, LowerFrame::default());
        Ok(frames)
    }
}

fn poll<F>(future: F) -> Poll<F::Output>
where
    F: Future,
{
    pin!(future).poll(&mut Context::from_waker(Waker::noop()))
}

/// Nested unary expressions use one register and an explicit host stack.
#[test]
fn deep_unary() {
    let depth = 20_000_u32;
    let mut source = "!".repeat(usize::try_from(depth).unwrap());
    source.push('5');
    let mut nodes = vec![Node {
        kind: Kind::Number,
        token: Span {
            start: depth,
            end: depth + 1,
        },
        ..Node::default()
    }];
    for start in (0..depth).rev() {
        nodes.push(Node {
            kind: Kind::Unary,
            token: Span {
                start,
                end: start + 1,
            },
            first_child: Id::new(nodes.len() - 1),
            ..Node::default()
        });
    }
    for kind in [Kind::ExpressionStatement, Kind::Script] {
        nodes.push(Node {
            kind,
            first_child: Id::new(nodes.len() - 1),
            ..Node::default()
        });
    }
    let last = nodes.len() - 1;
    for (index, node) in nodes.iter_mut().take(last).enumerate() {
        node.parent = Id::new(index + 1);
    }
    let mut budget = Budget::new(&Policy::permissive());
    let Poll::Ready(Ok(program)) = poll(lower(
        &Storage::default(),
        &mut budget,
        &source,
        CompileOptions::default(),
        &nodes,
    )) else {
        panic!("lowering failed")
    };
    assert_eq!(program.layout().instructions, depth + 2);
    assert_eq!(program.layout().registers, 1);
    assert_eq!(budget.used(Resource::MemoryBytes), program.byte_len());
}

/// Dropping the future at the second storage request frees both reservations.
#[test]
fn drop_during_code_allocation() {
    let host = Storage { pause_code: true };
    let root = Node {
        kind: Kind::Script,
        ..Node::default()
    };
    let mut budget = Budget::new(&Policy::permissive());
    assert!(
        poll(lower(
            &host,
            &mut budget,
            "",
            CompileOptions::default(),
            &[root]
        ))
        .is_pending()
    );
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert_eq!(budget.used(Resource::HostOperations), 0);
}

/// A failed emission releases both allocations and keeps completed work charged.
#[test]
fn emission_exhaustion() {
    let root = Node {
        kind: Kind::Script,
        ..Node::default()
    };
    let mut policy = Policy::permissive();
    policy.set(Resource::CompileWork, Limit::Finite(1));
    let mut budget = Budget::new(&policy);
    assert!(matches!(
        poll(lower(
            &Storage::default(),
            &mut budget,
            "",
            CompileOptions::default(),
            &[root]
        )),
        Poll::Ready(Err(Fault::Exhausted(Resource::CompileWork)))
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert_eq!(budget.used(Resource::HostOperations), 0);
    assert_eq!(budget.used(Resource::CompileWork), 1);
}

/// Raw numeric spellings determine the radix, including Annex B octal integers.
#[test]
fn numeric_spellings() {
    for (source, expected) in [
        ("0123", 83.0),
        ("0128", 128.0),
        ("0o1_3", 11.0),
        ("0Xf_F", 255.0),
        ("0b10", 2.0),
        (".3e1", 3.0),
        ("9007199254740993", 9_007_199_254_740_992.0),
    ] {
        let nodes = [
            Node {
                kind: Kind::Number,
                token: Span {
                    start: 0,
                    end: u32::try_from(source.len()).unwrap(),
                },
                parent: Id::new(1),
                ..Node::default()
            },
            Node {
                kind: Kind::ExpressionStatement,
                first_child: Id::new(0),
                parent: Id::new(2),
                ..Node::default()
            },
            Node {
                kind: Kind::Script,
                first_child: Id::new(1),
                ..Node::default()
            },
        ];
        let mut budget = Budget::new(&Policy::default());
        let Poll::Ready(Ok(program)) = poll(lower(
            &Storage::default(),
            &mut budget,
            source,
            CompileOptions::default(),
            &nodes,
        )) else {
            panic!("lowering {source} failed")
        };
        assert_eq!(
            program.constant(ConstantId(0)),
            Some(Constant::Number(expected))
        );
    }
}
