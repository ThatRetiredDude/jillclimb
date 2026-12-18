#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::VecDeque;
use std::convert::Infallible;
use std::future::pending;
use std::io;
use std::num::NonZeroU32;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, PromiseMethod, WellKnownSymbol};
use jillclimb_job_snapshot::{read_snapshot, write_snapshot};
use jillclimb_jobs::{
    Callback, Callbacks, Function, Import, Job, JobHost, JobSlot, Jobs, Promise, Reactions,
    Request, Requests, Resumption, Settlement,
};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_promise_elements::{Element, Group, Kind, Link};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer,
};
use jillclimb_value::{ObjectId, RealmId, StringId, Value};

const A: ObjectId = ObjectId::new(0);
const B: ObjectId = ObjectId::new(1);
const RESOLVE: ObjectId = ObjectId::new(2);
const REJECT: ObjectId = ObjectId::new(3);
const THENABLE: ObjectId = ObjectId::new(4);
const CTOR: ObjectId = ObjectId::new(5);
const CALLBACKS: Callbacks = Callbacks {
    resolve: RESOLVE,
    reject: REJECT,
};
const FORWARD: Reactions = Reactions::Then {
    fulfilled: None,
    rejected: None,
    capability: CALLBACKS,
};
const LOAD: Import = Import {
    promise: A,
    referrer: 0,
    name: jillclimb_value::ModuleName::source(StringId::new(0)),
};

#[derive(Default)]
struct Store {
    mode: Arc<Mutex<Mode>>,
    cancel: AtomicBool,
}

impl Host for Store {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed) || matches!(*self.mode.lock().unwrap(), Mode::Cancelled)
    }
}

impl HeapHost for Store {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, n: usize) -> io::Result<Vec<HeapSlot>> {
        Local.heap_slots(n).await.map_err(io::Error::other)
    }

    async fn string_units(&self, n: usize) -> io::Result<Vec<u16>> {
        Local.string_units(n).await.map_err(io::Error::other)
    }
}

impl JobHost for Store {
    type JobBuffer = Buffer;

    async fn job_buffer(&self, n: usize) -> io::Result<Buffer> {
        let mode = *self.mode.lock().unwrap();
        let slots = match mode {
            Mode::Short => n - 1,
            Mode::Refuse => return Err(io::ErrorKind::OutOfMemory.into()),
            Mode::Pending => pending().await,
            _ => n,
        };
        Ok(Buffer {
            slots: Local
                .job_buffer(slots + 1)
                .await
                .map_err(io::Error::other)?,
            mode: Arc::clone(&self.mode),
            checked: false,
        })
    }
}

#[derive(Default, Clone, Copy)]
enum Mode {
    #[default]
    Exact,
    Short,
    Refuse,
    Pending,
    ShortRead,
    LongWrite,
    ReplaySlot,
    CancelOnDrop,
    Cancelled,
}

struct Buffer {
    slots: Vec<JobSlot>,
    mode: Arc<Mutex<Mode>>,
    checked: bool,
}

impl AsRef<[JobSlot]> for Buffer {
    fn as_ref(&self) -> &[JobSlot] {
        let mut len = self.slots.len() - 1;
        if self.checked && matches!(*self.mode.lock().unwrap(), Mode::ShortRead) {
            len -= 1;
        }
        &self.slots[..len]
    }
}

impl AsMut<[JobSlot]> for Buffer {
    fn as_mut(&mut self) -> &mut [JobSlot] {
        let mut len = self.slots.len() - 1;
        if self.checked && matches!(*self.mode.lock().unwrap(), Mode::LongWrite) {
            len += 1;
        }
        if matches!(*self.mode.lock().unwrap(), Mode::ReplaySlot) {
            // Keep the admitted length but present an occupied slot as the free tail.
            self.slots.copy_within(0..1, 1);
        }
        self.checked = true;
        &mut self.slots[..len]
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        let mut mode = self.mode.lock().unwrap();
        if matches!(*mode, Mode::CancelOnDrop) {
            *mode = Mode::Cancelled;
        }
    }
}

#[derive(Default, Clone, Debug, Eq, PartialEq)]
struct Tape(VecDeque<Atom>);

impl Writer for Tape {
    type Error = Infallible;

    fn write(&mut self, atom: Atom) -> Result<(), Self::Error> {
        self.0.push_back(atom);
        Ok(())
    }
}

impl Reader for Tape {
    type Error = Infallible;

    fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
        Ok(self.0.pop_front())
    }
}

struct Instance {
    heap: Heap<Store>,
    jobs: Jobs<Store>,
    budget: Budget,
}

impl Instance {
    // Supply precisely the object identities present in the enclosing heap
    // section. The four Promise-specific records use the production codecs.
    fn empty(host: &Store, policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = Heap::new();
        ready(heap.reserve(host, &mut budget, 6, 0)).unwrap();
        for id in [A, B, RESOLVE, REJECT, THENABLE] {
            assert_eq!(
                heap.create_object(host, &mut budget, ObjectKind::Ordinary, None)
                    .unwrap(),
                id
            );
        }
        assert_eq!(
            heap.create_object(
                host,
                &mut budget,
                ObjectKind::Builtin(Builtin::Promise(PromiseMethod::Constructor)),
                None
            )
            .unwrap(),
            CTOR
        );
        Self {
            heap,
            budget,
            jobs: Jobs::new(),
        }
    }

    fn example(host: &Store, policy: &Policy) -> Self {
        let mut this = Self::empty(host, policy);
        let (mut a, first) = Promise::new(A);
        let (mut b, second) = Promise::new(B);
        this.heap
            .set_kind(
                RESOLVE,
                ObjectKind::PromiseFunction(Function::Resolve(first)),
            )
            .unwrap();
        this.heap
            .set_kind(
                REJECT,
                ObjectKind::PromiseFunction(Function::Reject(second)),
            )
            .unwrap();
        for (id, handler) in [(A, RESOLVE), (B, RESOLVE), (A, REJECT)] {
            let source = if id == A { &mut a } else { &mut b };
            let reactions = Reactions::Then {
                fulfilled: Some(handler),
                rejected: None,
                capability: CALLBACKS,
            };
            ready(this.jobs.reserve(host, &mut this.budget)).unwrap();
            this.jobs
                .then(host, &mut this.budget, source, reactions, RealmId::PRIMARY)
                .unwrap();
        }
        assert!(b.claim(second));
        b = this
            .jobs
            .prepare_settlement(
                b,
                second,
                Settlement::Rejected(Value::Object(THENABLE)),
                |_| Ok(RealmId::PRIMARY),
            )
            .unwrap()
            .commit(host, &mut this.budget)
            .unwrap();
        assert!(a.claim(first));
        ready(this.jobs.reserve(host, &mut this.budget)).unwrap();
        this.jobs
            .adopt(
                host,
                &mut this.budget,
                &mut a,
                first,
                THENABLE,
                Callback {
                    function: REJECT,
                    realm: RealmId::PRIMARY,
                },
            )
            .unwrap();
        this.heap.set_kind(A, ObjectKind::Promise(a)).unwrap();
        this.heap.set_kind(B, ObjectKind::Promise(b)).unwrap();
        this
    }

    fn write(&self, host: &Store) -> (Checkpoint, Tape) {
        let mut tape = Tape::default();
        let mut out = Encoder::new(host, &mut tape, &self.budget, 1).unwrap();
        for id in [A, B, RESOLVE, REJECT] {
            match self.heap.kind(id).unwrap() {
                ObjectKind::Promise(p) => p.write_snapshot(&mut out).unwrap(),
                ObjectKind::PromiseFunction(f) => f.write_snapshot(&mut out).unwrap(),
                _ => panic!("wrong slot type"),
            }
        }
        write_snapshot(&mut out, &self.heap, &self.jobs).unwrap();
        (out.finish().unwrap(), tape)
    }

    fn restore(
        host: &Store,
        mut tape: Tape,
        checkpoint: &Checkpoint,
        limits: &Policy,
    ) -> Result<Self, SnapshotError<io::Error, Infallible>> {
        let (mut input, mut budget) = Decoder::new(host, &mut tape, checkpoint, limits, 1)?;
        let mut instance = Self::empty(host, &Policy::default());
        let bytes = instance.budget.used(Resource::MemoryBytes);
        budget.charge(host, Resource::MemoryBytes, bytes)?;
        instance.budget = budget;
        for id in [A, B] {
            instance
                .heap
                .set_kind(id, ObjectKind::Promise(Promise::read_snapshot(&mut input)?))?;
        }
        for id in [RESOLVE, REJECT] {
            instance.heap.set_kind(
                id,
                ObjectKind::PromiseFunction(Function::read_snapshot(&mut input)?),
            )?;
        }
        let result = {
            let mut request = pin!(read_snapshot(
                host,
                &mut instance.budget,
                &mut input,
                &mut instance.heap,
                0,
                jillclimb_job_snapshot::Links {
                    valid_bigint: |_| false,
                    resolve: |_| Ok(None)
                },
                |input, heap, id| {
                    input.check()?;
                    Ok(matches!(heap.kind(id)?,ObjectKind::Builtin(b) if b.is_constructor()))
                }
            ));
            let mut cx = Context::from_waker(Waker::noop());
            match request.as_mut().poll(&mut cx) {
                Poll::Ready(value) => value,
                Poll::Pending => {
                    host.cancel.store(true, Relaxed);
                    let Poll::Ready(result) = request.as_mut().poll(&mut cx) else {
                        panic!("cancelled restore did not complete")
                    };
                    result
                }
            }
        };
        if result.is_err() {
            assert_eq!(instance.budget.used(Resource::MemoryBytes), bytes);
            assert_eq!(instance.budget.used(Resource::Jobs), 0);
        }
        instance.jobs = result?;
        input.finish()?;
        Ok(instance)
    }

    fn settle(&mut self, host: &Store) -> Vec<Job> {
        let ObjectKind::Promise(mut a) = self.heap.kind(A).unwrap() else {
            panic!("missing promise")
        };
        let ObjectKind::PromiseFunction(Function::Resolve(stale)) =
            self.heap.kind(RESOLVE).unwrap()
        else {
            panic!("missing resolver")
        };
        assert!(!a.claim(stale));
        let mut trace = Vec::new();
        while let Some(job) = self.jobs.pop(host, &mut self.budget).unwrap() {
            trace.push(job);
            if let Job::Thenable {
                resolver, thenable, ..
            } = job
            {
                assert_eq!(thenable, THENABLE);
                assert!(a.start_thenable(resolver));
                assert!(!a.claim(stale));
                assert!(a.claim(resolver));
                a = self
                    .jobs
                    .prepare_settlement(
                        a,
                        resolver,
                        Settlement::Fulfilled(Value::Number(-0.0)),
                        |_| Ok(RealmId::PRIMARY),
                    )
                    .unwrap()
                    .commit(host, &mut self.budget)
                    .unwrap();
                self.heap.set_kind(A, ObjectKind::Promise(a)).unwrap();
            }
        }
        trace
    }
}

/// A thenable and an earlier ready reaction keep their FIFO order, and
/// dormant reactions run in registration order when the fresh pair settles.
#[test]
fn restored_jobs_and_budgets_match_uninterrupted() {
    let host = Store::default();
    let mut original = Instance::example(&host, &Policy::default());
    let (checkpoint, tape) = original.write(&host);
    let mut restored =
        Instance::restore(&host, tape.clone(), &checkpoint, &Policy::default()).unwrap();
    assert_eq!(tape, restored.write(&host).1);
    let trace = original.settle(&host);
    assert_eq!(trace.len(), 4);
    assert_eq!(trace, restored.settle(&host));
    for &resource in Resource::ALL {
        assert_eq!(
            original.budget.used(resource),
            restored.budget.used(resource)
        );
    }
    let (checkpoint, tape) = restored.write(&host);
    let again = Instance::restore(&host, tape, &checkpoint, &Policy::default()).unwrap();
    assert_eq!(again.jobs.capacity(), original.jobs.capacity());
    let ObjectKind::Promise(a) = again.heap.kind(A).unwrap() else {
        panic!("missing promise")
    };
    let Some(Settlement::Fulfilled(Value::Number(value))) = a.result() else {
        panic!("lost result")
    };
    assert_eq!(value.to_bits(), (-0.0f64).to_bits());
    let ObjectKind::Promise(b) = again.heap.kind(B).unwrap() else {
        panic!("missing promise")
    };
    assert_eq!(
        b.result(),
        Some(Settlement::Rejected(Value::Object(THENABLE)))
    );
}

#[track_caller]
fn assert_invalid<T>(result: Result<T, SnapshotError<io::Error, Infallible>>, reference: bool) {
    let Err(error) = result else {
        panic!("invalid job record accepted");
    };
    if reference {
        assert!(
            matches!(error, SnapshotError::Record(SnapshotRecordError::Reference)),
            "{error:?}"
        );
    } else {
        assert!(matches!(error, SnapshotError::Invalid), "{error:?}");
    }
}

/// Corrupt owners, future or unissued callbacks, incompatible queue
/// states, bad references and forged capacities fail in both presets.
#[test]
fn malformed_snapshots() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let (checkpoint, tape) = Instance::example(&host, &policy).write(&host);
        for (slot, replacement) in [
            (1, Atom::U32(B.index())),
            (2, Atom::U32(0)),
            (2, Atom::U32(u32::MAX)),
            (4, Atom::U8(0)),
            (7, Atom::U8(0)),
            (9, Atom::U8(8)),
            (10, Atom::U32(99)),
            (11, Atom::U8(255)),
            (12, Atom::U32(THENABLE.index())),
            (13, Atom::U32(1)),
            (16, Atom::U32(1)),
            (17, Atom::U64(5)),
            (17, Atom::U64(u64::MAX)),
            (18, Atom::U32(5)),
            (20, Atom::U32(A.index())),
            (22, Atom::U32(B.index())),
            (28, Atom::U32(B.index())),
            (29, Atom::U32(A.index())),
            (30, Atom::U32(THENABLE.index())),
            (31, Atom::U32(0)),
            (32, Atom::U8(255)),
        ] {
            let mut broken = tape.clone();
            assert_ne!(broken.0[slot], replacement);
            broken.0[slot] = replacement;
            let result = Instance::restore(&host, broken, &checkpoint, &policy);
            if (slot, replacement) == (17, Atom::U64(5)) {
                assert!(matches!(
                    result,
                    Err(SnapshotError::Record(SnapshotRecordError::Usage(
                        Resource::MemoryBytes
                    )))
                ));
            } else {
                assert_invalid(result, matches!(slot, 9 | 10 | 22 | 30));
            }
        }
        for end in 0..tape.0.len() {
            let mut prefix = tape.clone();
            prefix.0.truncate(end);
            let error = Instance::restore(&host, prefix, &checkpoint, &policy).err();
            assert!(
                matches!(error, Some(SnapshotError::Incomplete)),
                "prefix {end}: {error:?}"
            );
            assert_eq!(Arc::strong_count(&host.mode), 1);
        }
        let restored = Instance::restore(&host, tape.clone(), &checkpoint, &policy).unwrap();
        assert_eq!(restored.write(&host).1, tape);
    }
}

/// Restore charges queued jobs against the stricter embedder policy.
#[test]
fn stricter_queue_limit() {
    let host = Store::default();
    let mut policy = Policy::permissive();
    let (checkpoint, tape) = Instance::example(&host, &policy).write(&host);
    for n in [0, 1] {
        policy.set(Resource::Jobs, Limit::Finite(n));
        assert!(matches!(
            Instance::restore(&host, tape.clone(), &checkpoint, &policy),
            Err(SnapshotError::Fault(Fault::Exhausted(Resource::Jobs)))
        ));
    }
    policy.set(Resource::Jobs, Limit::Finite(2));
    let mut restored = Instance::restore(&host, tape, &checkpoint, &policy).unwrap();
    assert_eq!(restored.budget.used(Resource::Jobs), 2);
    assert_eq!(restored.settle(&host).len(), 4);
}

/// Host refusal, invalid capacity and suspended cancellation cannot
/// publish a queue or leave either partial reservation charged.
#[test]
fn failed_and_cancelled_restore() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let (checkpoint, tape) = Instance::example(&host, &policy).write(&host);
        for mode in [Mode::Refuse, Mode::Short, Mode::LongWrite, Mode::Pending] {
            *host.mode.lock().unwrap() = mode;
            let result = Instance::restore(&host, tape.clone(), &checkpoint, &policy);
            match mode {
                Mode::Short | Mode::LongWrite => {
                    assert!(matches!(result, Err(SnapshotError::Fault(Fault::Capacity))))
                }
                Mode::Refuse => assert!(
                    matches!(result,Err(SnapshotError::Fault(Fault::Host(e))) if e.kind()==io::ErrorKind::OutOfMemory)
                ),
                Mode::Pending => assert!(matches!(
                    result,
                    Err(SnapshotError::Fault(Fault::Cancelled))
                )),
                _ => unreachable!(),
            }
            host.cancel.store(false, Relaxed);
        }
        *host.mode.lock().unwrap() = Mode::Exact;
        Instance::restore(&host, tape, &checkpoint, &policy).unwrap();
    }
}

/// Changes to views after admission cannot shrink retained capacity, lose
/// a ready or dormant job, or publish uncharged slots during replacement.
#[test]
fn changed_views_preserve_queue_and_charges() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut instance = Instance::example(&host, &policy);
        let (checkpoint, tape) = instance.write(&host);
        let mut control = Instance::restore(&host, tape, &checkpoint, &policy).unwrap();
        let capacity = instance.jobs.capacity();
        for mode in [Mode::ShortRead, Mode::LongWrite] {
            *host.mode.lock().unwrap() = mode;
            assert_eq!(instance.jobs.capacity(), capacity);
            let error = if matches!(mode, Mode::ShortRead) {
                instance.jobs.peek().unwrap_err()
            } else {
                instance.jobs.pop(&host, &mut instance.budget).unwrap_err()
            };
            assert!(matches!(error, Fault::Capacity));
            assert!(matches!(
                ready(instance.jobs.reserve(&host, &mut instance.budget)),
                Err(Fault::Capacity)
            ));
            for resource in [Resource::Jobs, Resource::MemoryBytes] {
                assert_eq!(
                    instance.budget.used(resource),
                    control.budget.used(resource)
                );
            }
        }
        *host.mode.lock().unwrap() = Mode::Exact;
        ready(instance.jobs.reserve(&host, &mut instance.budget)).unwrap();
        assert_eq!(instance.settle(&host), control.settle(&host));
    }
}

/// Cancellation triggered by retiring the old buffer stops growth before
/// returning to guest code. Only the live replacement stays charged.
#[test]
fn cancellation_during_job_buffer_retirement() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut instance = Instance::example(&host, &policy);
        let previous = instance.jobs.capacity();
        let memory = instance.budget.used(Resource::MemoryBytes);
        *host.mode.lock().unwrap() = Mode::CancelOnDrop;
        assert!(matches!(
            ready(instance.jobs.reserve(&host, &mut instance.budget)),
            Err(Fault::Cancelled)
        ));
        assert_eq!(instance.budget.used(Resource::Jobs), 2);
        let added = instance.jobs.capacity() - previous;
        assert!(added > 0);
        assert_eq!(
            instance.budget.used(Resource::MemoryBytes),
            memory + added * size_of::<JobSlot>()
        );
        *host.mode.lock().unwrap() = Mode::Exact;
        assert!(matches!(
            instance.jobs.pop(&host, &mut instance.budget),
            Err(Fault::Cancelled)
        ));
    }
}

/// Escaped capability executors retain their one-shot state. Forged
/// owners and non-callable callback references cannot be restored.
#[test]
fn capability_executor_references() {
    let host = Store::default();
    let policy = Policy::default();
    let mut instance = Instance::example(&host, &policy);
    for capture in [
        jillclimb_jobs::Capture::Empty,
        jillclimb_jobs::Capture::Invalid,
        jillclimb_jobs::Capture::Ready(Callbacks {
            resolve: RESOLVE,
            reject: REJECT,
        }),
    ] {
        let kind = ObjectKind::PromiseFunction(Function::Executor {
            id: RESOLVE,
            capture,
        });
        instance.heap.set_kind(RESOLVE, kind).unwrap();
        let (checkpoint, tape) = instance.write(&host);
        let restored = Instance::restore(&host, tape.clone(), &checkpoint, &policy).unwrap();
        assert_eq!(restored.heap.kind(RESOLVE).unwrap(), kind);
        for n in [12, 13, 14, 15] {
            if n >= 14 && !matches!(capture, jillclimb_jobs::Capture::Ready(_)) {
                continue;
            }
            let mut bad = tape.clone();
            bad.0[n] = if n == 13 {
                Atom::U8(255)
            } else {
                Atom::U32(THENABLE.index())
            };
            assert_invalid(Instance::restore(&host, bad, &checkpoint, &policy), n >= 14);
        }
    }
}

/// Cleanup callbacks and their captured return or throw values survive
/// restoration. Constructors, callable handles and values must be valid.
#[test]
fn cleanup_captures() {
    let host = Store::default();
    let policy = Policy::default();
    let mut instance = Instance::example(&host, &policy);
    for function in [
        Function::Finally {
            ctor: CTOR,
            callback: REJECT,
            rejected: false,
        },
        Function::Finally {
            ctor: CTOR,
            callback: REJECT,
            rejected: true,
        },
        Function::Thunk(Settlement::Fulfilled(Value::Object(A))),
        Function::Thunk(Settlement::Rejected(Value::Object(B))),
    ] {
        let kind = ObjectKind::PromiseFunction(function);
        instance.heap.set_kind(RESOLVE, kind).unwrap();
        let (checkpoint, tape) = instance.write(&host);
        let restored = Instance::restore(&host, tape.clone(), &checkpoint, &policy).unwrap();
        assert_eq!(restored.heap.kind(RESOLVE).unwrap(), kind);
        let mut bad = tape.clone();
        bad.0[13] = Atom::U32(u32::MAX);
        assert!(matches!(
            Instance::restore(&host, bad, &checkpoint, &policy),
            Err(SnapshotError::Record(SnapshotRecordError::Reference))
        ));
        if matches!(function, Function::Finally { .. }) {
            // A callable resolve/reject function still cannot serve as the constructor.
            let mut bad = tape.clone();
            bad.0[12] = Atom::U32(REJECT.index());
            assert_invalid(Instance::restore(&host, bad, &checkpoint, &policy), false);
            for n in [12, 13] {
                let mut bad = tape.clone();
                bad.0[n] = Atom::U32(THENABLE.index());
                assert!(matches!(
                    Instance::restore(&host, bad, &checkpoint, &policy),
                    Err(SnapshotError::Record(SnapshotRecordError::Reference))
                ));
            }
        }
    }
}

fn check_elements(
    policy: &Policy,
    functions: [Function; 4],
) -> Result<(), SnapshotError<io::Error, Infallible>> {
    let host = Store::default();
    let mut instance = Instance::empty(&host, policy);
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &instance.budget, 1)?;
    for f in functions {
        f.write_snapshot(&mut out)?;
    }
    write_snapshot(&mut out, &instance.heap, &instance.jobs)?;
    let checkpoint = out.finish()?;
    let (mut input, mut budget) = Decoder::new(&host, &mut tape, &checkpoint, policy, 1)?;
    budget.charge(
        &host,
        Resource::MemoryBytes,
        instance.budget.used(Resource::MemoryBytes),
    )?;
    instance.heap.set_kind(
        A,
        ObjectKind::PromiseFunction(Function::Thunk(Settlement::Fulfilled(Value::Undefined))),
    )?;
    for (id, expected) in [B, RESOLVE, REJECT, THENABLE].into_iter().zip(functions) {
        let actual = Function::read_snapshot(&mut input)?;
        assert_eq!(actual, expected);
        instance
            .heap
            .set_kind(id, ObjectKind::PromiseFunction(actual))?;
    }
    ready(read_snapshot(
        &host,
        &mut budget,
        &mut input,
        &mut instance.heap,
        0,
        jillclimb_job_snapshot::Links {
            valid_bigint: |_| false,
            resolve: |_| Ok(None),
        },
        |_, _, _| Ok(false),
    ))?;
    input.finish()
}

/// Each result belongs to exactly one descending chain of the correct
/// kind. In both presets missing, repeated and forged pairs are invalid.
#[test]
fn ordered_result_links() {
    let head = |id, kind, callback, last| {
        Function::Element(Element::new(
            id,
            Link::Head(Group {
                kind,
                callback,
                last,
                closed: true,
            }),
        ))
    };
    let tail = |first, previous, result| {
        let mut item = Element::new(REJECT, Link::Following { first, previous });
        item.capture(result);
        Function::Element(item)
    };
    let reason = Err(Value::Object(CTOR));
    let pair = [
        head(B, Kind::AllSettled, A, REJECT),
        Function::RejectElement(B),
        tail(B, B, reason),
        Function::RejectElement(REJECT),
    ];
    let other = Function::Thunk(Settlement::Fulfilled(Value::Undefined));
    for policy in [Policy::default(), Policy::permissive()] {
        check_elements(&policy, pair).unwrap();
        for (index, item) in [
            (1, other),
            (1, pair[2]),
            (1, Function::RejectElement(REJECT)),
            (3, Function::RejectElement(B)),
            (3, Function::RejectElement(RESOLVE)),
            (0, head(A, Kind::AllSettled, A, REJECT)),
            (0, head(B, Kind::AllSettled, A, B)),
            (0, head(B, Kind::AllSettled, A, THENABLE)),
            (0, head(B, Kind::AllSettled, CTOR, REJECT)),
            (2, tail(B, B, Ok(Value::Object(ObjectId::new(u32::MAX))))),
            (2, tail(B, REJECT, reason)),
            (2, tail(A, B, reason)),
            (2, tail(B, A, reason)),
        ] {
            let mut bad = pair;
            bad[index] = item;
            let bad_value = matches!(item, Function::Element(e)
                if matches!(e.result(), Some(Ok(Value::Object(_)))));
            assert_invalid(check_elements(&policy, bad), bad_value);
        }
        for kind in [Kind::All, Kind::Any] {
            let first = head(B, kind, A, REJECT);
            for result in [Ok(Value::Null), Err(Value::Null)] {
                let last = tail(B, B, result);
                let restored = check_elements(&policy, [first, other, last, other]);
                if result.is_ok() == (kind == Kind::All) {
                    restored.unwrap();
                } else {
                    assert!(matches!(restored, Err(SnapshotError::Invalid)));
                }
            }
        }
    }
}

/// Both preparation and commit must check the entire admitted extent.
/// Drift after successful selection leaves the queue and charges untouched.
#[test]
fn changed_views_during_realm_capture() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut jobs = Jobs::new();
        let (mut promise, pair) = Promise::new(A);
        ready(jobs.reserve(&host, &mut budget)).unwrap();
        jobs.then(&host, &mut budget, &mut promise, FORWARD, RealmId::PRIMARY)
            .unwrap();
        assert!(promise.claim(pair));
        let outcome = Settlement::Fulfilled(Value::Null);
        *host.mode.lock().unwrap() = Mode::LongWrite;
        assert!(matches!(
            jobs.prepare_settlement(promise, pair, outcome, |_| unreachable!()),
            Err(Fault::Capacity)
        ));
        *host.mode.lock().unwrap() = Mode::Exact;
        let plan = jobs
            .prepare_settlement(promise, pair, outcome, |_| Ok(RealmId::new(2)))
            .unwrap();
        *host.mode.lock().unwrap() = Mode::LongWrite;
        assert!(matches!(
            plan.commit(&host, &mut budget),
            Err(Fault::Capacity)
        ));
        assert_eq!(budget.used(Resource::Jobs), 0);
        assert_eq!(jobs.ready(), 0);
        *host.mode.lock().unwrap() = Mode::Exact;
        let plan = jobs
            .prepare_settlement(promise, pair, outcome, |_| Ok(RealmId::PRIMARY))
            .unwrap();
        promise = plan.commit(&host, &mut budget).unwrap();
        assert_eq!(promise.result(), Some(outcome));
        assert_eq!(
            jobs.peek().unwrap().unwrap().context.realm,
            RealmId::PRIMARY
        );
        assert_eq!(budget.used(Resource::Jobs), 1);
    }
}

/// A ready rejection carries the realm of its rejection handler. The
/// fulfillment handler can belong to a different global. Reject absent,
/// unrelated and noncanonical links without leaking the queue reservation.
#[test]
fn captured_reaction_realm() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        let slots = 2 * Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 5;
        ready(heap.reserve(&host, &mut budget, slots, 0)).unwrap();
        heap.initialize_roots(&host, &mut budget).unwrap();
        let global = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::Global, global).unwrap();
        let id = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let func = ObjectKind::Builtin(Builtin::Promise(PromiseMethod::Constructor));
        let local = heap.create_object(&host, &mut budget, func, None).unwrap();
        let mut batch = heap.batch();
        let realm = batch
            .append_roots(&host, &mut budget, NonZeroU32::MIN)
            .unwrap();
        let foreign = batch.create_object(&host, &mut budget, func, None).unwrap();
        batch.commit();
        let mut promise = Promise::completed(id, Err(Value::Undefined));
        let reactions = Reactions::Then {
            fulfilled: Some(local),
            rejected: Some(foreign),
            capability: Callbacks {
                resolve: local,
                reject: local,
            },
        };
        let mut jobs = Jobs::new();
        ready(jobs.reserve(&host, &mut budget)).unwrap();
        jobs.then(&host, &mut budget, &mut promise, reactions, realm)
            .unwrap();
        heap.set_kind(id, ObjectKind::Promise(promise)).unwrap();

        let mut tape = Tape::default();
        let mut out = Encoder::realm(&host, &mut tape, &budget, 0).unwrap();
        write_snapshot(&mut out, &heap, &jobs).unwrap();
        let checkpoint = out.finish().unwrap();
        assert_eq!(tape.0[3], Atom::U8(255));
        assert_eq!(tape.0[4], Atom::U32(realm.index()));
        assert_eq!(tape.0[10], Atom::U32(foreign.index()));
        let mut restore = |mut tape: Tape| {
            let (mut input, mut budget) = Decoder::realm(&host, &mut tape, &checkpoint, &policy)?;
            let jobs = ready(read_snapshot(
                &host,
                &mut budget,
                &mut input,
                &mut heap,
                0,
                jillclimb_job_snapshot::Links {
                    valid_bigint: |_| false,
                    resolve: |_| panic!("legacy jobs cannot name a source"),
                },
                |_, _, _| Ok(false),
            ));
            if jobs.is_err() {
                assert_eq!(budget.used(Resource::Jobs), 0);
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
            let jobs = jobs?;
            input.finish()?;
            Ok(jobs)
        };
        for (index, value) in [
            (4, Atom::U32(0)),
            (4, Atom::U32(local.index())),
            (4, Atom::U32(u32::MAX)),
            (5, Atom::U8(255)),
            // An import reaction cannot capture a secondary realm.
            (5, Atom::U8(4)),
            (10, Atom::U32(local.index())),
        ] {
            let mut broken = tape.clone();
            broken.0[index] = value;
            assert_invalid(restore(broken), index == 4 && value != Atom::U32(0));
        }
        let mut omitted = tape.clone();
        omitted.0.drain(3..=4);
        assert!(matches!(restore(omitted), Err(SnapshotError::Invalid)));
        let mut forged = tape.clone();
        forged.0[0] = Atom::U32(32);
        forged.0[5] = Atom::U8(254);
        assert!(matches!(restore(forged), Err(SnapshotError::Invalid)));
        assert_eq!(restore(tape).unwrap().peek().unwrap(), jobs.peek().unwrap());
    }
}

/// A handlerless reaction checks the old captured realm before adopting
/// the forward callback's realm. Neither version accepts the other's link.
#[test]
fn forwarding_realm_migration() {
    let host = Store::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let slots = 2 * Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 4;
    ready(heap.reserve(&host, &mut budget, slots, 0)).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let global = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::Global, global).unwrap();
    let id = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let mut batch = heap.batch();
    let foreign = batch
        .append_roots(&host, &mut budget, NonZeroU32::MIN)
        .unwrap();
    let func = ObjectKind::Builtin(Builtin::Promise(PromiseMethod::Constructor));
    let callback = batch.create_object(&host, &mut budget, func, None).unwrap();
    batch.commit();
    let reactions = Reactions::Then {
        fulfilled: None,
        rejected: None,
        capability: Callbacks {
            resolve: callback,
            reject: callback,
        },
    };
    for version in [29, 30] {
        for captured in [RealmId::PRIMARY, foreign] {
            let mut jobs = Jobs::new();
            let mut budget = Budget::new(&policy);
            let mut promise = Promise::completed(id, Err(Value::Undefined));
            ready(jobs.reserve(&host, &mut budget)).unwrap();
            jobs.then(&host, &mut budget, &mut promise, reactions, captured)
                .unwrap();
            heap.set_kind(id, ObjectKind::Promise(promise)).unwrap();
            let mut tape = Tape::default();
            let mut out = Encoder::new(&host, &mut tape, &budget, version).unwrap();
            write_snapshot(&mut out, &heap, &jobs).unwrap();
            let checkpoint = out.finish().unwrap();
            let (mut input, mut budget) =
                Decoder::realm(&host, &mut tape, &checkpoint, &policy).unwrap();
            let result = ready(read_snapshot(
                &host,
                &mut budget,
                &mut input,
                &mut heap,
                0,
                jillclimb_job_snapshot::Links {
                    valid_bigint: |_| false,
                    resolve: |_| unreachable!(),
                },
                |_, _, _| Ok(false),
            ));
            if (version == 29) == (captured == RealmId::PRIMARY) {
                let queued = result.unwrap().peek().unwrap().unwrap();
                assert_eq!(queued.context.realm, foreign);
                assert_eq!(queued.context.source, None);
                input.finish().unwrap();
            } else {
                assert!(matches!(result, Err(SnapshotError::Invalid)));
            }
        }
    }
}

/// Restore reserves the original total regardless of how many jobs are ready.
/// Ordered requests rebuild separate queues and reject a changed count or tag.
#[test]
fn request_reservations_and_fifo() {
    let callbacks = Callbacks {
        resolve: RESOLVE,
        reject: REJECT,
    };
    let records = [
        Request {
            completion: Resumption::Next(Value::Undefined),
            callbacks,
        },
        Request {
            completion: Resumption::Return(Value::Null),
            callbacks,
        },
        Request {
            completion: Resumption::Throw(Value::Boolean(false)),
            callbacks,
        },
    ];
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut live = Budget::new(&policy);
        let mut jobs = Jobs::new();
        let mut queue = Requests::EMPTY;
        for record in records {
            ready(jobs.reserve(&host, &mut live)).unwrap();
            jobs.push_request(&host, &mut live, A, &mut queue, record)
                .unwrap();
        }
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &live, 1).unwrap();
        out.size(jobs.capacity()).unwrap();
        out.u32(jobs.ready()).unwrap();
        assert!(matches!(
            Requests::EMPTY.write_snapshot(&mut out, &jobs, A),
            Err(SnapshotError::Invalid)
        ));
        queue.write_snapshot(&mut out, &jobs, A).unwrap();
        let checkpoint = out.finish().unwrap();
        let restore = |mut tape: Tape, policy: &Policy| {
            let (mut input, mut budget) = Decoder::new(&host, &mut tape, &checkpoint, policy, 1)?;
            let mut queue = Requests::EMPTY;
            let result = ready(Jobs::read_snapshot(
                &host,
                &mut budget,
                &mut input,
                0,
                |input, ready, staged| {
                    if ready != 0 {
                        return Err(SnapshotError::Invalid);
                    }
                    let (mut result, original) = Promise::new(B);
                    assert!(result.reserve_result(original));
                    assert!(!result.reserve_result(original));
                    assert!(!result.claim(original));
                    assert!(staged.open_result(&mut result));
                    assert!(!staged.open_result(&mut result));
                    assert!(result.claim(original));
                    assert!(!result.reserve_result(original));
                    queue = staged.read_requests(input, A, |_, ids| {
                        if ids == callbacks {
                            Ok(())
                        } else {
                            Err(Fault::InvalidState)
                        }
                    })?;
                    Ok(())
                },
            ));
            if result.is_err() {
                assert_eq!(budget.used(Resource::Jobs), 0);
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
            let mut restored = result?;
            input.finish()?;
            assert_eq!(budget.used(Resource::Jobs), 3);
            for request in records {
                assert_eq!(
                    restored
                        .pop_request(&host, &mut budget, A, &mut queue)
                        .unwrap(),
                    request
                );
            }
            assert_eq!(budget.used(Resource::Jobs), 0);
            Ok::<_, SnapshotError<io::Error, Infallible>>(())
        };
        for (index, atom) in [
            (3, Atom::U32(0)),
            (3, Atom::U32(2)),
            (3, Atom::U32(4)),
            (8, Atom::U8(3)),
            (15, Atom::U32(99)),
        ] {
            let mut bad = tape.clone();
            bad.0[index] = atom;
            assert_invalid(restore(bad, &policy), index == 15);
        }
        let mut limits = policy;
        for cap in [0, 2] {
            limits.set(Resource::Jobs, Limit::Finite(cap));
            assert!(matches!(
                restore(tape.clone(), &limits),
                Err(SnapshotError::Fault(Fault::Exhausted(Resource::Jobs)))
            ));
        }
        limits.set(Resource::Jobs, Limit::Finite(3));
        restore(tape, &limits).unwrap();
    }
}

/// Unknown element tags fail before consuming the next field.
#[test]
fn unknown_element_tag() {
    use jillclimb_snapshot::SNAPSHOT_VERSION;

    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let budget = Budget::new(&policy);
        let checkpoint = Checkpoint::from_trusted_parts(&host, &budget, 10).unwrap();
        for tag in 4..=u8::MAX {
            let mut tape = Tape(VecDeque::from([
                Atom::U32(SNAPSHOT_VERSION),
                Atom::U32(RESOLVE.index()),
                Atom::U8(tag),
                Atom::U8(255),
            ]));
            let (mut input, _) = Decoder::realm(&host, &mut tape, &checkpoint, &policy).unwrap();
            assert!(matches!(
                Element::read_snapshot(&mut input),
                Err(SnapshotError::Record(SnapshotRecordError::ValueTag))
            ));
            assert_eq!(tape.0, [Atom::U8(255)]);
        }
    }
}

fn pending_imports(host: &Store, policy: &Policy) -> Instance {
    let mut instance = Instance::empty(host, policy);
    for id in [RESOLVE, REJECT] {
        let f = Function::Thunk(Settlement::Rejected(Value::Null));
        instance
            .heap
            .set_kind(id, ObjectKind::PromiseFunction(f))
            .unwrap();
    }
    let specifier = instance
        .heap
        .intern(host, &mut instance.budget, &[0xd800])
        .unwrap();
    for id in [A, B] {
        let (mut p, _) = Promise::new(id);
        let load = Import {
            promise: id,
            referrer: 5,
            name: jillclimb_value::ModuleName::source(specifier),
        };
        ready(instance.jobs.reserve(host, &mut instance.budget)).unwrap();
        instance
            .jobs
            .import(host, &mut instance.budget, &mut p, load)
            .unwrap();
        instance.heap.set_kind(id, ObjectKind::Promise(p)).unwrap();
    }
    instance
}

/// Every queue field can refuse a save. The codec's first error survives
/// simultaneous cancellation, and retry writes the original sequence.
#[test]
fn queue_export_stops_at_the_first_codec_error() {
    struct Prefix<'a> {
        host: &'a Store,
        expected: &'a VecDeque<Atom>,
        next: usize,
        stop: usize,
    }

    impl Writer for Prefix<'_> {
        type Error = io::Error;

        fn write(&mut self, atom: Atom) -> io::Result<()> {
            assert!(!self.host.cancelled());
            assert_eq!(atom, self.expected[self.next]);
            if self.next == self.stop {
                self.host.cancel.store(true, Relaxed);
                return Err(io::ErrorKind::WriteZero.into());
            }
            self.next += 1;
            Ok(())
        }
    }

    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut imports = pending_imports(&host, &policy);
        let Some(Job::Import(load)) = imports.jobs.pop(&host, &mut imports.budget).unwrap() else {
            panic!("missing module load");
        };
        let ObjectKind::Promise(mut promise) = imports.heap.kind(load.promise).unwrap() else {
            panic!("missing module promise");
        };
        imports
            .jobs
            .imported(
                &host,
                &mut imports.budget,
                &mut promise,
                Err(Value::Number(-0.0)),
            )
            .unwrap();
        imports
            .heap
            .set_kind(load.promise, ObjectKind::Promise(promise))
            .unwrap();

        for source in [Instance::example(&host, &policy), imports] {
            let mut tape = Tape::default();
            let mut out = Encoder::new(&host, &mut tape, &source.budget, 1).unwrap();
            write_snapshot(&mut out, &source.heap, &source.jobs).unwrap();
            let saved = out.finish().unwrap();
            let count = tape.0.len();
            for stop in 0..=count {
                let mut writer = Prefix {
                    host: &host,
                    expected: &tape.0,
                    next: 0,
                    stop,
                };
                let result = (|| {
                    let mut out = Encoder::new(&host, &mut writer, &source.budget, 1)?;
                    write_snapshot(&mut out, &source.heap, &source.jobs)?;
                    out.finish()
                })();
                assert_eq!(writer.next, stop);
                if stop < count {
                    assert!(
                        matches!(result, Err(SnapshotError::Codec(e)) if e.kind()==io::ErrorKind::WriteZero)
                    );
                    assert!(host.cancel.swap(false, Relaxed));
                } else {
                    let retry = result.unwrap();
                    assert_eq!(retry.bytes(), saved.bytes());
                    for &resource in Resource::ALL {
                        assert_eq!(retry.budget().used(resource), saved.budget().used(resource));
                    }
                }
            }
        }
    }
}

/// Every pending import must link to exactly one job of the same phase.
/// A provisional import cannot issue callbacks or admit an invalid name.
#[test]
fn load_jobs_link_once() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut source = pending_imports(&host, &policy);
        let (point, tape) = source.write(&host);
        let restored = Instance::restore(&host, tape.clone(), &point, &policy).unwrap();
        assert_eq!(restored.write(&host).1, tape);
        let end = tape.0.len();
        for (offset, atom) in [
            (2, Atom::U32(1)),
            (4, Atom::U8(0)),
            (4, Atom::U8(7)),
            (end - 3, Atom::U32(A.index())),
            (end - 1, Atom::U32(CTOR.index())),
        ] {
            let mut changed = tape.clone();
            changed.0[offset] = atom;
            let error = Instance::restore(&host, changed, &point, &policy)
                .err()
                .unwrap();
            if offset == end - 1 {
                assert!(matches!(
                    error,
                    SnapshotError::Record(SnapshotRecordError::Reference)
                ));
            } else {
                assert!(matches!(error, SnapshotError::Invalid));
            }
        }
        source
            .heap
            .set_kind(
                RESOLVE,
                ObjectKind::PromiseFunction(Function::Resolve(Promise::new(A).1)),
            )
            .unwrap();
        let (point, tape) = source.write(&host);
        assert!(matches!(
            Instance::restore(&host, tape, &point, &policy),
            Err(SnapshotError::Invalid)
        ));
    }
}

/// Rejections preserve the original value even in a stream consisting of
/// minimum-size jobs. Invalid namespace and `BigInt` links cannot enter a job.
#[test]
fn imported_rejections_round_trip() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        for reason in [
            Value::Undefined,
            Value::Object(THENABLE),
            Value::Number(-0.0),
            Value::Number(f64::NAN),
        ] {
            let mut source = pending_imports(&host, &policy);
            for id in [A, B] {
                let ObjectKind::Promise(mut promise) = source.heap.kind(id).unwrap() else {
                    panic!("missing promise")
                };
                source.jobs.pop(&host, &mut source.budget).unwrap();
                source
                    .jobs
                    .imported(&host, &mut source.budget, &mut promise, Err(reason))
                    .unwrap();
                source
                    .heap
                    .set_kind(id, ObjectKind::Promise(promise))
                    .unwrap();
            }
            let (point, tape) = source.write(&host);
            let mut replay = Instance::restore(&host, tape.clone(), &point, &policy).unwrap();
            assert_eq!(replay.write(&host).1, tape);
            for id in [A, B] {
                let Some(Job::Imported {
                    promise,
                    result: Err(value),
                }) = replay.jobs.pop(&host, &mut replay.budget).unwrap()
                else {
                    panic!("missing rejection")
                };
                assert_eq!(promise, id);
                assert!(reason.same_value(value));
            }
            if matches!(reason, Value::Object(_)) {
                let end = tape.0.len();
                let mut wrong_kind = tape.clone();
                wrong_kind.0[end - 2] = Atom::U8(8);
                assert!(matches!(
                    Instance::restore(&host, wrong_kind, &point, &policy),
                    Err(SnapshotError::Record(SnapshotRecordError::Reference))
                ));
                let mut ordinary = tape;
                ordinary.0[end - 3] = Atom::U8(1);
                ordinary.0.remove(end - 2);
                assert!(matches!(
                    Instance::restore(&host, ordinary, &point, &policy),
                    Err(SnapshotError::Invalid)
                ));
            }
        }
    }
}

/// A claimed pair is busy and a reserved result cannot be serialized.
/// Self-rejection is legal, but the same object cannot fulfill itself.
#[test]
fn snapshots_preserve_resolver_state() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let budget = Budget::new(&policy);
        let encode = |promise: Promise| -> Result<_, SnapshotError<_, _>> {
            let mut tape = Tape::default();
            let mut out = Encoder::new(&host, &mut tape, &budget, 1)?;
            promise.write_snapshot(&mut out)?;
            Ok((out.finish()?, tape))
        };
        let (mut pending, pair) = Promise::new(A);
        let mut preparing = Promise::unpublished_disposal(A);
        assert!(!pair.issued(preparing));
        assert!(!preparing.claim(pair));
        assert!(matches!(encode(preparing), Err(SnapshotError::Busy)));
        let mut claimed = pending;
        assert!(claimed.claim(pair));
        assert!(matches!(encode(claimed), Err(SnapshotError::Busy)));
        assert!(pending.reserve_result(pair));
        assert!(matches!(encode(pending), Err(SnapshotError::Invalid)));

        let rejected = Promise::completed(A, Err(Value::Object(A)));
        let (checkpoint, tape) = encode(rejected).unwrap();
        let decode = |mut tape: Tape| -> Result<_, SnapshotError<_, _>> {
            let (mut input, _) = Decoder::new(&host, &mut tape, &checkpoint, &policy, 1)?;
            let promise = Promise::read_snapshot(&mut input)?;
            input.finish()?;
            Ok(promise)
        };
        let mut changed = tape.clone();
        assert_eq!(changed.0[4], Atom::U8(3));
        changed.0[4] = Atom::U8(2);
        assert_invalid(decode(changed), false);
        assert_eq!(decode(tape).unwrap(), rejected);
    }
}

/// An import owner may precede the evaluation that links it. Restore
/// must still reject the owner if the last promise supplies no reaction.
#[test]
fn an_import_needs_an_evaluation_reaction() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut source = pending_imports(&host, &policy);
        let Some(Job::Import(request)) = source.jobs.pop(&host, &mut source.budget).unwrap() else {
            panic!("missing import")
        };
        assert_eq!(request.promise, A);
        source
            .heap
            .set_kind(A, ObjectKind::Promise(Promise::new(A).0))
            .unwrap();
        let (checkpoint, tape) = source.write(&host);
        let mut changed = tape.clone();
        assert_eq!(changed.0[4], Atom::U8(0));
        changed.0[4] = Atom::U8(8);
        assert_invalid(
            Instance::restore(&host, changed, &checkpoint, &policy),
            false,
        );
        let restored = Instance::restore(&host, tape.clone(), &checkpoint, &policy).unwrap();
        assert_eq!(restored.write(&host).1, tape);
    }
}

/// A dormant pointer from another arena cannot serialize an import job
/// or attach either kind of reaction to the wrong promise.
#[test]
fn export_checks_dormant_owners() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut source = Instance::empty(&host, &policy);
        let (mut a, _) = Promise::new(A);
        ready(source.jobs.reserve(&host, &mut source.budget)).unwrap();
        source
            .jobs
            .then(&host, &mut source.budget, &mut a, FORWARD, RealmId::PRIMARY)
            .unwrap();
        source.heap.set_kind(A, ObjectKind::Promise(a)).unwrap();

        let capture = |heap: &Heap<Store>, jobs: &Jobs<Store>| -> Result<_, SnapshotError<_, _>> {
            let mut tape = Tape::default();
            let mut out = Encoder::new(&host, &mut tape, &source.budget, 1)?;
            write_snapshot(&mut out, heap, jobs)?;
            out.finish()?;
            Ok(tape)
        };
        let expected = capture(&source.heap, &source.jobs).unwrap();
        let mut other = Jobs::<Store>::default();
        let mut budget = Budget::new(&policy);
        let (mut owner, _) = Promise::new(A);
        ready(other.reserve(&host, &mut budget)).unwrap();
        other.import(&host, &mut budget, &mut owner, LOAD).unwrap();
        assert_invalid(capture(&source.heap, &other), false);
        assert_eq!(
            other.pop(&host, &mut budget).unwrap(),
            Some(Job::Import(LOAD))
        );
        let (mut b, _) = Promise::new(B);
        other
            .await_import(&host, &mut budget, &mut owner, &mut b, THENABLE)
            .unwrap();
        assert_invalid(capture(&source.heap, &other), false);

        let mut queue = Jobs::<Store>::default();
        let mut budget = Budget::new(&policy);
        ready(queue.reserve(&host, &mut budget)).unwrap();
        let (mut b, _) = Promise::new(B);
        queue
            .then(&host, &mut budget, &mut b, FORWARD, RealmId::PRIMARY)
            .unwrap();
        assert_invalid(capture(&source.heap, &queue), false);
        source.heap.set_kind(A, ObjectKind::Promise(b)).unwrap();
        assert_invalid(capture(&source.heap, &queue), false);
        source.heap.set_kind(A, ObjectKind::Promise(a)).unwrap();
        assert_eq!(capture(&source.heap, &source.jobs).unwrap(), expected);
    }
}

/// A dormant import and a generator request share storage but only
/// the request spends a job. A failed link must release both reservations.
#[test]
fn partial_job_restore_releases_the_arena() {
    #[derive(Clone, Copy)]
    enum Link {
        Valid,
        ReadyTooSoon,
        ExtraReaction,
        BeforeImport(Mode),
        BeforeRequest(Mode),
    }

    let request = Request {
        completion: Resumption::Throw(Value::Object(A)),
        callbacks: Callbacks {
            resolve: RESOLVE,
            reject: REJECT,
        },
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut live = Budget::new(&policy);
        let mut jobs = Jobs::<Store>::default();
        let (mut owner, resolver) = Promise::new(A);
        let (mut evaluation, producer) = Promise::new(B);
        ready(jobs.reserve(&host, &mut live)).unwrap();
        jobs.import(&host, &mut live, &mut owner, LOAD).unwrap();
        assert_eq!(jobs.pop(&host, &mut live).unwrap(), Some(Job::Import(LOAD)));
        jobs.await_import(&host, &mut live, &mut owner, &mut evaluation, THENABLE)
            .unwrap();
        let mut requests = Requests::EMPTY;
        ready(jobs.reserve(&host, &mut live)).unwrap();
        jobs.push_request(&host, &mut live, CTOR, &mut requests, request)
            .unwrap();
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &live, 1).unwrap();
        owner.write_snapshot(&mut out).unwrap();
        evaluation.write_snapshot(&mut out).unwrap();
        out.size(jobs.capacity()).unwrap();
        out.u32(jobs.ready()).unwrap();
        requests.write_snapshot(&mut out, &jobs, CTOR).unwrap();
        let checkpoint = out.finish().unwrap();
        drop(jobs);

        let restore = |cut| {
            let mut copy = tape.clone();
            let (mut input, mut budget) = Decoder::new(&host, &mut copy, &checkpoint, &policy, 1)?;
            let mut a = Promise::read_snapshot(&mut input)?;
            let mut b = Promise::read_snapshot(&mut input)?;
            let mut requests = Requests::EMPTY;
            let result = ready(Jobs::<Store>::read_snapshot(
                &host,
                &mut budget,
                &mut input,
                0,
                |input, count, staged| {
                    assert_eq!(count, 0);
                    if let Link::BeforeImport(mode) = cut {
                        *host.mode.lock().unwrap() = mode;
                    }
                    staged.import_reaction(
                        &mut a,
                        &mut b,
                        THENABLE,
                        matches!(cut, Link::ReadyTooSoon).then_some(jillclimb_jobs::JobContext {
                            realm: jillclimb_value::RealmId::PRIMARY,
                            source: None,
                        }),
                    )?;
                    if matches!(cut, Link::ExtraReaction) {
                        staged.reaction(&mut b, FORWARD, None)?;
                    }
                    requests = staged.read_requests(input, CTOR, |value, callbacks| {
                        assert_eq!(value, Value::Object(A));
                        assert_eq!(callbacks, request.callbacks);
                        if let Link::BeforeRequest(mode) = cut {
                            *host.mode.lock().unwrap() = mode;
                        }
                        Ok(())
                    })?;
                    Ok(())
                },
            ));
            *host.mode.lock().unwrap() = Mode::Exact;

            if result.is_err() {
                assert_eq!(budget.used(Resource::Jobs), 0);
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
                assert_eq!(Arc::strong_count(&host.mode), 1);
                assert_eq!(requests, Requests::EMPTY);
            }
            let mut jobs = result?;
            input.finish()?;
            assert_eq!(budget.used(Resource::Jobs), 1);
            assert_eq!(
                budget.used(Resource::MemoryBytes),
                live.used(Resource::MemoryBytes)
            );
            assert_eq!(
                jobs.pop_request(&host, &mut budget, CTOR, &mut requests)
                    .unwrap(),
                request
            );
            assert_eq!(requests, Requests::EMPTY);
            assert!(!a.claim(resolver));
            assert!(b.claim(producer));
            let result = Settlement::Fulfilled(Value::Undefined);
            let b = jobs
                .prepare_settlement(b, producer, result, |_| Ok(RealmId::PRIMARY))?
                .commit(&host, &mut budget)?;
            let Some(Job::ImportReaction(reaction)) = jobs.pop(&host, &mut budget)? else {
                panic!("missing dormant import")
            };
            assert_eq!(reaction.start(&mut a, &b), Some((resolver, Ok(THENABLE))));
            assert_eq!(reaction.start(&mut a, &b), None);
            assert_eq!(budget.used(Resource::Jobs), 0);
            Ok(())
        };
        for cut in [Link::ReadyTooSoon, Link::ExtraReaction] {
            assert_invalid(restore(cut), false);
        }
        for cut in [
            Link::BeforeImport(Mode::LongWrite),
            Link::BeforeRequest(Mode::LongWrite),
        ] {
            assert!(matches!(
                restore(cut),
                Err(SnapshotError::Fault(Fault::Capacity))
            ));
        }
        assert!(matches!(
            restore(Link::BeforeRequest(Mode::ReplaySlot)),
            Err(SnapshotError::Fault(Fault::InvalidState))
        ));
        assert!(matches!(
            restore(Link::BeforeRequest(Mode::Cancelled)),
            Err(SnapshotError::Fault(Fault::Cancelled))
        ));
        restore(Link::Valid).unwrap();
    }
}

/// A disposal owns its result even if the return method created the source
/// after the result. Only the recorded source can link it, exactly once.
#[test]
fn iterator_disposal_owners() {
    const DISPOSING: u8 = 9;
    const DISPOSAL: u8 = 2;
    let host = Store::default();
    let policy = Policy::default();
    for (source, output) in [(A, B), (B, A)] {
        for settled in [false, true] {
            for count in 0..=2 {
                let mut instance = Instance::empty(&host, &policy);
                let capacity = 2;
                let ready = if settled { count } else { 0 };
                instance
                    .budget
                    .charge(
                        &host,
                        Resource::MemoryBytes,
                        capacity * size_of::<JobSlot>(),
                    )
                    .unwrap();
                instance
                    .budget
                    .charge(&host, Resource::Jobs, ready)
                    .unwrap();
                let mut tape = Tape::default();
                let mut out = Encoder::new(&host, &mut tape, &instance.budget, 1).unwrap();
                for id in [A, B] {
                    out.u32(id.index()).unwrap();
                    out.u32(0).unwrap();
                    out.flag(id == source && count != 0).unwrap();
                    if id == output {
                        out.u8(DISPOSING).unwrap();
                        out.u32(source.index()).unwrap();
                    } else if settled {
                        out.u8(2).unwrap();
                        out.value(Value::Null).unwrap();
                    } else {
                        out.u8(0).unwrap();
                    }
                }
                for _ in [RESOLVE, REJECT] {
                    Function::Thunk(Settlement::Fulfilled(Value::Undefined))
                        .write_snapshot(&mut out)
                        .unwrap();
                }
                out.size(capacity).unwrap();
                out.u32(ready as u32).unwrap();
                if !settled && count != 0 {
                    out.u32(count as u32).unwrap();
                }
                for _ in 0..count {
                    if settled {
                        out.u8(0).unwrap();
                        out.u32(source.index()).unwrap();
                    }
                    out.u8(DISPOSAL).unwrap();
                    out.u32(output.index()).unwrap();
                }
                let checkpoint = out.finish().unwrap();
                let restore = |record| Instance::restore(&host, record, &checkpoint, &policy);
                if count != 1 {
                    assert_invalid(restore(tape), false);
                    continue;
                }
                let restored = restore(tape.clone()).unwrap();
                assert_eq!(restored.write(&host).1, tape);
                for wrong in [source, THENABLE] {
                    let mut changed = tape.clone();
                    *changed.0.back_mut().unwrap() = Atom::U32(wrong.index());
                    assert_invalid(restore(changed), false);
                }
                let owner = tape
                    .0
                    .iter()
                    .position(|&a| a == Atom::U8(DISPOSING))
                    .unwrap();
                for wrong in [output, THENABLE] {
                    let mut changed = tape.clone();
                    assert_eq!(changed.0[owner + 1], Atom::U32(source.index()));
                    changed.0[owner + 1] = Atom::U32(wrong.index());
                    assert_invalid(restore(changed), false);
                }
            }
        }
    }
}
