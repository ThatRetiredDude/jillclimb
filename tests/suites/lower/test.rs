#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::pending;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_bytecode::{CompileOptions, Constant, ConstantId, ImageHost, VerificationHost};
use jillclimb_lower::{LowerFrame, LowerHost, lower};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_syntax::{Id, Kind, Node, Span};

#[derive(Default)]
struct Storage {
    pause: Option<Request>,
    later_frame_count: Option<usize>,
    cancelled: Arc<AtomicBool>,
    retire: Option<Retire>,
}

impl Host for Storage {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl jillclimb_bytecode::PatternHost for Storage {
    type Error = <Self as Host>::Error;
    type PatternBuffer = Vec<jillclimb_bytecode::PatternSlot>;

    async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
        let mut rows = Vec::new();
        rows.try_reserve_exact(count)?;
        rows.resize_with(count, jillclimb_bytecode::PatternSlot::default);
        Ok(rows)
    }
}

impl ImageHost for Storage {
    type Error = <Self as Host>::Error;
    type BytecodeBuffer = Vec<u8>;
    async fn bytecode_buffer(&self, bytes: usize) -> Result<Self::BytecodeBuffer, Self::Error> {
        if self.pause == Some(Request::Code) {
            pending::<()>().await;
        }
        let mut code = Vec::new();
        code.try_reserve_exact(bytes)?;
        code.resize(bytes, 0);
        Ok(code)
    }
}

impl VerificationHost for Storage {
    type Error = <Self as Host>::Error;
    type VerificationSlots = Vec<jillclimb_bytecode::VerificationSlot>;

    async fn verification_slots(
        &self,
        count: usize,
    ) -> Result<Self::VerificationSlots, Self::Error> {
        let mut rows = Vec::new();
        rows.try_reserve_exact(count)?;
        rows.resize_with(count, jillclimb_bytecode::VerificationSlot::default);
        Ok(rows)
    }
}

impl LowerHost for Storage {
    type Error = <Self as Host>::Error;
    type LowerFrames = Frames;

    async fn lower_frames(&self, slots: usize) -> Result<Self::LowerFrames, Self::Error> {
        if self.pause == Some(Request::Frames) {
            pending::<()>().await;
        }
        let mut frames = Vec::new();
        let later = self.later_frame_count.unwrap_or(slots);
        frames.try_reserve_exact(slots.max(later))?;
        frames.resize(slots, LowerFrame::default());
        Ok(Frames {
            slots: frames,
            later,
            first: true,
            retire: self.retire.clone(),
        })
    }
}

struct Frames {
    slots: Vec<LowerFrame>,
    later: usize,
    first: bool,
    retire: Option<Retire>,
}

impl AsRef<[LowerFrame]> for Frames {
    fn as_ref(&self) -> &[LowerFrame] {
        &self.slots
    }
}

impl AsMut<[LowerFrame]> for Frames {
    fn as_mut(&mut self) -> &mut [LowerFrame] {
        if self.first {
            self.first = false;
        } else {
            self.slots.resize(self.later, LowerFrame::default());
        }
        &mut self.slots
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        match &self.retire {
            Some(Retire::Cancel(flag)) => flag.store(true, Relaxed),
            Some(Retire::Unwind) => panic!("retiring lowering frames"),
            None => {}
        }
    }
}

#[derive(Clone)]
enum Retire {
    Cancel(Arc<AtomicBool>),
    Unwind,
}

#[derive(Clone, Copy, PartialEq)]
enum Request {
    Frames,
    Code,
}

fn poll<F>(future: F) -> Poll<F::Output>
where
    F: Future,
{
    pin!(future).poll(&mut Context::from_waker(Waker::noop()))
}

fn append(
    nodes: &mut Vec<Node>,
    source: &str,
    kind: Kind,
    token: &str,
    children: &[usize],
) -> usize {
    let start = u32::try_from(source.find(token).unwrap()).unwrap();
    let end = start + u32::try_from(token.len()).unwrap();
    let index = nodes.len();
    let mut first_child = None;
    let mut subtree_start = u32::try_from(index).unwrap();
    for &child in children.iter().rev() {
        nodes[child].parent = Id::new(index);
        nodes[child].next = first_child;
        subtree_start = nodes[child].subtree_start;
        first_child = Id::new(child);
    }
    nodes.push(Node {
        kind,
        token: Span { start, end },
        first_child,
        subtree_start,
        ..Node::default()
    });
    index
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

/// Both storage requests observe cancellation while the host is still pending.
/// Dropping a pending future also releases every outstanding reservation.
#[test]
fn pending_allocations() {
    let options = CompileOptions::default();
    let nodes = [Node {
        kind: Kind::Script,
        ..Node::default()
    }];
    for policy in [Policy::default(), Policy::permissive()] {
        for request in [Request::Frames, Request::Code] {
            for cancel in [false, true] {
                let host = Storage {
                    pause: Some(request),
                    ..Storage::default()
                };
                let mut budget = Budget::new(&policy);
                {
                    let mut future = pin!(lower(&host, &mut budget, "", options, &nodes));
                    let mut cx = Context::from_waker(Waker::noop());
                    assert!(future.as_mut().poll(&mut cx).is_pending());
                    if cancel {
                        host.cancelled.store(true, Relaxed);
                        assert!(matches!(
                            future.as_mut().poll(&mut cx),
                            Poll::Ready(Err(Fault::Cancelled))
                        ));
                    }
                }
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
        }
    }
}

/// A host that changes the scratch length after reservation cannot lend
/// extra slots or truncate the worklist. Failure permits a clean retry.
#[test]
fn changed_frame_view() {
    let options = CompileOptions::default();
    let nodes = [Node {
        kind: Kind::Script,
        ..Node::default()
    }];
    for policy in [Policy::default(), Policy::permissive()] {
        for count in [0, 2] {
            let mut host = Storage {
                later_frame_count: Some(count),
                ..Storage::default()
            };
            let mut budget = Budget::new(&policy);
            assert!(matches!(
                poll(lower(&host, &mut budget, "", options, &nodes)),
                Poll::Ready(Err(Fault::Capacity))
            ));
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            host.later_frame_count = None;
            let Poll::Ready(Ok(program)) = poll(lower(&host, &mut budget, "", options, &nodes))
            else {
                panic!("retry failed")
            };
            assert_eq!(budget.used(Resource::MemoryBytes), program.byte_len());
        }
    }
}

/// Broken syntax links and spans must fail before emission. A mismatched `BigInt`
/// token fails emission. Both release provisional storage before retry.
#[test]
fn malformed_postorder_tree() {
    let source = include_str!("cases/malformed_postorder_tree.raw.js");
    let options = CompileOptions::default();
    let mut nodes = Vec::new();
    let a = append(&mut nodes, source, Kind::String, "'é'", &[]);
    let first = append(&mut nodes, source, Kind::ExpressionStatement, "", &[a]);
    let b = append(&mut nodes, source, Kind::String, "'b'", &[]);
    let last = append(&mut nodes, source, Kind::ExpressionStatement, "", &[b]);
    let root = append(&mut nodes, source, Kind::Script, "", &[first, last]);

    for policy in [Policy::default(), Policy::permissive()] {
        let mut host = Storage {
            pause: Some(Request::Code),
            ..Storage::default()
        };
        let mut budget = Budget::new(&policy);
        let mut reject = |edit: &dyn Fn(&mut [Node])| {
            let mut changed = nodes.clone();
            edit(&mut changed);
            let paid = budget.used(Resource::CompileWork);
            assert!(
                matches!(
                    poll(lower(&host, &mut budget, source, options, &changed)),
                    Poll::Ready(Err(Fault::InvalidState))
                ),
                "{changed:?}"
            );
            assert!(budget.used(Resource::CompileWork) > paid);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        };
        reject(&|n| n[first].first_child = Id::new(first));
        reject(&|n| n[first].parent = Id::new(a));
        reject(&|n| n[last].next = Id::new(first));
        reject(&|n| n[last].next = Id::new(nodes.len()));
        reject(&|n| n[a].parent = Id::new(last));
        reject(&|n| n[last].parent = None);
        reject(&|n| n[root].first_child = Id::new(last));
        reject(&|n| n[a].token.end = 2); // Inside the UTF-8 encoding of é.

        let mut changed = nodes.clone();
        changed[b].kind = Kind::BigInt;
        assert!(poll(lower(&host, &mut budget, source, options, &changed)).is_pending());
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        host.pause = None;
        let paid = budget.used(Resource::CompileWork);
        assert!(matches!(
            poll(lower(&host, &mut budget, source, options, &changed)),
            Poll::Ready(Err(Fault::InvalidState))
        ));
        assert!(budget.used(Resource::CompileWork) > paid);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);

        let Poll::Ready(Ok(program)) = poll(lower(&host, &mut budget, source, options, &nodes))
        else {
            panic!("retry failed")
        };
        for (index, expected) in [(0, 0xe9), (1, 0x62)] {
            let Some(Constant::String(text)) = program.constant(ConstantId(index)) else {
                panic!("missing string")
            };
            assert!(program.text(text).unwrap().eq([expected]));
        }
        assert_eq!(budget.used(Resource::MemoryBytes), program.byte_len());
    }
}

/// Subtree boundaries and root links are checked before the first host
/// request, even when ordinary lowering would never read those fields.
#[test]
fn reject_disconnected_subtrees_before_allocating_frames() {
    let host = Storage {
        pause: Some(Request::Frames),
        ..Storage::default()
    };
    let source = include_str!("cases/reject_disconnected_subtrees_before_allocating_frames.raw.js");
    let mut nodes = Vec::new();
    let a = append(&mut nodes, source, Kind::Number, "1", &[]);
    let first = append(&mut nodes, source, Kind::ExpressionStatement, "", &[a]);
    let b = append(&mut nodes, source, Kind::Number, "2", &[]);
    let last = append(&mut nodes, source, Kind::ExpressionStatement, "", &[b]);
    let root = append(&mut nodes, source, Kind::Script, "", &[first, last]);
    let mut budget = Budget::new(&Policy::permissive());
    let mut reject = |edit: &dyn Fn(&mut [Node])| {
        let mut changed = nodes.clone();
        edit(&mut changed);
        assert!(matches!(
            poll(lower(
                &host,
                &mut budget,
                source,
                CompileOptions::default(),
                &changed
            )),
            Poll::Ready(Err(Fault::InvalidState))
        ));
    };
    reject(&|n| n[root].parent = Id::new(root));
    reject(&|n| n[root].next = Id::new(first));
    reject(&|n| n[root].subtree_start = n[last].subtree_start);
    reject(&|n| n[last].subtree_start = n[first].subtree_start);
    reject(&|n| n[b].subtree_start = u32::MAX);
    reject(&|n| n[first].next = None);
    assert!(
        poll(lower(
            &host,
            &mut budget,
            source,
            CompileOptions::default(),
            &nodes
        ))
        .is_pending()
    );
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
    assert_eq!(budget.used(Resource::CompileWork), 1);
}

/// Adjacent strings and `BigInt` constants share the pool without exposing
/// padding as digits. All compile-work cutoffs release the provisional image.
#[test]
fn bigint_pool() {
    let source = include_str!("cases/bigint_pool.raw.js");
    let mut nodes = Vec::new();
    let mut statements = Vec::new();
    for (kind, token) in [
        (Kind::String, "'a'"),
        (Kind::BigInt, "0x0123_4567_89ab_cdefn"),
        (Kind::BigInt, "0n"),
        (Kind::String, "'b'"),
    ] {
        let value = append(&mut nodes, source, kind, token, &[]);
        statements.push(append(
            &mut nodes,
            source,
            Kind::ExpressionStatement,
            "",
            &[value],
        ));
    }
    append(&mut nodes, source, Kind::Script, "", &statements);
    let host = Storage::default();
    let options = CompileOptions::default();
    let mut policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let Poll::Ready(Ok(program)) = poll(lower(&host, &mut budget, source, options, &nodes)) else {
        panic!("lowering failed")
    };
    for (index, ch) in [(0, b'a'), (3, b'b')] {
        let Some(Constant::String(text)) = program.constant(ConstantId(index)) else {
            panic!("missing string")
        };
        assert_eq!(
            program.text(text).unwrap().collect::<Vec<_>>(),
            [u16::from(ch)]
        );
    }
    let Some(Constant::BigInt(wide)) = program.constant(ConstantId(1)) else {
        panic!("missing wide integer")
    };
    assert_eq!(
        program.limbs(wide).unwrap(),
        [0x89ab_cdef, 0x0123_4567].map(u32::to_le_bytes)
    );
    let Some(Constant::BigInt(zero)) = program.constant(ConstantId(2)) else {
        panic!("missing zero")
    };
    assert_eq!(program.limbs(zero).unwrap().len(), 0);
    for work in 0..budget.used(Resource::CompileWork) {
        policy.set(Resource::CompileWork, Limit::Finite(work));
        let mut budget = Budget::new(&policy);
        assert!(matches!(
            poll(lower(&host, &mut budget, source, options, &nodes)),
            Poll::Ready(Err(Fault::Exhausted(Resource::CompileWork)))
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// Raw trees cannot bypass the literal flag checks or request bytecode storage first.
#[test]
fn reject_invalid_regexp_flags() {
    let host = Storage {
        pause: Some(Request::Code),
        ..Storage::default()
    };
    let mut budget = Budget::new(&Policy::default());
    for source in [
        include_str!("cases/reject_invalid_regexp_flags.raw.js"),
        include_str!("cases/reject_invalid_regexp_flags_2.raw.js"),
        include_str!("cases/reject_invalid_regexp_flags_3.raw.js"),
        include_str!("cases/reject_invalid_regexp_flags_4.raw.js"),
    ] {
        let mut nodes = Vec::new();
        let pattern = append(&mut nodes, source, Kind::RegExp, source, &[]);
        let stmt = append(
            &mut nodes,
            source,
            Kind::ExpressionStatement,
            "",
            &[pattern],
        );
        append(&mut nodes, source, Kind::Script, "", &[stmt]);
        assert!(matches!(
            poll(lower(
                &host,
                &mut budget,
                source,
                CompileOptions::default(),
                &nodes
            )),
            Poll::Ready(Err(Fault::InvalidState))
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// Host frame teardown cannot commit unreturned code or erase earlier work.
#[test]
fn retiring_frames() {
    let source = include_str!("cases/empty.js");
    let options = CompileOptions::default();
    let nodes = [Node {
        kind: Kind::Script,
        ..Node::default()
    }];
    for policy in [Policy::default(), Policy::permissive()] {
        let mut host = Storage::default();
        let mut budget = Budget::new(&policy);
        let Poll::Ready(Ok(first)) = poll(lower(&host, &mut budget, source, options, &nodes))
        else {
            panic!("first lowering failed")
        };
        let work = budget.used(Resource::VerifyWork);
        host.retire = Some(Retire::Unwind);
        assert!(
            catch_unwind(AssertUnwindSafe(|| {
                poll(lower(&host, &mut budget, source, options, &nodes))
            }))
            .is_err()
        );
        assert_eq!(budget.used(Resource::MemoryBytes), first.byte_len());
        assert_eq!(budget.used(Resource::VerifyWork), work * 2);
        host.retire = None;
        let Poll::Ready(Ok(next)) = poll(lower(&host, &mut budget, source, options, &nodes)) else {
            panic!("retry failed")
        };
        assert_eq!(first.source(), next.source());
        host.retire = Some(Retire::Cancel(Arc::clone(&host.cancelled)));
        assert!(matches!(
            poll(lower(&host, &mut budget, source, options, &nodes)),
            Poll::Ready(Err(Fault::Cancelled))
        ));
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            first.byte_len() + next.byte_len()
        );
    }
}
