//! Publication of intrinsic promises, captured executors and native reactions.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::pending;
use std::io;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_environment::{Environments, EvaluationTarget};
use jillclimb_heap::{FreshPromise, Heap, HeapHost, HeapSlot, ObjectKind, OwnedHeap, ScopeOwner};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_jobs::{Callbacks, Capture, Function, Job, OwnedJobs, Reactions, Settlement};
use jillclimb_policy::{Budget, Fault, Host, Policy, Resource};
use jillclimb_promise_objects::{Capability, DisposalOutput, Functions, attach, completed};
use jillclimb_value::{CodeId, ObjectId, Value};

#[derive(Default)]
struct Store {
    mode: Mutex<Mode>,
    cancelled: AtomicBool,
}

impl Host for Store {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl HeapHost for Store {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, count: usize) -> io::Result<Self::HeapSlots> {
        let mode = *self.mode.lock().unwrap();
        let count = match mode {
            Mode::Exact => count,
            Mode::Short => count - 1,
            Mode::Long => count + 1,
            Mode::Refuse => return Err(io::ErrorKind::OutOfMemory.into()),
            Mode::Suspend | Mode::Cancel => pending().await,
        };
        Ok(vec![HeapSlot::default(); count])
    }

    async fn string_units(&self, _: usize) -> io::Result<Self::StringUnits> {
        panic!("unneeded string storage")
    }
}

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Exact,
    Short,
    Long,
    Refuse,
    Suspend,
    Cancel,
}

fn full_heap<H>(host: &H, budget: &mut Budget) -> OwnedHeap<H>
where
    H: HeapHost,
{
    let mut heap = Heap::new();
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 1;
    ready(heap.reserve(host, budget, slots, 0)).unwrap();
    heap.initialize_roots(host, budget).unwrap();
    let proto = heap
        .create_object(host, budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::PromisePrototype, proto)
        .unwrap();
    heap
}

fn callback_heap(budget: &mut Budget) -> OwnedHeap<Local> {
    let mut heap = full_heap(&Local, budget);
    ready(heap.reserve(&Local, budget, 16, 10)).unwrap();
    let prototype = heap
        .create_object(&Local, budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::FunctionPrototype, prototype)
        .unwrap();
    heap
}

fn module(budget: &mut Budget, owner: ScopeOwner, id: ObjectId) -> EvaluationTarget {
    let mut env = Environments::<Local>::new();
    env.link_module_heap(budget, owner).unwrap();
    ready(env.reserve(&Local, budget, 1)).unwrap();
    let scope = env.nest_module(&Local, budget, 7).unwrap();
    env.start_module(&Local, budget, scope, 7, id).unwrap();
    env.evaluation_target(budget, scope, CodeId(7)).unwrap()
}

/// Equal object numbers on another payer cannot issue callbacks for this result.
#[test]
fn module_result_requires_its_payer() {
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = callback_heap(&mut budget);
    let prototype = heap.intrinsic(Intrinsic::PromisePrototype).unwrap();
    let promise = jillclimb_promise_objects::new_promise(&Local, &mut budget, &mut heap, prototype)
        .unwrap()
        .promise();
    let owner = heap.scope_owner(&budget).unwrap();
    let mut peer = Budget::new(&policy);
    let other = callback_heap(&mut peer).scope_owner(&peer).unwrap();
    let wrong = module(&mut peer, other, promise);
    let before = heap.slot_count().unwrap();
    assert!(matches!(
        ready(Capability::module(&Local, &mut budget, &mut heap, wrong)),
        Err(Fault::InvalidState)
    ));
    let wrong = module(&mut peer, other, promise);
    assert!(matches!(
        ready(Capability::module(&Local, &mut peer, &mut heap, wrong)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.slot_count().unwrap(), before);
    let start = module(&mut budget, owner, promise);
    let cap = ready(Capability::module(&Local, &mut budget, &mut heap, start)).unwrap();
    assert_eq!(cap.promise, promise);
    assert_ne!(cap.callbacks.resolve, cap.callbacks.reject);
}

/// An equal-numbered pending promise in a second heap is not the module result.
#[test]
fn module_result_requires_the_linked_heap() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = callback_heap(&mut budget);
    let mut peer = callback_heap(&mut budget);
    let mut promise = |h: &mut Heap<Local>| {
        let proto = h.intrinsic(Intrinsic::PromisePrototype).unwrap();
        jillclimb_promise_objects::new_promise(&Local, &mut budget, h, proto)
            .unwrap()
            .promise()
    };
    let id = promise(&mut heap);
    assert_eq!(id, promise(&mut peer));
    let mut env = Environments::<Local>::new();
    env.link_module_heap(&budget, heap.scope_owner(&budget).unwrap())
        .unwrap();
    ready(env.reserve(&Local, &mut budget, 2)).unwrap();
    let a = env.nest_module(&Local, &mut budget, 12).unwrap();
    let b = env.nest_module(&Local, &mut budget, 23).unwrap();
    env.start_module(&Local, &mut budget, b, 23, id).unwrap();
    let code = CodeId(23);
    let target = env.evaluation_target(&mut budget, b, code).unwrap();
    let unrelated = Budget::new(&Policy::default());
    peer.scope_owner(&budget).unwrap();
    let origin = heap.current_results(&budget).unwrap();
    assert_eq!(
        target.check::<std::fmt::Error>(&budget, origin, a, code),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        target.check::<std::fmt::Error>(&budget, origin, b, CodeId(12)),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        target.check::<std::fmt::Error>(&unrelated, origin, b, code),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        target.check::<std::fmt::Error>(&budget, origin, b, code),
        Ok(())
    );
    assert_eq!(
        target.check::<std::fmt::Error>(&budget, peer.current_results(&budget).unwrap(), b, code),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        env.link_module_heap(&budget, peer.scope_owner(&budget).unwrap()),
        Err(Fault::InvalidState)
    );
    let before = peer.slot_count().unwrap();
    let fuel = budget.used(Resource::Fuel);
    assert!(matches!(
        ready(Capability::module(&Local, &mut budget, &mut peer, target)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(peer.slot_count().unwrap(), before);
    let retry = env.evaluation_target(&mut budget, b, code).unwrap();
    let cap = ready(Capability::module(&Local, &mut budget, &mut heap, retry)).unwrap();
    assert_eq!(cap.promise, id);
}

/// Reject an invalid handle before growing the heap. A successful
/// publication uses the intrinsic prototype and preserves the reason.
/// A module cannot attach resolving functions to that prototype or reopen
/// a settled promise.
#[test]
fn settlement() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = full_heap(&host, &mut budget);
    let proto = heap.intrinsic(Intrinsic::PromisePrototype).unwrap();
    let before = heap.slot_count().unwrap();
    let owner = heap.scope_owner(&budget).unwrap();
    let start = module(&mut budget, owner, proto);
    assert!(matches!(
        ready(Capability::module(&host, &mut budget, &mut heap, start)),
        Err(Fault::InvalidState)
    ));
    let invalid = Value::Object(ObjectId::new(before));
    assert!(matches!(
        ready(completed(&host, &mut budget, &mut heap, Err(invalid))),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.slot_count().unwrap(), before);
    let reason = Value::Object(proto);
    for (result, expected) in [
        (Ok(()), Settlement::Fulfilled(Value::Undefined)),
        (Err(reason), Settlement::Rejected(reason)),
    ] {
        let id = ready(completed(&host, &mut budget, &mut heap, result)).unwrap();
        let start = module(&mut budget, owner, id);
        assert!(matches!(
            ready(Capability::module(&host, &mut budget, &mut heap, start)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.prototype(id).unwrap(), Some(proto));
        let ObjectKind::Promise(promise) = heap.kind(id).unwrap() else {
            panic!("missing intrinsic promise");
        };
        assert_eq!(promise.result(), Some(expected));
    }
    assert_eq!(heap.slot_count().unwrap(), before + 2);
    assert_eq!(budget.used(Resource::Jobs), 0);
}

/// Failed or cancelled host growth publishes no object or reservation.
/// Cancellation remains terminal. Other attempts can retry on the same heap.
#[test]
fn growth() {
    for policy in [Policy::default(), Policy::permissive()] {
        for mode in [
            Mode::Short,
            Mode::Long,
            Mode::Refuse,
            Mode::Suspend,
            Mode::Cancel,
        ] {
            let host = Store::default();
            let mut budget = Budget::new(&policy);
            let mut heap = full_heap(&host, &mut budget);
            let before = heap.slot_count().unwrap();
            let memory = budget.used(Resource::MemoryBytes);
            *host.mode.lock().unwrap() = mode;
            {
                let mut task = pin!(completed(&host, &mut budget, &mut heap, Ok(())));
                let mut cx = Context::from_waker(Waker::noop());
                let result = task.as_mut().poll(&mut cx);
                match mode {
                    Mode::Short | Mode::Long => {
                        assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))));
                    }
                    Mode::Refuse => {
                        assert!(matches!(result, Poll::Ready(Err(Fault::Host(error)))
                            if error.kind() == io::ErrorKind::OutOfMemory));
                    }
                    Mode::Suspend => assert!(result.is_pending()),
                    Mode::Cancel => {
                        assert!(result.is_pending());
                        host.cancelled.store(true, Relaxed);
                        assert!(matches!(
                            task.as_mut().poll(&mut cx),
                            Poll::Ready(Err(Fault::Cancelled))
                        ));
                        host.cancelled.store(false, Relaxed);
                    }
                    Mode::Exact => unreachable!(),
                }
            }
            assert_eq!(heap.slot_count().unwrap(), before);
            assert_eq!(budget.used(Resource::MemoryBytes), memory);
            *host.mode.lock().unwrap() = Mode::Exact;
            let result = ready(completed(&host, &mut budget, &mut heap, Ok(())));
            if matches!(mode, Mode::Cancel) {
                assert!(matches!(result, Err(Fault::Cancelled)));
            } else {
                assert_eq!(result.unwrap().index(), before);
            }
        }
    }
}

/// Rejecting the source or payer must roll back the staged handler.
/// Projecting even one ready job would permanently stop the foreign payer.
#[test]
fn invalid_source_rolls_back_the_native_handler() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = callback_heap(&mut budget);
    let source = ready(completed(&Local, &mut budget, &mut heap, Ok(()))).unwrap();
    let original = heap.kind(source).unwrap();
    let ordinary = heap.intrinsic(Intrinsic::PromisePrototype).unwrap();
    let mut jobs = OwnedJobs::new();
    ready(jobs.reserve(&Local, &mut budget)).unwrap();
    let slots = heap.slot_count().unwrap();
    let mut limited = Policy::default();
    limited.set(Resource::Jobs, jillclimb_policy::Limit::Finite(0));
    let mut peer = Budget::new(&limited);
    for (id, foreign) in [(ordinary, false), (source, true), (source, false)] {
        let mut batch = heap.batch();
        let mut functions = Functions::new(&Local, &mut budget, &mut batch).unwrap();
        let outcome = Settlement::Fulfilled(Value::Null);
        let handler = functions.thunk(outcome).unwrap();
        let reactions = Reactions::Then {
            fulfilled: Some(handler),
            rejected: None,
            capability: Callbacks {
                resolve: handler,
                reject: handler,
            },
        };
        let payer = if foreign { &mut peer } else { &mut budget };
        let result = ready(attach(&Local, payer, batch, &mut jobs, id, reactions));
        peer.check(&Local).unwrap();
        if id == source && !foreign {
            result.unwrap();
            assert_eq!(
                heap.kind(handler).unwrap(),
                ObjectKind::PromiseFunction(Function::Thunk(outcome))
            );
            assert_eq!(budget.used(Resource::Jobs), 1);
            let queued = jobs.peek().unwrap().unwrap();
            assert_eq!(queued.realm(), heap.realm());
            let selection = jobs.select().unwrap().unwrap();
            heap.dispatch_job(
                &Local,
                &mut budget,
                &mut jobs,
                selection.dispatch().unwrap(),
            )
            .unwrap();
            assert_eq!(
                queued,
                Job::Reaction {
                    source: None,
                    realm: heap.realm(),
                    promise: source,
                    reactions
                }
            );
        } else {
            assert!(matches!(result, Err(Fault::InvalidState)));
            assert_eq!(heap.kind(source).unwrap(), original);
            assert_eq!(heap.slot_count().unwrap(), slots);
        }
        assert!(jobs.peek().unwrap().is_none());
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}

/// Only the original executor can acquire the resolving functions.
/// An unrelated object or a copy with a stale owner must leave it empty.
#[test]
fn capability_capture_checks_the_executor_owner() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = callback_heap(&mut budget);
    let mut functions = Functions::new(&Local, &mut budget, &mut heap).unwrap();
    let executor = functions.executor().unwrap();
    let yes = functions.thunk(Settlement::Fulfilled(Value::Null)).unwrap();
    let no = functions.thunk(Settlement::Rejected(Value::Null)).unwrap();
    let original = heap.kind(executor).unwrap();
    let other = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let args = (Value::Object(yes), Value::Object(no));
    assert!(matches!(
        heap.capture_executor(&Local, &mut budget, other, args.0, args.1),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.replace_kind(&Local, &mut budget, other, original),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.create_object(&Local, &mut budget, original, None),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.kind(other).unwrap(), ObjectKind::Ordinary);
    assert_eq!(heap.kind(executor).unwrap(), original);
    // A different account cannot consume the one-shot argument capture.
    let mut peer = Budget::new(&Policy::default());
    assert!(matches!(
        heap.capture_executor(&Local, &mut peer, executor, args.1, args.0),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.kind(executor).unwrap(), original);
    assert!(
        heap.capture_executor(&Local, &mut budget, executor, args.0, args.1)
            .unwrap()
    );
    for replacement in [original, ObjectKind::Ordinary] {
        assert!(matches!(
            heap.replace_kind(&Local, &mut budget, executor, replacement),
            Err(Fault::InvalidState)
        ));
    }
    assert!(
        !heap
            .capture_executor(&Local, &mut budget, executor, args.1, args.0)
            .unwrap()
    );
    assert!(matches!(heap.kind(executor).unwrap(),
        ObjectKind::PromiseFunction(Function::Executor { id, capture: Capture::Ready(pair) })
        if id == executor && pair.resolve == yes && pair.reject == no
    ));
}

/// Refusing a capture leaves the executor open and the account unchanged.
#[test]
fn cancelled_executor_capture_cannot_commit() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
    let id = heap.create_executor(&host, &mut budget, None).unwrap();
    let before = heap.kind(id).unwrap();
    let fuel = budget.used(Resource::Fuel);
    let bytes = budget.used(Resource::MemoryBytes);
    host.cancelled.store(true, Relaxed);
    let callback = Value::Object(id);
    assert!(matches!(
        heap.capture_executor(&host, &mut budget, id, callback, callback),
        Err(Fault::Cancelled)
    ));
    assert_eq!(heap.kind(id).unwrap(), before);
    host.cancelled.store(false, Relaxed);
    assert!(matches!(
        heap.capture_executor(&host, &mut budget, id, callback, callback),
        Err(Fault::Cancelled)
    ));
    assert_eq!(heap.kind(id).unwrap(), before);
    // A fresh meter cannot replace the cancelled payer after the host resumes.
    let mut peer = Budget::new(&Policy::default());
    assert!(matches!(
        heap.capture_executor(&host, &mut peer, id, callback, callback),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.kind(id).unwrap(), before);
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
}

#[test]
fn promise_claims_and_observations_keep_their_payer() {
    for cancel in [false, true] {
        let host = Store::default();
        let policy = Policy::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
        let pending = heap
            .create_promise(&host, &mut budget, FreshPromise::Pending, None)
            .unwrap();
        let rejected = heap
            .create_promise(
                &host,
                &mut budget,
                FreshPromise::Completed(Err(Value::Null)),
                None,
            )
            .unwrap();
        let pair = jillclimb_jobs::Promise::new(pending).1;
        let before = heap.kind(pending).unwrap();
        let untouched = heap.kind(rejected).unwrap();
        let fuel = budget.used(Resource::Fuel);
        let bytes = budget.used(Resource::MemoryBytes);
        let mut peer = Budget::new(&policy);
        // Neither transition can spend the owner's one-shot state on another account.
        assert!(matches!(
            heap.claim_promise(&host, &mut peer, pair),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            heap.observe_dependency(&host, &mut peer, rejected, |_| Ok(|| ())),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.kind(pending).unwrap(), before);
        assert_eq!(heap.kind(rejected).unwrap(), untouched);
        if cancel {
            // Cancellation prevents both writes, including after the host resumes.
            host.cancelled.store(true, Relaxed);
            assert!(matches!(
                heap.claim_promise(&host, &mut budget, pair),
                Err(Fault::Cancelled)
            ));
            host.cancelled.store(false, Relaxed);
            assert!(matches!(
                heap.observe_dependency(&host, &mut budget, rejected, |_| Ok(|| ())),
                Err(Fault::Cancelled)
            ));
            assert_eq!(heap.kind(pending).unwrap(), before);
            assert_eq!(heap.kind(rejected).unwrap(), untouched);
        } else {
            // Peer refusal leaves both operations available to the original owner.
            heap.claim_promise(&host, &mut budget, pair).unwrap();
            assert_ne!(heap.kind(pending).unwrap(), before);
            heap.observe_dependency(&host, &mut budget, rejected, |_| Ok(|| ()))
                .unwrap();
            assert!(matches!(heap.kind(rejected).unwrap(), ObjectKind::Promise(p) if p.handled()));
        }
        assert_eq!(budget.used(Resource::Fuel), fuel);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    }
}

/// Returning success from a cancelled or invalidated graph preparation
/// cannot hide a rejection or advance its module.
#[test]
fn stopped_observation_publishes_neither_record() {
    for cancel in [false, true] {
        let host = Store::default();
        let policy = Policy::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
        let id = heap
            .create_promise(
                &host,
                &mut budget,
                FreshPromise::Completed(Err(Value::Null)),
                None,
            )
            .unwrap();
        let before = heap.kind(id).unwrap();
        let fuel = budget.used(Resource::Fuel);
        let bytes = budget.used(Resource::MemoryBytes);
        let result = heap.observe_dependency(&host, &mut budget, id, |payer| {
            if cancel {
                host.cancelled.store(true, Relaxed);
            } else {
                payer.invalidate();
            }
            Ok(|| panic!("stopped publication"))
        });
        assert!(matches!(
            (cancel, result),
            (true, Err(Fault::Cancelled)) | (false, Err(Fault::InvalidState))
        ));
        assert_eq!(heap.kind(id).unwrap(), before);
        assert_eq!(budget.used(Resource::Fuel), fuel);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    }
}

/// A resolver pair must belong to the operation's result on the heap
/// that is about to invoke it, even after the promise was returned.
#[test]
fn native_result_owner() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = callback_heap(&mut budget);
    let first = ready(Capability::intrinsic(&Local, &mut budget, &mut heap)).unwrap();
    let other = ready(Capability::intrinsic(&Local, &mut budget, &mut heap)).unwrap();
    let mixed = Capability {
        callbacks: other.callbacks,
        ..first
    };
    first.check_intrinsic(&heap).unwrap();
    assert!(matches!(
        mixed.check_intrinsic(&heap),
        Err(Fault::InvalidState)
    ));

    let foreign = callback_heap(&mut budget);
    assert!(matches!(
        first.check_intrinsic(&foreign),
        Err(Fault::InvalidState)
    ));
}

/// A pending guest promise can share an ID with a private disposal
/// result on another heap. Neither immediate nor deferred completion
/// may take that promise or attach a reaction on its behalf.
#[test]
fn disposal_cannot_take_guest_promise() {
    let mut budget = Budget::new(&Policy::default());
    let mut issuing = callback_heap(&mut budget);
    let output = ready(DisposalOutput::new(&Local, &mut budget, &mut issuing)).unwrap();
    for deferred in [true, false] {
        let mut heap = callback_heap(&mut budget);
        let cap = ready(Capability::intrinsic(&Local, &mut budget, &mut heap)).unwrap();
        assert_eq!(output.promise(), cap.promise);
        let source = ready(completed(&Local, &mut budget, &mut heap, Ok(()))).unwrap();
        let before = heap.kind(cap.promise).unwrap();
        let original = heap.kind(source).unwrap();
        let mut jobs = OwnedJobs::new();
        let attached = if deferred {
            ready(jillclimb_promise_objects::await_disposal(
                &Local,
                &mut budget,
                &mut heap,
                &mut jobs,
                source,
                output,
            ))
        } else {
            jillclimb_promise_objects::finish_disposal(
                &Local,
                &mut budget,
                &mut heap,
                output,
                Ok(()),
            )
        };
        assert!(
            matches!(attached, Err(Fault::InvalidState)),
            "{deferred}: {attached:?}"
        );
        assert_eq!(heap.kind(cap.promise).unwrap(), before);
        assert_eq!(heap.kind(source).unwrap(), original);
        assert_eq!(jobs.ready(), 0);
    }
}

/// Neither a self-link nor a second source can claim a disposal result.
/// Rejected attachments leave both promises and the queue unchanged.
#[test]
fn disposal_links() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = callback_heap(&mut budget);
    let mut jobs = OwnedJobs::new();
    let result = ready(DisposalOutput::new(&Local, &mut budget, &mut heap)).unwrap();
    let output = result.promise();
    let fresh = heap.kind(output).unwrap();
    let memory = budget.used(Resource::MemoryBytes);
    assert!(matches!(
        ready(jillclimb_promise_objects::await_disposal(
            &Local,
            &mut budget,
            &mut heap,
            &mut jobs,
            output,
            result
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.kind(output).unwrap(), fresh);
    assert_eq!(budget.used(Resource::MemoryBytes), memory);
    assert_eq!(jobs.capacity(), 0);
    let source = ready(completed(&Local, &mut budget, &mut heap, Ok(()))).unwrap();
    ready(jillclimb_promise_objects::await_disposal(
        &Local,
        &mut budget,
        &mut heap,
        &mut jobs,
        source,
        result,
    ))
    .unwrap();
    let other = ready(completed(&Local, &mut budget, &mut heap, Ok(()))).unwrap();
    let original = heap.kind(other).unwrap();
    let claimed = heap.kind(output).unwrap();
    assert!(matches!(
        ready(jillclimb_promise_objects::await_disposal(
            &Local,
            &mut budget,
            &mut heap,
            &mut jobs,
            other,
            result
        )),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        jillclimb_promise_objects::finish_disposal(&Local, &mut budget, &mut heap, result, Ok(())),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.kind(other).unwrap(), original);
    assert_eq!(heap.kind(output).unwrap(), claimed);
    assert_eq!(jobs.ready(), 1);

    // The right output with the wrong source cannot complete the reaction,
    // even when both source promises are fulfilled and marked as handled.
    let Some(Job::Reaction {
        reactions: Reactions::Dispose(owner),
        ..
    }) = jobs.peek().unwrap()
    else {
        panic!("missing disposal");
    };
    let ObjectKind::Promise(mut result) = claimed else {
        panic!("missing result");
    };
    let ObjectKind::Promise(mut wrong) = original else {
        panic!("missing second source");
    };
    let ObjectKind::Promise(right) = heap.kind(source).unwrap() else {
        panic!("missing source");
    };
    assert!(wrong.observe());
    assert!(owner.start(&mut result, &wrong).is_none());
    assert!(owner.start(&mut result, &right).is_some());
    assert!(owner.start(&mut result, &right).is_none());
}

/// Only retirement of the exact disposal job can claim its result.
/// A generic dequeue would strand a queued promise without a delivery.
#[test]
fn disposal_dequeue_and_claim_are_one_edit() {
    use jillclimb_jobs::{Dispatch, PromiseJob};

    let mut budget = Budget::new(&Policy::default());
    let mut heap = callback_heap(&mut budget);
    let mut jobs = OwnedJobs::new();
    let result = ready(DisposalOutput::new(&Local, &mut budget, &mut heap)).unwrap();
    let source = ready(completed(&Local, &mut budget, &mut heap, Err(Value::Null))).unwrap();
    result.check(&heap, &budget).unwrap();
    ready(jillclimb_promise_objects::await_disposal(
        &Local,
        &mut budget,
        &mut heap,
        &mut jobs,
        source,
        result,
    ))
    .unwrap();
    assert!(matches!(
        result.check(&heap, &budget),
        Err(Fault::InvalidState)
    ));
    let head = jobs.peek().unwrap().unwrap();
    let Ok(PromiseJob::Reaction(job)) = jobs.select().unwrap().unwrap().into_promise() else {
        panic!("missing disposal reaction");
    };
    let output = result.promise();
    let before = heap.kind(output).unwrap();
    let charged = budget.used(Resource::Jobs);
    assert!(matches!(
        heap.dispatch_job(&Local, &mut budget, &mut jobs, Dispatch::Reaction(job)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.kind(output).unwrap(), before);
    assert_eq!(jobs.peek().unwrap(), Some(head));
    assert_eq!(budget.used(Resource::Jobs), charged);

    let (promise, pair, value) = heap
        .dispatch_disposal(&Local, &mut budget, &mut jobs, job)
        .unwrap();
    assert_eq!(heap.kind(output).unwrap(), ObjectKind::Promise(promise));
    assert_eq!(value, Settlement::Rejected(Value::Null));
    assert!(jobs.peek().unwrap().is_none());
    assert!(matches!(
        heap.dispatch_disposal(&Local, &mut budget, &mut jobs, job),
        Err(Fault::InvalidState)
    ));
    ready(jillclimb_promise_objects::settle(
        &Local,
        &mut budget,
        &mut heap,
        &mut jobs,
        promise,
        pair,
        value,
    ))
    .unwrap();
    let ObjectKind::Promise(done) = heap.kind(output).unwrap() else {
        panic!("missing disposal result");
    };
    assert_eq!(done.result(), Some(value));
}

/// Collection may place another pending promise at the old module result index.
#[test]
fn stale_module_result_cannot_claim_the_next_promise() {
    use jillclimb_gc::{Gc, GcSlot, Space};
    let mut budget = Budget::new(&Policy::default());
    let mut heap = callback_heap(&mut budget);
    let proto = heap.intrinsic(Intrinsic::PromisePrototype).unwrap();
    let [_, result, other] = [(); 3].map(|()| {
        jillclimb_promise_objects::new_promise(&Local, &mut budget, &mut heap, proto)
            .unwrap()
            .promise()
    });
    let mut env = Environments::<Local>::new();
    env.link_module_heap(&budget, heap.scope_owner(&budget).unwrap())
        .unwrap();
    ready(env.reserve(&Local, &mut budget, 1)).unwrap();
    let scope = env.nest_module(&Local, &mut budget, 0).unwrap();
    env.start_module(&Local, &mut budget, scope, 0, result)
        .unwrap();
    let stale = env
        .evaluation_target(&mut budget, scope, CodeId(0))
        .unwrap();
    let lengths = [
        heap.slot_count().unwrap() as usize,
        env.gc_len().unwrap(),
        1,
        0,
        0,
        0,
        0,
        0,
    ];
    let mut slots = vec![GcSlot::default(); lengths.iter().sum()];
    let mut gc = Gc::new(&mut slots, lengths, &|| false).unwrap();
    gc.object(other).unwrap();
    let objects = heap.gc_roots(&mut gc).unwrap();
    let scopes = env.gc_roots(&mut gc).unwrap();
    while let Some((kind, id)) = gc.pop().unwrap() {
        match kind {
            Space::Heap => objects.visit(id, &mut gc).unwrap(),
            Space::Environment => scopes.visit(id, &mut gc).unwrap(),
            Space::Program => {}
            _ => unreachable!(),
        }
    }
    gc.plan().unwrap();
    scopes.compact(&mut gc, &mut budget).unwrap();
    objects.compact(&mut gc, &mut budget).unwrap();
    assert_eq!(gc.object(other).unwrap(), result);
    let before = heap.slot_count().unwrap();
    let fuel = budget.used(Resource::Fuel);
    assert_eq!(
        ready(Capability::module(&Local, &mut budget, &mut heap, stale)).map(|cap| cap.promise),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.slot_count().unwrap(), before);
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let fresh = env
        .evaluation_target(&mut budget, scope, CodeId(0))
        .unwrap();
    let cap = ready(Capability::module(&Local, &mut budget, &mut heap, fresh)).unwrap();
    assert_eq!(cap.promise, gc.object(result).unwrap());
}

/// A foreign payer must not be stopped by projecting another queue's reactions.
#[test]
fn settlement_checks_ownership_before_job_quota() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = callback_heap(&mut budget);
    let mut jobs = OwnedJobs::new();
    let result = ready(DisposalOutput::new(&Local, &mut budget, &mut heap)).unwrap();
    let id = heap
        .create_promise(&Local, &mut budget, FreshPromise::Pending, None)
        .unwrap();
    ready(jillclimb_promise_objects::await_disposal(
        &Local,
        &mut budget,
        &mut heap,
        &mut jobs,
        id,
        result,
    ))
    .unwrap();
    let pair = jillclimb_jobs::Promise::new(id).1;
    heap.claim_promise(&Local, &mut budget, pair).unwrap();
    let ObjectKind::Promise(promise) = heap.kind(id).unwrap() else {
        panic!("missing source")
    };
    let value = Settlement::Fulfilled(Value::Null);
    let mut policy = Policy::default();
    policy.set(Resource::Jobs, jillclimb_policy::Limit::Finite(0));
    let mut peer = Budget::new(&policy);
    let result = ready(jillclimb_promise_objects::settle(
        &Local, &mut peer, &mut heap, &mut jobs, promise, pair, value,
    ));
    assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
    peer.check(&Local).unwrap();
    assert_eq!(heap.kind(id).unwrap(), ObjectKind::Promise(promise));
    assert_eq!(jobs.ready(), 0);
    ready(jillclimb_promise_objects::settle(
        &Local,
        &mut budget,
        &mut heap,
        &mut jobs,
        promise,
        pair,
        value,
    ))
    .unwrap();
    assert_eq!(jobs.ready(), 1);
    assert_eq!(budget.used(Resource::Jobs), 1);
}

/// An identical disposal job must not deliver a different heap's rejection.
#[test]
fn issued_selection_cannot_redirect_disposal() {
    use jillclimb_jobs::PromiseJob;

    let [(_, _, mut peer), (mut budget, mut heap, mut jobs)] = [Value::Null, Value::Boolean(true)]
        .map(|reason| {
            let mut budget = Budget::new(&Policy::default());
            let mut heap = callback_heap(&mut budget);
            let mut jobs = OwnedJobs::new();
            let output = ready(DisposalOutput::new(&Local, &mut budget, &mut heap)).unwrap();
            let source = ready(completed(&Local, &mut budget, &mut heap, Err(reason))).unwrap();
            ready(jillclimb_promise_objects::await_disposal(
                &Local,
                &mut budget,
                &mut heap,
                &mut jobs,
                source,
                output,
            ))
            .unwrap();
            (budget, heap, jobs)
        });
    let head = jobs.peek().unwrap().unwrap();
    assert_eq!(peer.peek().unwrap(), Some(head));
    let Ok(PromiseJob::Reaction(own)) = jobs.select().unwrap().unwrap().into_promise() else {
        panic!()
    };
    let Ok(PromiseJob::Reaction(foreign)) = peer.select().unwrap().unwrap().into_promise() else {
        panic!()
    };
    assert!(matches!(
        heap.dispatch_disposal(&Local, &mut budget, &mut jobs, foreign),
        Err(Fault::InvalidState)
    ));
    assert_eq!(jobs.peek().unwrap(), Some(head));
    let (_, _, outcome) = heap
        .dispatch_disposal(&Local, &mut budget, &mut jobs, own)
        .unwrap();
    assert_eq!(outcome, Settlement::Rejected(Value::Boolean(true)));
}
