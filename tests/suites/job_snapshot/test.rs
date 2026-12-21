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

use jillclimb_heap::{FreshPromise, Heap, HeapHost, HeapSlot, ImportShell, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, PromiseMethod, WellKnownSymbol};
use jillclimb_job_snapshot::{read_snapshot, write_snapshot};
use jillclimb_jobs::{
    Callback, Callbacks, Function, Import, ImportDelivery, IssueTarget, Job, JobHost, JobSlot,
    Jobs, OwnedJobs, Promise, Reactions, Request, Requests, Resumption, Settlement,
};
use jillclimb_policy::{Budget, Fault, Host, Limit, OwnedBudget, Policy, Resource};
use jillclimb_promise_elements::{Element, Kind};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer,
};
use jillclimb_value::{ObjectId, RealmId, StringId, Value};

// This fixture imports live records in allocation order. Rejections may
// retain this earlier object before the job graph is restored.
const REASON: ObjectId = ObjectId::new(0);
const A: ObjectId = ObjectId::new(1);
const B: ObjectId = ObjectId::new(2);
const RESOLVE: ObjectId = ObjectId::new(3);
const REJECT: ObjectId = ObjectId::new(4);
const THENABLE: ObjectId = ObjectId::new(5);
const CTOR: ObjectId = ObjectId::new(6);
const CALLBACKS: Callbacks = Callbacks {
    resolve: RESOLVE,
    reject: REJECT,
};
const FORWARD: Reactions = Reactions::Then {
    fulfilled: None,
    rejected: None,
    capability: Callbacks {
        resolve: CTOR,
        reject: CTOR,
    },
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
    type RequestOwner = jillclimb_heap::RequestOwner;
    type JobBuffer = Buffer;

    fn request_arenas() -> &'static jillclimb_jobs::RequestArenas {
        static ARENAS: jillclimb_jobs::RequestArenas = jillclimb_jobs::RequestArenas::new();
        &ARENAS
    }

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
            self.slots.swap(0, 1);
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

type Shells = [Option<ImportShell>; 2];

struct Instance {
    heap: OwnedHeap<Store>,
    jobs: OwnedJobs<Store>,
    budget: OwnedBudget,
}

impl Instance {
    // Supply precisely the object identities present in the enclosing heap
    // section. The four Promise-specific records use the production codecs.
    fn empty(host: &Store, policy: &Policy) -> Self {
        Self::with_promises(host, policy, &[])
    }

    fn with_promises(host: &Store, policy: &Policy, promises: &[Promise]) -> Self {
        Self::with_slots(host, policy, &[], 0, promises, &[])
            .unwrap()
            .0
    }

    fn with_imports(
        host: &Store,
        policy: &Policy,
        pending: &[ObjectId],
        referrer: u32,
    ) -> (Self, Shells) {
        let promises = [A, B].map(|id| Promise::new(id).0);
        Self::with_slots(host, policy, pending, referrer, &promises, &[]).unwrap()
    }

    fn with_slots(
        host: &Store,
        policy: &Policy,
        pending: &[ObjectId],
        referrer: u32,
        promises: &[Promise],
        generators: &[ObjectId],
    ) -> Result<(Self, Shells), Fault<io::Error>> {
        let mut budget = Budget::new(policy);
        let (heap, imports) =
            Self::populate(host, &mut budget, pending, referrer, promises, generators)?;
        Ok((
            Self {
                heap,
                budget,
                jobs: OwnedJobs::new(),
            },
            imports,
        ))
    }

    fn populate(
        host: &Store,
        budget: &mut Budget,
        pending: &[ObjectId],
        referrer: u32,
        promises: &[Promise],
        generators: &[ObjectId],
    ) -> Result<(OwnedHeap<Store>, Shells), Fault<io::Error>> {
        let mut imports = [None, None];
        let mut heap = Heap::new();
        ready(heap.reserve(host, budget, 7, 0))?;
        for id in [REASON, A, B, RESOLVE, REJECT, THENABLE] {
            if pending.contains(&id) {
                imports[usize::from(id == B)] = Some(
                    heap.create_import_shell(host, budget, None, Some(referrer))
                        .unwrap(),
                );
                continue;
            }
            let kind = if generators.contains(&id) {
                ObjectKind::AsyncGenerator(jillclimb_heap::AsyncGenerator::SuspendedStart)
            } else {
                promises
                    .iter()
                    .copied()
                    .find(|p| p.id() == id)
                    .map_or(ObjectKind::Ordinary, ObjectKind::Promise)
            };
            assert_eq!(heap.create_object(host, budget, kind, None)?, id);
        }
        assert_eq!(
            heap.create_object(
                host,
                budget,
                ObjectKind::Builtin(Builtin::Promise(PromiseMethod::Constructor)),
                None
            )
            .unwrap(),
            CTOR
        );
        Ok((heap, imports))
    }

    fn provisional(
        host: &Store,
        budget: &mut OwnedBudget,
        promises: &[Promise],
    ) -> Result<OwnedHeap<Store>, Fault<io::Error>> {
        Ok(Self::populate(host, budget.host_setup().budget(), &[], 0, promises, &[])?.0)
    }

    fn example(host: &Store, policy: &Policy) -> Self {
        Self::with_callback(host, policy, Function::Resolve(Promise::new(A).1))
    }

    fn with_callback(host: &Store, policy: &Policy, callback: Function) -> Self {
        let (a, first) = Promise::new(A);
        let (b, second) = Promise::new(B);
        let mut this = Self::with_promises(host, policy, &[a, b]);
        this.heap
            .replace_kind(
                host,
                &mut this.budget,
                REJECT,
                ObjectKind::PromiseFunction(Function::Reject(second)),
            )
            .unwrap();
        this.heap
            .replace_kind(
                host,
                &mut this.budget,
                RESOLVE,
                ObjectKind::PromiseFunction(callback),
            )
            .unwrap();
        for (id, handler) in [(A, RESOLVE), (B, RESOLVE), (A, REJECT)] {
            let reactions = Reactions::Then {
                fulfilled: Some(handler),
                rejected: None,
                capability: CALLBACKS,
            };
            ready(this.jobs.reserve(host, &mut this.budget)).unwrap();
            this.heap
                .batch()
                .commit_reaction(
                    host,
                    &mut this.budget,
                    &mut this.jobs,
                    id,
                    reactions,
                    RealmId::PRIMARY,
                )
                .unwrap();
        }
        let mut b = promise_at(&this.heap, B);
        assert!(b.claim(second));
        let plan = this
            .heap
            .prepare_settlement(
                host,
                &mut this.budget,
                &mut this.jobs,
                (b, second),
                Settlement::Rejected(Value::Object(REASON)),
                |_| Ok(RealmId::PRIMARY),
            )
            .unwrap();
        this.heap
            .settle_promise(host, &mut this.budget, plan)
            .unwrap();
        ready(this.jobs.reserve(host, &mut this.budget)).unwrap();
        this.heap
            .adopt_promise(
                host,
                &mut this.budget,
                &mut this.jobs,
                first,
                THENABLE,
                Callback {
                    function: REJECT,
                    realm: RealmId::PRIMARY,
                },
            )
            .unwrap();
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
        let a = Promise::read_snapshot(&mut input)?;
        let b = Promise::read_snapshot(&mut input)?;
        if [a.id(), b.id()] != [A, B] {
            return Err(SnapshotError::Invalid);
        }
        let heap = match Self::provisional(host, &mut budget, &[a, b]) {
            Err(Fault::InvalidState) => return Err(SnapshotRecordError::Reference.into()),
            other => other?,
        };
        let bytes = budget.used(Resource::MemoryBytes);
        let mut instance = Self {
            heap,
            budget,
            jobs: OwnedJobs::new(),
        };
        for id in [RESOLVE, REJECT] {
            let function = Function::read_snapshot(&mut input)?;
            // This fixture installs through live edits, which already check
            // the queued round before the job section can link the graph.
            let installed = instance.heap.replace_kind(
                host,
                &mut instance.budget,
                id,
                ObjectKind::PromiseFunction(function),
            );
            if matches!(installed, Err(Fault::InvalidState)) {
                return Err(SnapshotError::Invalid);
            }
            installed?;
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

    fn capture_heap(&self, host: &Store) -> (Tape, Checkpoint) {
        // Untrusted records must enter through the production heap decoder.
        let mut tape = Tape::default();
        let mut out = Encoder::new(host, &mut tape, &self.budget, 1).unwrap();
        self.heap.write_snapshot(&mut out).unwrap();
        write_snapshot(&mut out, &self.heap, &self.jobs).unwrap();
        let checkpoint = out.finish().unwrap();
        (tape, checkpoint)
    }

    fn restore_heap(
        &self,
        host: &Store,
        policy: &Policy,
        checkpoint: &Checkpoint,
        mut data: Tape,
        id: ObjectId,
    ) -> Result<ObjectKind, SnapshotError<io::Error, Infallible>> {
        let (mut input, mut budget) = Decoder::new(host, &mut data, checkpoint, policy, 1)?;
        let mut heap = ready(Heap::stage_snapshot(
            host,
            &mut budget,
            &mut input,
            |kind| {
                Ok(matches!(
                    kind,
                    ObjectKind::Promise(_) | ObjectKind::PromiseFunction(_)
                ))
            },
        ))?;
        ready(read_snapshot(
            host,
            &mut budget,
            &mut input,
            &mut heap,
            0,
            jillclimb_job_snapshot::Links {
                valid_bigint: |_| false,
                resolve: |_| Ok(None),
            },
            |input, heap, id| {
                input.check()?;
                Ok(matches!(heap.kind(id)?, ObjectKind::Builtin(b) if b.is_constructor()))
            },
        ))?;
        input.finish()?;
        assert_eq!(
            budget.used(Resource::Fuel),
            self.budget.used(Resource::Fuel)
        );
        Ok(heap.kind(id)?)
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
        while let Some(job) = self.jobs.peek().unwrap() {
            trace.push(job);
            if let Job::Thenable {
                resolver, thenable, ..
            } = job
            {
                assert_eq!(thenable, THENABLE);
                let selection = self.jobs.select().unwrap().unwrap();
                assert_eq!(selection.job(), job);
                self.heap
                    .batch()
                    .commit_issue(
                        host,
                        &mut self.budget,
                        &mut self.jobs,
                        selection.prepare_issue().unwrap(),
                    )
                    .unwrap();
                let ObjectKind::Promise(mut promise) = self.heap.kind(A).unwrap() else {
                    panic!("missing promise")
                };
                assert!(!promise.claim(stale));
                assert!(promise.claim(resolver));
                let plan = self
                    .heap
                    .prepare_settlement(
                        host,
                        &mut self.budget,
                        &mut self.jobs,
                        (promise, resolver),
                        Settlement::Fulfilled(Value::Number(-0.0)),
                        |_| Ok(RealmId::PRIMARY),
                    )
                    .unwrap();
                self.heap
                    .settle_promise(host, &mut self.budget, plan)
                    .unwrap();
            } else {
                assert_eq!(
                    dispatch(&self.heap, &mut self.jobs, host, &mut self.budget).unwrap(),
                    Some(job)
                );
            }
        }
        trace
    }
    fn forward(&mut self, host: &Store, id: ObjectId) {
        self.heap
            .batch()
            .commit_reaction(
                host,
                &mut self.budget,
                &mut self.jobs,
                id,
                FORWARD,
                RealmId::PRIMARY,
            )
            .unwrap();
    }
}

fn promise_at(heap: &Heap<Store>, id: ObjectId) -> Promise {
    let ObjectKind::Promise(promise) = heap.kind(id).unwrap() else {
        panic!("expected a promise")
    };
    promise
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
        Some(Settlement::Rejected(Value::Object(REASON)))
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
                dispatch(
                    &instance.heap,
                    &mut instance.jobs,
                    &host,
                    &mut instance.budget,
                )
                .unwrap_err()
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
            dispatch(
                &instance.heap,
                &mut instance.jobs,
                &host,
                &mut instance.budget
            ),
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
    for (resolve, reject) in [
        (Value::Undefined, Value::Undefined),
        (Value::Null, Value::Undefined),
        (Value::Object(RESOLVE), Value::Object(REJECT)),
    ] {
        let mut instance = Instance::example(&host, &policy);
        ready(instance.heap.reserve(&host, &mut instance.budget, 1, 0)).unwrap();
        let id = instance
            .heap
            .create_executor(&host, &mut instance.budget, None)
            .unwrap();
        assert!(
            instance
                .heap
                .capture_executor(&host, &mut instance.budget, id, resolve, reject)
                .unwrap()
        );
        let kind = instance.heap.kind(id).unwrap();

        let (mut tape, checkpoint) = instance.capture_heap(&host);
        let restore = |data| instance.restore_heap(&host, &policy, &checkpoint, data, id);
        assert_eq!(restore(tape.clone()).unwrap(), kind);
        let owner = tape
            .0
            .make_contiguous()
            .windows(2)
            .position(|pair| pair == [Atom::U8(2), Atom::U32(id.index())])
            .unwrap()
            + 1;
        let fields = if matches!(resolve, Value::Object(_)) {
            4
        } else {
            2
        };
        for field in 0..fields {
            let mut bad = tape.clone();
            bad.0[owner + field] = if field == 1 {
                Atom::U8(255)
            } else {
                Atom::U32(THENABLE.index())
            };
            assert_invalid(restore(bad), field >= 2);
        }
    }
}

/// A cleanup capture and its constructor keep their meaning through restore.
#[test]
fn cleanup_live_edit() {
    let host = Store::default();
    let policy = Policy::default();
    let finally = Function::Finally {
        ctor: CTOR,
        callback: REJECT,
        rejected: false,
    };
    let mut instance = Instance::with_callback(&host, &policy, finally);
    let replacement = ObjectKind::Builtin(Builtin::Promise(PromiseMethod::Then));
    for target in [CTOR, RESOLVE] {
        assert!(matches!(
            instance
                .heap
                .replace_kind(&host, &mut instance.budget, target, replacement),
            Err(Fault::InvalidState)
        ));
    }
    for invalid in [
        Function::Finally {
            ctor: REJECT,
            callback: REJECT,
            rejected: true,
        },
        Function::Finally {
            ctor: CTOR,
            callback: THENABLE,
            rejected: false,
        },
        Function::Thunk(Settlement::Rejected(Value::Object(ObjectId::new(u32::MAX)))),
    ] {
        assert!(
            instance
                .heap
                .replace_kind(
                    &host,
                    &mut instance.budget,
                    THENABLE,
                    ObjectKind::PromiseFunction(invalid)
                )
                .is_err()
        );
    }
    let (tape, checkpoint) = instance.capture_heap(&host);
    assert_eq!(
        instance
            .restore_heap(&host, &policy, &checkpoint, tape, RESOLVE)
            .unwrap(),
        ObjectKind::PromiseFunction(finally)
    );
}

/// Cleanup callbacks and their captured return or throw values survive
/// restoration. Constructors, callable handles and values must be valid.
#[test]
fn cleanup_captures() {
    let host = Store::default();
    let policy = Policy::default();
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
        let mut instance = Instance::with_callback(&host, &policy, function);
        // Neither a cleanup nor a settlement thunk can exchange its
        // captured constructor for a callable without [[Construct]].
        let proposed = ObjectKind::PromiseFunction(Function::Finally {
            ctor: REJECT,
            callback: REJECT,
            rejected: true,
        });
        let rewrite = instance
            .heap
            .replace_kind(&host, &mut instance.budget, RESOLVE, proposed);
        assert!(matches!(rewrite, Err(Fault::InvalidState)));
        let (mut tape, checkpoint) = instance.capture_heap(&host);
        let restore = |data| instance.restore_heap(&host, &policy, &checkpoint, data, RESOLVE);
        assert_eq!(restore(tape.clone()).unwrap(), kind);
        let mut encoded = Tape::default();
        let mut out = Encoder::new(&host, &mut encoded, &instance.budget, 1).unwrap();
        function.write_snapshot(&mut out).unwrap();
        out.finish().unwrap();
        assert_eq!(encoded.0.pop_front(), Some(Atom::U32(1)));
        let callback = encoded.0.make_contiguous();
        let start = tape
            .0
            .make_contiguous()
            .windows(callback.len())
            .position(|fields| fields == callback)
            .unwrap();
        let mut bad = tape.clone();
        bad.0[start + 2] = Atom::U32(u32::MAX);
        assert!(matches!(
            restore(bad),
            Err(SnapshotError::Record(SnapshotRecordError::Reference))
        ));
        if matches!(function, Function::Finally { .. }) {
            // A callable resolve/reject function still cannot serve as the constructor.
            let mut bad = tape.clone();
            bad.0[start + 1] = Atom::U32(REJECT.index());
            assert_invalid(restore(bad), false);
            for n in [start + 1, start + 2] {
                let mut bad = tape.clone();
                bad.0[n] = Atom::U32(THENABLE.index());
                assert!(matches!(
                    restore(bad),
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
    instance.heap.replace_kind(
        &host,
        &mut instance.budget,
        A,
        ObjectKind::PromiseFunction(Function::Thunk(Settlement::Fulfilled(Value::Undefined))),
    )?;
    // Put stand-ins in a real heap packet. Only the decoder may install
    // historical handler links, including the malformed ones under test.
    let marker = Function::Thunk(Settlement::Rejected(Value::Number(-1.0)));
    for id in [B, RESOLVE, REJECT, THENABLE] {
        instance.heap.replace_kind(
            &host,
            &mut instance.budget,
            id,
            ObjectKind::PromiseFunction(marker),
        )?;
    }
    let (mut packet, _) = instance.capture_heap(&host);
    let mut encoded = Tape::default();
    let mut out = Encoder::new(&host, &mut encoded, &instance.budget, 1)?;
    marker.write_snapshot(&mut out)?;
    out.finish()?;
    assert_eq!(encoded.0.pop_front(), Some(Atom::U32(1)));
    let marker = encoded.0.make_contiguous();
    assert_eq!(packet.0.pop_front(), Some(Atom::U32(1)));
    let mut fields = &*packet.0.make_contiguous();
    let mut replacements = functions.into_iter();
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &instance.budget, 1)?;
    while let Some((&atom, rest)) = fields.split_first() {
        if let Some(tail) = fields.strip_prefix(&*marker) {
            replacements.next().unwrap().write_snapshot(&mut out)?;
            fields = tail;
        } else {
            match atom {
                Atom::U8(n) => out.u8(n)?,
                Atom::U16(n) => out.u16(n)?,
                Atom::U32(n) => out.u32(n)?,
                Atom::U64(n) => out.u64(n)?,
            }
            fields = rest;
        }
    }
    assert!(replacements.next().is_none());
    let checkpoint = out.finish()?;
    for (id, expected) in [B, RESOLVE, REJECT, THENABLE].into_iter().zip(functions) {
        assert_eq!(
            instance.restore_heap(&host, policy, &checkpoint, tape.clone(), id)?,
            ObjectKind::PromiseFunction(expected)
        );
    }
    Ok(())
}

/// Each result belongs to exactly one descending chain of the correct
/// kind. In both presets missing, repeated and forged pairs are invalid.
#[test]
fn ordered_result_links() {
    let head = |id, kind, callback, last| {
        let mut open = Element::head(id, kind, callback)
            .unwrap()
            .open(kind, callback)
            .unwrap();
        if id != last {
            open.append(last).unwrap();
        }
        Function::Element(open.close().0)
    };
    let tail = |first, result| {
        let mut open = Element::head(first, Kind::AllSettled, A)
            .unwrap()
            .open(Kind::AllSettled, A)
            .unwrap();
        let mut item = open.append(REJECT).unwrap();
        item.capture(result);
        Function::Element(item)
    };
    let reason = Err(Value::Object(CTOR));
    let pair = [
        head(B, Kind::AllSettled, A, REJECT),
        Function::RejectElement(B),
        tail(B, reason),
        Function::RejectElement(REJECT),
    ];
    let other = Function::Thunk(Settlement::Fulfilled(Value::Undefined));
    for policy in [Policy::default(), Policy::permissive()] {
        check_elements(&policy, pair).unwrap();
        // A gap is fine, but two batches cannot overlap.
        let first = head(B, Kind::AllSettled, A, B);
        check_elements(&policy, [first, other, Function::RejectElement(B), other]).unwrap();
        let overlap = [
            first,
            head(RESOLVE, Kind::AllSettled, A, RESOLVE),
            Function::RejectElement(B),
            Function::RejectElement(RESOLVE),
        ];
        assert_invalid(check_elements(&policy, overlap), false);
        for (index, item) in [
            (1, other),
            (1, pair[2]),
            (1, Function::RejectElement(REJECT)),
            (3, Function::RejectElement(B)),
            (3, Function::RejectElement(RESOLVE)),
            (0, head(RESOLVE, Kind::AllSettled, A, REJECT)),
            (0, head(B, Kind::AllSettled, A, B)),
            (0, head(B, Kind::AllSettled, A, THENABLE)),
            (2, tail(B, Ok(Value::Object(ObjectId::new(u32::MAX))))),
            (2, tail(RESOLVE, reason)),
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
                let last = tail(B, result);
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

/// Raw snapshots cannot introduce cycles or reverse owner order.
#[test]
fn invalid_local_element_order() {
    let host = Store::default();
    let policy = Policy::default();
    let budget = Budget::new(&policy);
    for (tag, first, previous) in [
        (3, B, REJECT),
        (3, B, A),
        (3, B, THENABLE),
        (0, REJECT, REJECT),
        (0, CTOR, REJECT),
        (0, A, B),
    ] {
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
        out.u32(REJECT.index()).unwrap();
        out.u8(tag).unwrap();
        out.u32(first.index()).unwrap();
        out.u32(previous.index()).unwrap();
        if tag == 0 {
            out.flag(true).unwrap();
        }
        out.u8(0).unwrap();
        let checkpoint = out.finish().unwrap();
        let (mut input, _) = Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
        assert!(matches!(
            Element::read_snapshot(&mut input),
            Err(SnapshotError::Invalid)
        ));
    }
}

/// Both preparation and commit must check the entire admitted extent.
/// Drift after successful selection leaves the queue and charges untouched.
#[test]
fn changed_views_during_realm_capture() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let Instance {
            mut heap,
            mut budget,
            mut jobs,
        } = Instance::with_promises(&host, &policy, &[Promise::new(A).0]);
        let pair = Promise::new(A).1;
        ready(jobs.reserve(&host, &mut budget)).unwrap();
        heap.batch()
            .commit_reaction(&host, &mut budget, &mut jobs, A, FORWARD, RealmId::PRIMARY)
            .unwrap();
        let mut promise = promise_at(&heap, A);
        assert!(promise.claim(pair));
        let outcome = Settlement::Fulfilled(Value::Null);
        *host.mode.lock().unwrap() = Mode::LongWrite;
        assert!(matches!(
            heap.prepare_settlement(
                &host,
                &mut budget,
                &mut jobs,
                (promise, pair),
                outcome,
                |_| unreachable!()
            ),
            Err(Fault::Capacity)
        ));
        *host.mode.lock().unwrap() = Mode::Exact;
        let plan = heap
            .prepare_settlement(
                &host,
                &mut budget,
                &mut jobs,
                (promise, pair),
                outcome,
                |_| Ok(RealmId::new(2)),
            )
            .unwrap();
        *host.mode.lock().unwrap() = Mode::LongWrite;
        assert!(matches!(
            heap.settle_promise(&host, &mut budget, plan),
            Err(Fault::Capacity)
        ));
        assert_eq!(budget.used(Resource::Jobs), 0);
        assert_eq!(jobs.ready(), 0);
        *host.mode.lock().unwrap() = Mode::Exact;
        let plan = heap
            .prepare_settlement(
                &host,
                &mut budget,
                &mut jobs,
                (promise, pair),
                outcome,
                |_| Ok(RealmId::PRIMARY),
            )
            .unwrap();
        heap.settle_promise(&host, &mut budget, plan).unwrap();
        let ObjectKind::Promise(promise) = heap.kind(A).unwrap() else {
            panic!("missing settlement")
        };
        assert_eq!(promise.result(), Some(outcome));
        assert_eq!(jobs.peek().unwrap().unwrap().realm(), RealmId::PRIMARY);
        assert_eq!(budget.used(Resource::Jobs), 1);
    }
}

fn with_promise(
    host: &Store,
    budget: &mut Budget,
    init: &dyn Fn(ObjectId) -> Promise,
) -> (
    OwnedHeap<Store>,
    ObjectId,
    ObjectId,
    ObjectId,
    RealmId,
    ObjectId,
) {
    let mut heap = Heap::new();

    let slots = 2 * Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 5;
    ready(heap.reserve(host, budget, slots, 0)).unwrap();
    heap.initialize_roots(host, budget).unwrap();
    let global = heap
        .create_object(host, budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::Global, global).unwrap();
    let promise = init(ObjectId::new(heap.slot_count().unwrap()));
    let id = heap
        .create_object(host, budget, ObjectKind::Promise(promise), None)
        .unwrap();
    let func = ObjectKind::Builtin(Builtin::Promise(PromiseMethod::Constructor));
    let local = heap.create_object(host, budget, func, None).unwrap();
    let mut batch = heap.batch();
    let realm = batch.append_roots(host, budget, NonZeroU32::MIN).unwrap();
    let foreign = batch.create_object(host, budget, func, None).unwrap();
    batch.commit();
    (heap, global, id, local, realm, foreign)
}

/// A ready rejection carries the realm of its rejection handler. The
/// fulfillment handler can belong to a different global. Reject absent,
/// unrelated and noncanonical links without leaking the queue reservation.
#[test]
fn captured_reaction_realm() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let (mut heap, _, id, local, realm, foreign) = with_promise(&host, &mut budget, &|id| {
            Promise::completed(id, Err(Value::Undefined))
        });
        let reactions = Reactions::Then {
            fulfilled: Some(local),
            rejected: Some(foreign),
            capability: Callbacks {
                resolve: local,
                reject: local,
            },
        };
        let mut jobs = OwnedJobs::new();
        ready(jobs.reserve(&host, &mut budget)).unwrap();
        heap.batch()
            .commit_reaction(&host, &mut budget, &mut jobs, id, reactions, realm)
            .unwrap();

        let mut tape = Tape::default();
        let mut out = Encoder::realm(&host, &mut tape, &budget, 0).unwrap();
        write_snapshot(&mut out, &heap, &jobs).unwrap();
        let checkpoint = out.finish().unwrap();
        assert_eq!(tape.0[3], Atom::U8(255));
        assert_eq!(tape.0[4], Atom::U32(realm.index()));
        assert_eq!(tape.0[10], Atom::U32(foreign.index()));
        let saved = promise_at(&heap, id);
        let restore = |mut tape: Tape| {
            let (mut input, mut budget) = Decoder::realm(&host, &mut tape, &checkpoint, &policy)?;
            let (mut heap, ..) = with_promise(&host, budget.host_setup().budget(), &|_| saved);
            let heap_bytes = budget.used(Resource::MemoryBytes);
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
                assert_eq!(budget.used(Resource::MemoryBytes), heap_bytes);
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
            // Module loads, deliveries and reactions cannot capture a secondary realm.
            (5, Atom::U8(2)),
            (5, Atom::U8(3)),
            (5, Atom::U8(4)),
            (5, Atom::U8(5)),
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

        // A thenable captures the function's realm even when both its
        // receiver and the promise belong to the primary realm.
        let mut budget = Budget::new(&policy);
        let (mut heap, global, id, local, realm, foreign) =
            with_promise(&host, &mut budget, &|id| Promise::new(id).0);
        let mut jobs = OwnedJobs::new();
        ready(jobs.reserve(&host, &mut budget)).unwrap();
        let pair = Promise::new(id).1;
        heap.adopt_promise(
            &host,
            &mut budget,
            &mut jobs,
            pair,
            global,
            Callback {
                function: foreign,
                realm,
            },
        )
        .unwrap();
        let promise = promise_at(&heap, id);
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
        promise.write_snapshot(&mut out).unwrap();
        write_snapshot(&mut out, &heap, &jobs).unwrap();
        let checkpoint = out.finish().unwrap();
        let prefix = tape
            .0
            .iter()
            .position(|field| *field == Atom::U8(255))
            .unwrap();
        for replace in [true, false] {
            let mut tape = tape.clone();
            if replace {
                assert_eq!(tape.0[prefix + 5], Atom::U32(foreign.index()));
                tape.0[prefix + 5] = Atom::U32(local.index());
            }
            let (mut input, mut budget) =
                Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
            let saved = Promise::read_snapshot(&mut input).unwrap();
            let (mut heap, ..) = with_promise(&host, budget.host_setup().budget(), &|_| saved);
            let heap_bytes = budget.used(Resource::MemoryBytes);
            let result = ready(read_snapshot(
                &host,
                &mut budget,
                &mut input,
                &mut heap,
                0,
                jillclimb_job_snapshot::Links {
                    valid_bigint: |_| false,
                    resolve: |_| Ok(None),
                },
                |_, _, _| Ok(false),
            ));
            if replace {
                assert!(matches!(result, Err(SnapshotError::Invalid)));
                assert_eq!(budget.used(Resource::Jobs), 0);
                assert_eq!(budget.used(Resource::MemoryBytes), heap_bytes);
            } else {
                assert_eq!(result.unwrap().peek().unwrap(), jobs.peek().unwrap());
                input.finish().unwrap();
            }
        }
    }
}

/// A handlerless reaction checks the old captured realm before adopting
/// the forward callback's realm. Neither version accepts the other's link.
#[test]
fn forwarding_realm_migration() {
    let host = Store::default();
    let policy = Policy::default();
    for version in [29, 30] {
        for primary in [true, false] {
            let mut budget = Budget::new(&policy);
            let (mut heap, _, id, _, foreign, callback) = with_promise(&host, &mut budget, &|id| {
                Promise::completed(id, Err(Value::Undefined))
            });
            let reactions = Reactions::Then {
                fulfilled: None,
                rejected: None,
                capability: Callbacks {
                    resolve: callback,
                    reject: callback,
                },
            };
            let mut jobs = OwnedJobs::new();
            ready(jobs.reserve(&host, &mut budget)).unwrap();
            let captured = if primary { RealmId::PRIMARY } else { foreign };
            heap.batch()
                .commit_reaction(&host, &mut budget, &mut jobs, id, reactions, captured)
                .unwrap();
            let mut tape = Tape::default();
            let mut out = Encoder::new(&host, &mut tape, &budget, version).unwrap();
            write_snapshot(&mut out, &heap, &jobs).unwrap();
            let checkpoint = out.finish().unwrap();
            let (mut input, mut budget) =
                Decoder::realm(&host, &mut tape, &checkpoint, &policy).unwrap();
            let saved = promise_at(&heap, id);
            let (mut heap, ..) = with_promise(&host, budget.host_setup().budget(), &|_| saved);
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
            if (version == 29) == primary {
                let queued = result.unwrap().peek().unwrap().unwrap();
                assert_eq!(queued.realm(), foreign);
                assert_eq!(queued.context().source, None);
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
        let mut jobs = OwnedJobs::new();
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
        // A mismatched arena must not publish even a count before refusal.
        assert!(
            queue
                .write_snapshot(&mut out, &OwnedJobs::new(), A)
                .is_err()
        );

        // A peer can supply matching links and a fully funded arena with the
        // same callback ids, yet reverse the order of next, return and throw.
        let mut other = Budget::new(&policy);
        let mut peer = OwnedJobs::new();
        let mut reversed = Requests::EMPTY;
        for record in records.into_iter().rev() {
            ready(peer.reserve(&host, &mut other)).unwrap();
            peer.push_request(&host, &mut other, A, &mut reversed, record)
                .unwrap();
        }
        for &resource in Resource::ALL {
            assert_eq!(live.used(resource), other.used(resource));
        }
        assert!(matches!(
            reversed.write_snapshot(&mut out, &peer, A),
            Err(SnapshotError::Fault(Fault::InvalidState))
        ));
        // A different generator on the right payer must not leave a count
        // in the stream when the first request rejects the owner.
        assert!(matches!(
            queue.write_snapshot(&mut out, &jobs, B),
            Err(SnapshotError::Fault(Fault::InvalidState))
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
                    queue = staged
                        .read_requests(input, A, |_, ids| {
                            if ids.callbacks() == callbacks {
                                Ok(())
                            } else {
                                Err(Fault::InvalidState)
                            }
                        })?
                        .into_queue();
                    Ok(())
                },
            ));
            if result.is_err() {
                assert_eq!(budget.used(Resource::Jobs), 0);
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
            let mut restored = result?;
            input.reconcile(&budget)?;
            input.finish()?;
            assert_eq!(budget.used(Resource::Jobs), 3);
            // Equal wire records and local ids do not transfer live authority.
            assert!(matches!(
                jobs.first_request(A, &queue),
                Err(Fault::InvalidState)
            ));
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
        // A valid FIFO cannot be transferred to another provisional generator shell.
        let (original, pair) = Promise::new(B);
        let (mut foreign, _) =
            Instance::with_slots(&host, &policy, &[], 0, &[original], &[A]).unwrap();
        ready(foreign.jobs.reserve(&host, &mut foreign.budget)).unwrap();
        foreign
            .heap
            .edit_async_generator(
                &host,
                &mut foreign.budget,
                A,
                jillclimb_heap::AsyncGenerator::SuspendedStart,
            )
            .unwrap()
            .enqueue(&mut foreign.jobs, records[0])
            .unwrap();
        let ObjectKind::AsyncGenerator(active) = foreign.heap.kind(A).unwrap() else {
            panic!()
        };
        foreign
            .heap
            .edit_async_generator(&host, &mut foreign.budget, A, active)
            .unwrap()
            .complete(&mut foreign.jobs, false)
            .unwrap();
        let state =
            jillclimb_heap::AsyncGenerator::Executing(jillclimb_heap::PendingRequests::EMPTY);
        for (id, function) in [
            (RESOLVE, Function::Resolve(pair)),
            (REJECT, Function::Reject(pair)),
        ] {
            foreign
                .heap
                .replace_kind(
                    &host,
                    &mut foreign.budget,
                    id,
                    ObjectKind::PromiseFunction(function),
                )
                .unwrap();
        }
        assert_eq!(foreign.heap.original_pair(callbacks).unwrap(), pair);
        let mut copy = tape.clone();
        let (mut input, mut budget) =
            Decoder::new(&host, &mut copy, &checkpoint, &policy, 1).unwrap();
        let result = ready(Jobs::read_snapshot(
            &host,
            &mut budget,
            &mut input,
            0,
            |input, _, staged| {
                let links = staged.read_requests(input, A, |_, result| {
                    // The callbacks select a real original pair on the wrong heap.
                    assert_eq!(result.callbacks(), callbacks);
                    assert!(matches!(
                        foreign.heap.reserve_request_result(result),
                        Err(Fault::InvalidState)
                    ));
                    assert_eq!(promise_at(&foreign.heap, B), original);
                    Ok(())
                })?;
                foreign.heap.restore_requests(links, state)?;
                Ok(())
            },
        ));
        assert!(matches!(
            result,
            Err(SnapshotError::Fault(Fault::InvalidState))
        ));
        assert_eq!(
            foreign.heap.kind(A).unwrap(),
            ObjectKind::AsyncGenerator(state)
        );
        assert_eq!(budget.used(Resource::Jobs), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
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
    import_fixture(host, policy, &[A, B])
}

fn import_fixture(host: &Store, policy: &Policy, pending: &[ObjectId]) -> Instance {
    let (mut instance, shells) = Instance::with_imports(host, policy, pending, 5);
    for id in [RESOLVE, REJECT] {
        let f = Function::Thunk(Settlement::Rejected(Value::Null));
        instance
            .heap
            .replace_kind(
                host,
                &mut instance.budget,
                id,
                ObjectKind::PromiseFunction(f),
            )
            .unwrap();
    }
    let specifier = instance
        .heap
        .intern(host, &mut instance.budget, &[0xd800])
        .unwrap();
    for id in [A, B] {
        if !pending.contains(&id) {
            continue;
        }
        let load = shells[usize::from(id == B)]
            .unwrap()
            .prepare(
                &instance.heap,
                jillclimb_value::ModuleName::source(specifier),
            )
            .unwrap();
        ready(instance.jobs.reserve(host, &mut instance.budget)).unwrap();
        instance
            .heap
            .enqueue_import(host, &mut instance.budget, &mut instance.jobs, load)
            .unwrap();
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
        let Some(Job::Import(load)) =
            dispatch(&imports.heap, &mut imports.jobs, &host, &mut imports.budget).unwrap()
        else {
            panic!("missing module load");
        };
        jillclimb_heap::ImportDelivery::ready(
            &mut imports.heap,
            &mut imports.jobs,
            load.promise,
            Err(Value::Number(-0.0)),
        )
        .unwrap()
        .enqueue(&host, &mut imports.budget)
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
        let callback = ObjectKind::PromiseFunction(Function::Resolve(Promise::new(A).1));
        assert!(matches!(
            source
                .heap
                .replace_kind(&host, &mut source.budget, RESOLVE, callback),
            Err(Fault::InvalidState)
        ));
        assert_eq!(source.write(&host).1, tape);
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
            Value::Number(0.0),
            Value::Number(-0.0),
            Value::Number(f64::NAN),
            Value::Number(-f64::NAN),
        ] {
            let mut source = pending_imports(&host, &policy);
            for id in [A, B] {
                dispatch(&source.heap, &mut source.jobs, &host, &mut source.budget).unwrap();
                jillclimb_heap::ImportDelivery::ready(
                    &mut source.heap,
                    &mut source.jobs,
                    id,
                    Err(reason),
                )
                .unwrap()
                .enqueue(&host, &mut source.budget)
                .unwrap();
            }
            let (point, tape) = source.write(&host);
            let mut replay = Instance::restore(&host, tape.clone(), &point, &policy).unwrap();
            assert_eq!(replay.write(&host).1, tape);
            for id in [A, B] {
                let Some(Job::Imported {
                    promise,
                    result: Err(value),
                }) = replay.jobs.peek().unwrap()
                else {
                    panic!("missing rejection")
                };
                assert_eq!(promise, id);
                assert!(reason.same_value(value));
                let selection = replay.jobs.select().unwrap().unwrap();
                let issue = selection.prepare_issue().unwrap();
                assert_eq!(issue.resolver().promise(), id);
                let IssueTarget::Import(ImportDelivery::Loaded(Err(argument))) = issue.target()
                else {
                    panic!("missing rejection")
                };
                if let (Value::Number(queued), Value::Number(selected)) = (value, argument) {
                    assert_eq!(queued.to_bits(), selected.to_bits());
                } else {
                    assert!(value.same_value(argument));
                }
                replay
                    .heap
                    .batch()
                    .commit_issue(&host, &mut replay.budget, &mut replay.jobs, issue)
                    .unwrap();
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
        let source = import_fixture(&host, &policy, &[B]);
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
        let mut source = Instance::with_promises(&host, &policy, &[Promise::new(A).0]);
        ready(source.jobs.reserve(&host, &mut source.budget)).unwrap();
        source.forward(&host, A);
        let a = promise_at(&source.heap, A);

        let capture = |source: &Instance, jobs: &Jobs<Store>| -> Result<_, SnapshotError<_, _>> {
            let mut tape = Tape::default();
            let mut out = Encoder::new(&host, &mut tape, &source.budget, 1)?;
            write_snapshot(&mut out, &source.heap, jobs)?;
            out.finish()?;
            Ok(tape)
        };
        let expected = capture(&source, &source.jobs).unwrap();
        let mut other = OwnedJobs::<Store>::default();
        let (mut slots, [shell, _]) = Instance::with_imports(&host, &policy, &[A], LOAD.referrer);
        let mut budget = slots.budget;
        ready(other.reserve(&host, &mut budget)).unwrap();
        let load = shell.unwrap().prepare(&slots.heap, LOAD.name).unwrap();
        slots
            .heap
            .enqueue_import(&host, &mut budget, &mut other, load)
            .unwrap();
        assert_invalid(capture(&source, &other), false);
        assert_eq!(
            dispatch(&slots.heap, &mut other, &host, &mut budget).unwrap(),
            Some(Job::Import(LOAD))
        );
        jillclimb_heap::ImportDelivery::evaluating(&mut slots.heap, &mut other, A, B, THENABLE)
            .unwrap()
            .enqueue(&host, &mut budget)
            .unwrap();
        assert_invalid(capture(&source, &other), false);

        let mut queue = OwnedJobs::<Store>::default();
        let mut slots = Instance::with_promises(&host, &policy, &[Promise::new(B).0]);
        let mut budget = slots.budget;
        ready(queue.reserve(&host, &mut budget)).unwrap();
        slots
            .heap
            .batch()
            .commit_reaction(&host, &mut budget, &mut queue, B, FORWARD, RealmId::PRIMARY)
            .unwrap();
        let b = promise_at(&slots.heap, B);
        assert_invalid(capture(&source, &queue), false);
        assert!(matches!(
            source
                .heap
                .replace_kind(&host, &mut source.budget, A, ObjectKind::Promise(b)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            source
                .heap
                .create_object(&host, &mut budget, ObjectKind::Promise(b), None),
            Err(Fault::InvalidState)
        ));
        assert_eq!(source.heap.kind(A).unwrap(), ObjectKind::Promise(a));
        assert_eq!(capture(&source, &source.jobs).unwrap(), expected);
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
        let mut jobs = OwnedJobs::<Store>::default();
        let (mut slots, [shell, _]) = Instance::with_imports(&host, &policy, &[A], LOAD.referrer);
        let mut live = slots.budget;
        let (_, resolver) = Promise::new(A);
        let producer = Promise::new(B).1;
        ready(jobs.reserve(&host, &mut live)).unwrap();
        let load = shell.unwrap().prepare(&slots.heap, LOAD.name).unwrap();
        slots
            .heap
            .enqueue_import(&host, &mut live, &mut jobs, load)
            .unwrap();
        assert_eq!(
            dispatch(&slots.heap, &mut jobs, &host, &mut live).unwrap(),
            Some(Job::Import(LOAD))
        );
        jillclimb_heap::ImportDelivery::evaluating(&mut slots.heap, &mut jobs, A, B, THENABLE)
            .unwrap()
            .enqueue(&host, &mut live)
            .unwrap();
        let owner = promise_at(&slots.heap, A);
        let evaluation = promise_at(&slots.heap, B);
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
            let mut receiver = Instance::provisional(&host, &mut budget, &[a, b])?;
            let heap_bytes = budget.used(Resource::MemoryBytes);
            let mut foreign = Instance::with_promises(&host, &policy, &[a]);
            let provisional = ObjectKind::Promise(a);
            let mut requests = Requests::EMPTY;
            let result = ready(Jobs::<Store>::read_snapshot(
                &host,
                &mut budget,
                &mut input,
                0,
                |input, count, staged| {
                    assert_eq!(count, 0);
                    assert!(matches!(
                        foreign.heap.restore_jobs(staged),
                        Err(Fault::InvalidState)
                    ));
                    receiver.restore_jobs(staged)?;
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
                        staged.dormant_reaction(&mut b, FORWARD)?;
                    }
                    // Equal provisional pairs are not authority to relink a different heap.
                    let mut wrong = jillclimb_heap::JobLinks::new(&mut foreign.heap);
                    assert!(matches!(
                        wrong.update_promise(staged, a),
                        Err(Fault::InvalidState)
                    ));
                    assert_eq!(foreign.heap.kind(A)?, provisional);
                    let mut links = jillclimb_heap::JobLinks::new(&mut receiver);
                    links.update_promise(staged, a)?;
                    links.update_promise(staged, b)?;
                    requests = staged
                        .read_requests(input, CTOR, |value, callbacks| {
                            assert_eq!(value, Value::Object(A));
                            assert_eq!(callbacks.callbacks(), request.callbacks);
                            if let Link::BeforeRequest(mode) = cut {
                                *host.mode.lock().unwrap() = mode;
                            }
                            Ok(())
                        })?
                        .into_queue();
                    Ok(())
                },
            ));
            *host.mode.lock().unwrap() = Mode::Exact;

            if result.is_err() {
                assert_eq!(budget.used(Resource::Jobs), 0);
                assert_eq!(budget.used(Resource::MemoryBytes), heap_bytes);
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
            let plan = receiver.prepare_settlement(
                &host,
                &mut budget,
                &mut jobs,
                (b, producer),
                result,
                |_| Ok(RealmId::PRIMARY),
            )?;
            receiver.settle_promise(&host, &mut budget, plan)?;
            let ObjectKind::Promise(b) = receiver.kind(B)? else {
                panic!("missing settlement")
            };
            let Some(item @ Job::ImportReaction { reaction, .. }) = jobs.peek()? else {
                panic!("missing dormant import")
            };
            let mut selected = a;
            assert_eq!(
                reaction.start(&mut selected, &b),
                Some((resolver, Ok(THENABLE)))
            );
            let selection = jobs.select().unwrap().unwrap();
            assert_eq!(selection.job(), item);
            receiver.batch().commit_issue(
                &host,
                &mut budget,
                &mut jobs,
                selection.prepare_issue().unwrap(),
            )?;
            let ObjectKind::Promise(issued) = receiver.kind(A)? else {
                panic!("missing issued import")
            };
            a = issued;
            assert_eq!(a, selected);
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

/// Restoring job links cannot replace a proxy even indirectly. A fresh
/// index sees revocation all the way through an older target chain.
#[test]
fn reindex_after_revocation() {
    let host = Store::default();
    let policy = Policy::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&policy);
    ready(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
    let func = ObjectKind::Builtin(Builtin::Promise(PromiseMethod::Constructor));
    let handler = heap.create_object(&host, &mut budget, func, None).unwrap();
    let kind = jillclimb_heap::ProxyKind::Constructor;
    let proxy = |target| ObjectKind::Proxy {
        kind,
        slots: Some(jillclimb_heap::ProxySlots { target, handler }),
    };
    let (inner, revoker) = heap
        .create_revocable_proxy(
            &host,
            &mut budget,
            kind,
            jillclimb_heap::ProxySlots {
                target: handler,
                handler,
            },
            None,
        )
        .unwrap();
    let outer = heap
        .create_object(&host, &mut budget, proxy(inner), None)
        .unwrap();
    let mut tape = Tape::default();
    let checkpoint = Encoder::new(&host, &mut tape, &budget, 1)
        .unwrap()
        .finish()
        .unwrap();
    let (mut input, _) = Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
    let mut index = heap.index_job_realms(&mut input).unwrap();
    assert!(matches!(
        jillclimb_heap::AwaitHandlers::link(&mut index.links(), handler, inner, outer),
        Err(Fault::InvalidState)
    ));
    let mut queue = Tape::default();
    let mut writer = Encoder::new(&host, &mut queue, &budget, 1).unwrap();
    writer.size(0).unwrap();
    writer.u32(0).unwrap();
    let point = writer.finish().unwrap();
    let (mut decoder, mut provisional) =
        Decoder::new(&host, &mut queue, &point, &policy, 1).unwrap();
    ready(Jobs::read_snapshot(
        &host,
        &mut provisional,
        &mut decoder,
        0,
        |_, _, jobs| {
            assert!(matches!(
                index.links().update_promise(jobs, Promise::new(inner).0),
                Err(Fault::InvalidState)
            ));
            Ok(())
        },
    ))
    .unwrap();
    decoder.finish().unwrap();
    assert_eq!(
        index.indexed_job_realm(outer).unwrap(),
        Some(RealmId::PRIMARY)
    );

    assert!(matches!(
        heap.claim_promise(&host, &mut budget, Promise::new(inner).1),
        Err(Fault::InvalidState)
    ));
    heap.revoke_proxy(&host, &mut budget, revoker).unwrap();
    let revoked = heap.index_job_realms(&mut input).unwrap();
    assert_eq!(revoked.indexed_job_realm(outer).unwrap(), None);
    input.finish().unwrap();
}
/// An earlier reaction must not be consumed to activate a later job's pair.
/// The pair becomes available once the earlier reaction leaves the FIFO.
#[test]
fn only_the_ready_head_may_issue_a_pair() {
    let host = Store::default();
    let policy = Policy::default();
    let mut instance = Instance::example(&host, &policy);
    let mut ready = instance.jobs.ready_jobs();
    let head = ready.read().unwrap();
    let Some(job @ Job::Thenable { .. }) = ready.read().unwrap() else {
        panic!("missing thenable")
    };
    let pending = instance.heap.kind(A).unwrap();
    let jobs = instance.budget.used(Resource::Jobs);
    let selection = instance.jobs.select().unwrap().unwrap();
    assert!(selection.prepare_issue().is_none());
    assert_eq!(instance.heap.kind(A).unwrap(), pending);
    assert_eq!(instance.jobs.peek().unwrap(), head);
    assert_eq!(instance.budget.used(Resource::Jobs), jobs);
    let (point, tape) = instance.write(&host);
    let mut replay = Instance::restore(&host, tape, &point, &policy).unwrap();
    for live in [&mut instance, &mut replay] {
        dispatch(&live.heap, &mut live.jobs, &host, &mut live.budget).unwrap();
        let selection = live.jobs.select().unwrap().unwrap();
        assert_eq!(selection.job(), job);
        let issue = selection.prepare_issue().unwrap();
        live.heap
            .batch()
            .commit_issue(&host, &mut live.budget, &mut live.jobs, issue)
            .unwrap();
    }
}

/// Linked promises cannot seed a second heap, even at the same slot.
#[test]
fn linked_promises_require_their_queue() {
    let host = Store::default();
    let policy = Policy::default();
    let mut source = import_fixture(&host, &policy, &[]);
    ready(source.jobs.reserve(&host, &mut source.budget)).unwrap();
    source.forward(&host, A);
    let load = pending_imports(&host, &policy);
    for owner in [&source, &load] {
        let copy = owner.heap.kind(A).unwrap();
        let mut other = Instance::empty(&host, &policy);
        assert!(matches!(
            other.heap.replace_kind(&host, &mut other.budget, A, copy),
            Err(Fault::InvalidState)
        ));
        let mut fresh = Heap::new();
        ready(fresh.reserve(&host, &mut other.budget, 1, 0)).unwrap();
        assert!(matches!(
            fresh.create_object(&host, &mut other.budget, copy, None),
            Err(Fault::InvalidState)
        ));
        assert_eq!(fresh.slot_count().unwrap(), 0);
    }
    for owner in [source, load] {
        let (point, tape) = owner.write(&host);
        Instance::restore(&host, tape, &point, &policy).unwrap();
    }
}

/// Even a pending promise with no reaction links has an owning heap.
#[test]
fn empty_settlement_plan_rejects_an_identical_peer() {
    let host = Store::default();
    let policy = Policy::default();
    let mut owner = import_fixture(&host, &policy, &[]);
    let mut other = import_fixture(&host, &policy, &[]);
    let pair = Promise::new(A).1;
    let result = Settlement::Fulfilled(Value::Null);
    let mut current = promise_at(&owner.heap, A);
    assert!(current.claim(pair));
    let plan = owner
        .heap
        .prepare_settlement(
            &host,
            &mut owner.budget,
            &mut owner.jobs,
            (current, pair),
            result,
            |_| Ok(RealmId::PRIMARY),
        )
        .unwrap();
    assert!(matches!(
        other.heap.settle_promise(&host, &mut other.budget, plan),
        Err(Fault::InvalidState)
    ));
    assert_eq!(promise_at(&other.heap, A).result(), None);
    let plan = owner
        .heap
        .prepare_settlement(
            &host,
            &mut owner.budget,
            &mut owner.jobs,
            (current, pair),
            result,
            |_| Ok(RealmId::PRIMARY),
        )
        .unwrap();
    owner
        .heap
        .settle_promise(&host, &mut owner.budget, plan)
        .unwrap();
    assert_eq!(promise_at(&owner.heap, A).result(), Some(result));
}

/// Identical reaction links on a restored heap do not own the original queue.
#[test]
fn settlement_requires_the_owning_arena() {
    let host = Store::default();
    let policy = Policy::default();
    let mut source = import_fixture(&host, &policy, &[]);
    ready(source.jobs.reserve(&host, &mut source.budget)).unwrap();
    source.forward(&host, A);
    let (point, tape) = source.write(&host);
    let mut restored = Instance::restore(&host, tape.clone(), &point, &policy).unwrap();
    let pair = Promise::new(A).1;
    let result = Settlement::Fulfilled(Value::Undefined);
    let reject = |owner: &mut Instance, other: &mut Instance| {
        let mut current = promise_at(&owner.heap, A);
        let foreign = promise_at(&other.heap, A);
        assert_eq!(
            current.dormant(&owner.jobs).count().unwrap(),
            foreign.dormant(&other.jobs).count().unwrap()
        );
        assert_ne!(current, foreign);
        assert!(current.claim(pair));
        let plan = owner
            .heap
            .prepare_settlement(
                &host,
                &mut owner.budget,
                &mut owner.jobs,
                (current, pair),
                result,
                |_| Ok(RealmId::PRIMARY),
            )
            .unwrap();
        assert!(matches!(
            other.heap.settle_promise(&host, &mut owner.budget, plan),
            Err(Fault::InvalidState)
        ));
        assert_eq!(owner.write(&host).1, tape);
        assert_eq!(other.write(&host).1, tape);
    };
    reject(&mut source, &mut restored);
    reject(&mut restored, &mut source);
    for owner in [&mut source, &mut restored] {
        let mut current = promise_at(&owner.heap, A);
        assert!(current.claim(pair));
        let plan = owner
            .heap
            .prepare_settlement(
                &host,
                &mut owner.budget,
                &mut owner.jobs,
                (current, pair),
                result,
                |_| Ok(RealmId::PRIMARY),
            )
            .unwrap();
        owner
            .heap
            .settle_promise(&host, &mut owner.budget, plan)
            .unwrap();
        assert_eq!(owner.jobs.ready(), 1);
    }
}

/// An invalid outcome cannot activate dormant reactions or poison an idle checkpoint.
#[test]
fn settlement_requires_a_live_value() {
    let host = Store::default();
    let policy = Policy::default();
    let mut source = Instance::example(&host, &policy);
    dispatch(&source.heap, &mut source.jobs, &host, &mut source.budget).unwrap();
    let Some(job @ Job::Thenable { resolver, .. }) = source.jobs.peek().unwrap() else {
        panic!("missing thenable")
    };
    let selection = source.jobs.select().unwrap().unwrap();
    assert_eq!(selection.job(), job);
    source
        .heap
        .batch()
        .commit_issue(
            &host,
            &mut source.budget,
            &mut source.jobs,
            selection.prepare_issue().unwrap(),
        )
        .unwrap();
    let pending = source.heap.kind(A).unwrap();
    let ObjectKind::Promise(mut promise) = pending else {
        panic!("missing promise")
    };
    assert!(promise.claim(resolver));
    let charged = source.budget.used(Resource::Jobs);
    for value in [
        Value::Object(ObjectId::new(u32::MAX)),
        Value::String(StringId::new(A.index())),
        Value::Symbol(jillclimb_value::SymbolId::new(B.index())),
    ] {
        for outcome in [Settlement::Fulfilled(value), Settlement::Rejected(value)] {
            let plan = source
                .heap
                .prepare_settlement(
                    &host,
                    &mut source.budget,
                    &mut source.jobs,
                    (promise, resolver),
                    outcome,
                    |_| Ok(RealmId::PRIMARY),
                )
                .unwrap();
            assert!(
                source
                    .heap
                    .settle_promise(&host, &mut source.budget, plan)
                    .is_err()
            );
            assert_eq!(source.heap.kind(A).unwrap(), pending);
            assert_eq!(source.jobs.peek().unwrap(), None);
            assert_eq!(source.budget.used(Resource::Jobs), charged);
        }
    }
    let result = Settlement::Rejected(Value::Object(REASON));
    let plan = source
        .heap
        .prepare_settlement(
            &host,
            &mut source.budget,
            &mut source.jobs,
            (promise, resolver),
            result,
            |_| Ok(RealmId::PRIMARY),
        )
        .unwrap();
    source
        .heap
        .settle_promise(&host, &mut source.budget, plan)
        .unwrap();
    let (point, tape) = source.write(&host);
    let mut restored = Instance::restore(&host, tape, &point, &policy).unwrap();
    assert_eq!(restored.heap.kind(A).unwrap(), source.heap.kind(A).unwrap());
    assert_eq!(restored.settle(&host), source.settle(&host));
}

/// A stale selection must not discard newer reactions or publish a job.
#[test]
fn settlement_covers_the_current_reactions() {
    let host = Store::default();
    let (mut stale, pair) = Promise::new(A);
    let mut source =
        Instance::with_promises(&host, &Policy::default(), &[stale, Promise::new(B).0]);
    let result = Settlement::Fulfilled(Value::Undefined);
    assert!(stale.claim(pair));
    ready(source.jobs.reserve(&host, &mut source.budget)).unwrap();
    source.forward(&host, A);
    let mut current = promise_at(&source.heap, A);
    let plan = source
        .heap
        .prepare_settlement(
            &host,
            &mut source.budget,
            &mut source.jobs,
            (stale, pair),
            result,
            |_| Ok(RealmId::PRIMARY),
        )
        .unwrap();
    assert!(matches!(
        source.heap.settle_promise(&host, &mut source.budget, plan),
        Err(Fault::InvalidState)
    ));
    assert_eq!(source.heap.kind(A).unwrap(), ObjectKind::Promise(current));
    assert_eq!(source.jobs.peek().unwrap(), None);
    assert!(current.claim(pair));
    let plan = source
        .heap
        .prepare_settlement(
            &host,
            &mut source.budget,
            &mut source.jobs,
            (current, pair),
            result,
            |_| Ok(RealmId::PRIMARY),
        )
        .unwrap();
    source
        .heap
        .settle_promise(&host, &mut source.budget, plan)
        .unwrap();
    let first = source.jobs.peek().unwrap();
    assert!(matches!(
        source.heap.prepare_settlement(
            &host,
            &mut source.budget,
            &mut source.jobs,
            (current, pair),
            result,
            |_| Ok(RealmId::new(3))
        ),
        Err(Fault::InvalidState)
    ));
    assert_eq!(source.jobs.peek().unwrap(), first);
    assert!(matches!(
        dispatch(&source.heap, &mut source.jobs, &host, &mut source.budget).unwrap(),
        Some(Job::Reaction { promise: A, .. })
    ));
    assert_eq!(source.jobs.peek().unwrap(), None);

    // B reuses A's freed head. A's old copy must not splice into B.
    source.forward(&host, B);
    ready(source.jobs.reserve(&host, &mut source.budget)).unwrap();
    let mut foreign = Instance::with_promises(&host, &Policy::default(), &[Promise::new(A).0]);
    assert!(matches!(
        foreign
            .heap
            .replace_kind(&host, &mut foreign.budget, A, ObjectKind::Promise(current)),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        foreign.heap.batch().commit_reaction(
            &host,
            &mut foreign.budget,
            &mut source.jobs,
            A,
            FORWARD,
            RealmId::PRIMARY
        ),
        Err(Fault::InvalidState)
    ));
    source.forward(&host, B);
    let b = promise_at(&source.heap, B);
    assert_eq!(b.dormant(&source.jobs).count().unwrap(), 2);
}

/// Copying an active generator cannot orphan either FIFO or its job charge.
#[test]
fn generator_owner() {
    use jillclimb_heap::AsyncGenerator;
    let host = Store::default();
    let Instance {
        mut heap,
        mut budget,
        mut jobs,
    } = Instance::with_slots(&host, &Policy::default(), &[], 0, &[], &[A, B])
        .unwrap()
        .0;
    for owner in [A, B] {
        let record = Request {
            completion: Resumption::Next(Value::Object(owner)),
            callbacks: CALLBACKS,
        };
        let state = AsyncGenerator::SuspendedStart;
        ready(jobs.reserve(&host, &mut budget)).unwrap();
        heap.edit_async_generator(&host, &mut budget, owner, state)
            .unwrap()
            .enqueue(&mut jobs, record)
            .unwrap();
    }
    let copied = heap.kind(A).unwrap();
    let ObjectKind::AsyncGenerator(state) = copied else {
        panic!()
    };
    assert!(matches!(
        heap.edit_async_generator(&host, &mut budget, B, state),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.replace_kind(&host, &mut budget, B, copied),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.replace_kind(&host, &mut budget, A, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.replace_kind(&host, &mut budget, THENABLE, copied),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.create_object(&host, &mut budget, copied, None),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.edit_async_generator(&host, &mut budget, A, state)
            .unwrap()
            .rest(),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Jobs), 2);
    for owner in [B, A] {
        let ObjectKind::AsyncGenerator(state @ AsyncGenerator::Executing(queue)) =
            heap.kind(owner).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            queue.first(&jobs, owner).unwrap().unwrap().completion,
            Resumption::Next(Value::Object(owner))
        );
        assert_eq!(
            heap.edit_async_generator(&host, &mut budget, owner, state)
                .unwrap()
                .complete(&mut jobs, true)
                .unwrap(),
            CALLBACKS
        );
        heap.edit_async_generator(
            &host,
            &mut budget,
            owner,
            AsyncGenerator::Draining(jillclimb_heap::PendingRequests::EMPTY),
        )
        .unwrap()
        .rest()
        .unwrap();
        assert_eq!(
            heap.kind(owner).unwrap(),
            ObjectKind::AsyncGenerator(AsyncGenerator::Completed)
        );
    }
    assert_eq!(budget.used(Resource::Jobs), 0);
}

/// Neither a live edit nor a nested commit may link a job to an owner
/// that an enclosing batch can still discard. Publication permits retry.
#[test]
fn queue_effects_require_the_outermost_commit() {
    let host = Store::default();
    let mut instance = Instance::empty(&host, &Policy::default());
    let budget = &mut instance.budget;
    let jobs = &mut instance.jobs;
    for callback in [RESOLVE, REJECT] {
        let f = Function::Thunk(Settlement::Fulfilled(Value::Undefined));
        instance
            .heap
            .replace_kind(&host, budget, callback, ObjectKind::PromiseFunction(f))
            .unwrap();
    }
    ready(instance.heap.reserve(&host, budget, 1, 0)).unwrap();
    ready(jobs.reserve(&host, budget)).unwrap();
    let mut batch = instance.heap.batch();
    let id = batch
        .create_promise(&host, budget, FreshPromise::Completed(Ok(())), None)
        .unwrap();
    let kind = ObjectKind::Promise(Promise::completed(id, Ok(())));
    assert!(matches!(
        batch.claim_promise(&host, budget, Promise::new(id).1),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        batch
            .batch()
            .commit_reaction(&host, budget, jobs, id, FORWARD, RealmId::PRIMARY),
        Err(Fault::InvalidState)
    ));
    assert_eq!(batch.kind(id).unwrap(), kind);
    assert_eq!(jobs.ready(), 0);
    assert_eq!(budget.used(Resource::Jobs), 0);
    batch
        .commit_reaction(&host, budget, jobs, id, FORWARD, RealmId::PRIMARY)
        .unwrap();
    assert_eq!(jobs.ready(), 1);
    assert_eq!(budget.used(Resource::Jobs), 1);
    assert!(matches!(
        dispatch(&instance.heap, jobs, &host, budget).unwrap(),
        Some(Job::Reaction { promise, .. }) if promise == id
    ));
    assert_eq!(budget.used(Resource::Jobs), 0);
}

fn dispatch(
    heap: &Heap<Store>,
    jobs: &mut Jobs<Store>,
    host: &Store,
    budget: &mut Budget,
) -> Result<Option<Job>, Fault<<Store as jillclimb_policy::Host>::Error>> {
    let current = jobs.peek()?;
    let prepared = jobs
        .select()?
        .and_then(jillclimb_jobs::SelectedHead::dispatch)
        .ok_or(Fault::InvalidState)?;
    heap.dispatch_job(host, budget, jobs, prepared)?;
    Ok(current)
}

/// Replaying an earlier prepared reaction cannot orphan the next pair.
#[test]
fn dispatch_checks_the_current_head_before_releasing_quota() {
    let host = Store::default();
    let policy = Policy::default();
    let mut instance = Instance::example(&host, &policy);
    let prepared = instance.jobs.select().unwrap().unwrap().dispatch().unwrap();
    instance
        .heap
        .dispatch_job(&host, &mut instance.budget, &mut instance.jobs, prepared)
        .unwrap();
    let next = instance.jobs.peek().unwrap().unwrap();
    assert!(matches!(next, Job::Thenable { .. }));
    assert_eq!(instance.jobs.select().unwrap().unwrap().dispatch(), None);
    let quota = instance.budget.used(Resource::Jobs);
    assert!(matches!(
        instance
            .heap
            .dispatch_job(&host, &mut instance.budget, &mut instance.jobs, prepared),
        Err(Fault::InvalidState)
    ));
    assert_eq!(instance.budget.used(Resource::Jobs), quota);
    assert_eq!(instance.jobs.peek().unwrap(), Some(next));
    let (point, tape) = instance.write(&host);
    let mut restored = Instance::restore(&host, tape, &point, &policy).unwrap();
    assert_eq!(restored.settle(&host), instance.settle(&host));
}

/// A copied open state cannot remove a queued owner, even at the correct slot.
/// Save and restore must retain the import and its charge after each refusal.
#[test]
fn generic_writes_cannot_abandon_a_live_promise() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut source = pending_imports(&host, &policy);
        let owner = source.heap.kind(A).unwrap();
        let charge = source.budget.used(Resource::Jobs);
        let head = source.jobs.peek().unwrap();
        let (_, before) = source.write(&host);
        for proposed in [ObjectKind::Promise(Promise::new(A).0), ObjectKind::Ordinary] {
            assert!(matches!(
                source
                    .heap
                    .replace_kind(&host, &mut source.budget, A, proposed),
                Err(Fault::InvalidState)
            ));
            assert!(matches!(
                source
                    .heap
                    .batch()
                    .commit_kind(&host, &mut source.budget, A, proposed),
                Err(Fault::InvalidState)
            ));
            assert_eq!(source.heap.kind(A).unwrap(), owner);
            assert_eq!(source.budget.used(Resource::Jobs), charge);
            assert_eq!(source.jobs.peek().unwrap(), head);
            let (point, tape) = source.write(&host);
            assert_eq!(before, tape);
            let restored = Instance::restore(&host, tape, &point, &policy).unwrap();
            assert_eq!(restored.jobs.peek().unwrap(), head);
            assert_eq!(restored.budget.used(Resource::Jobs), charge);
        }
    }
}

/// No generator edit can outlive an enclosing rollback of its heap slot.
#[test]
fn an_unpublished_generator_cannot_enqueue_requests() {
    use jillclimb_heap::AsyncGenerator;
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let mut jobs = OwnedJobs::new();
    ready(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
    ready(jobs.reserve(&host, &mut budget)).unwrap();
    let state = AsyncGenerator::SuspendedStart;
    let request = Request {
        completion: Resumption::Next(Value::Undefined),
        callbacks: CALLBACKS,
    };
    let abandoned = {
        let mut batch = heap.batch();
        let id = batch
            .create_object(&host, &mut budget, ObjectKind::AsyncGenerator(state), None)
            .unwrap();
        let edit = batch.edit_async_generator(&host, &mut budget, id, state);
        assert!(matches!(
            edit.and_then(|edit| edit.enqueue(&mut jobs, request)),
            Err(Fault::InvalidState)
        ));
        id
    };
    assert_eq!(budget.used(Resource::Jobs), 0);
    let id = heap
        .create_object(&host, &mut budget, ObjectKind::AsyncGenerator(state), None)
        .unwrap();
    assert_eq!(id, abandoned);
    heap.edit_async_generator(&host, &mut budget, id, state)
        .unwrap()
        .enqueue(&mut jobs, request)
        .unwrap();
    assert_eq!(budget.used(Resource::Jobs), 1);
}

/// A decoder from elsewhere does not grant permission to relink a live queue.
#[test]
fn provisional_restore_cannot_rewrite_live_slots() {
    let host = Store::default();
    let policy = Policy::default();
    let mut live = pending_imports(&host, &policy);
    let (_, before) = live.write(&host);
    let mut tape = Tape::default();
    let empty = Budget::new(&policy);
    let mut writer = Encoder::new(&host, &mut tape, &empty, 1).unwrap();
    writer.size(0).unwrap();
    writer.u32(0).unwrap();
    let point = writer.finish().unwrap();
    let (mut decoder, mut budget) = Decoder::new(&host, &mut tape, &point, &policy, 1).unwrap();
    ready(Jobs::read_snapshot(
        &host,
        &mut budget,
        &mut decoder,
        0,
        |_, _, jobs| {
            let mut links = jillclimb_heap::JobLinks::new(&mut live.heap);
            assert!(matches!(
                links.update_promise(jobs, Promise::new(A).0),
                Err(Fault::InvalidState)
            ));
            Ok(())
        },
    ))
    .unwrap();
    decoder.finish().unwrap();
    let (point, tape) = live.write(&host);
    assert_eq!(tape, before);
    Instance::restore(&host, tape, &point, &policy).unwrap();
}

/// Spare capacity grants no settlement authority over a reserved await result.
#[test]
fn empty_arena_reopens_only_the_reserved_result() {
    for capacity in [0, 1] {
        let host = Store::default();
        let policy = Policy::default();
        let (mut result, pair) = Promise::new(A);
        assert!(result.reserve_result(pair));
        let mut tape = Tape::default();

        let mut empty = Instance::with_promises(&host, &policy, &[result]).budget;
        let _other = Instance::provisional(&host, &mut empty, &[result]).unwrap();
        let bytes = capacity * size_of::<JobSlot>();
        empty.charge(&host, Resource::MemoryBytes, bytes).unwrap();
        let mut writer = Encoder::new(&host, &mut tape, &empty, 1).unwrap();
        writer.size(capacity).unwrap();
        writer.u32(0).unwrap();
        let point = writer.finish().unwrap();
        let (mut input, mut budget) = Decoder::new(&host, &mut tape, &point, &policy, 1).unwrap();
        let mut receiver = Instance::provisional(&host, &mut budget, &[result]).unwrap();
        // Even two provisional heaps funded by one payer can have
        // indistinguishable reserved slots and no queue allocation.
        let mut peer = Instance::provisional(&host, &mut budget, &[result]).unwrap();
        let heap_bytes = budget.used(Resource::MemoryBytes);
        let jobs = ready(Jobs::read_snapshot(
            &host,
            &mut budget,
            &mut input,
            0,
            |_, _, jobs| {
                let mut links = receiver.restore_jobs(jobs)?;
                assert!(matches!(
                    links.update_promise(jobs, Promise::completed(A, Ok(()))),
                    Err(Fault::InvalidState)
                ));
                let before = result;
                assert!(jobs.open_result(&mut result));
                let mut wrong = jillclimb_heap::JobLinks::new(&mut peer);
                assert!(matches!(
                    wrong.update_promise(jobs, result),
                    Err(Fault::InvalidState)
                ));
                assert_eq!(promise_at(&peer, A), before);
                links.update_promise(jobs, result)?;
                Ok(())
            },
        ))
        .unwrap();
        input.finish().unwrap();
        assert_eq!(promise_at(&receiver, A), Promise::new(A).0);
        assert_eq!(jobs.capacity(), capacity);
        assert_eq!(budget.used(Resource::Jobs), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), heap_bytes + bytes);
    }
}

/// A consumed receipt cannot deliver the same promise's next thenable callback.
#[test]
fn stale_issue_cannot_consume_next_callback() {
    let host = Store::default();
    let policy = Policy::default();
    let mut instance = Instance::example(&host, &policy);
    dispatch(
        &instance.heap,
        &mut instance.jobs,
        &host,
        &mut instance.budget,
    )
    .unwrap();
    let selection = instance.jobs.select().unwrap().unwrap();
    let stale = selection.prepare_issue().unwrap();
    instance
        .heap
        .batch()
        .commit_issue(
            &host,
            &mut instance.budget,
            &mut instance.jobs,
            selection.prepare_issue().unwrap(),
        )
        .unwrap();

    let callback = Callback {
        function: RESOLVE,
        realm: RealmId::PRIMARY,
    };
    instance
        .heap
        .adopt_promise(
            &host,
            &mut instance.budget,
            &mut instance.jobs,
            stale.resolver(),
            THENABLE,
            callback,
        )
        .unwrap();
    let current = instance.jobs.select().unwrap().unwrap();
    let head = current.job();
    let target = IssueTarget::Thenable(THENABLE, callback);
    assert!(stale.target() != target);
    assert!(current.prepare_issue().unwrap().target() == target);
    let pending = instance.heap.kind(A).unwrap();
    let quota = instance.budget.used(Resource::Jobs);
    let result =
        instance
            .heap
            .batch()
            .commit_issue(&host, &mut instance.budget, &mut instance.jobs, stale);
    assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
    assert_eq!(instance.heap.kind(A).unwrap(), pending);
    assert_eq!(instance.jobs.peek().unwrap(), Some(head));
    assert_eq!(instance.budget.used(Resource::Jobs), quota);
    let (point, tape) = instance.write(&host);
    let mut replay = Instance::restore(&host, tape, &point, &policy).unwrap();
    assert_eq!(instance.settle(&host), replay.settle(&host));
}

/// Restoring the same checkpoint twice produces identical ready heads.
/// Realm and slot equality alone cannot authorize consuming either queue.
#[test]
fn dispatch_rejects_foreign_queue_before_spending_quota() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let original = Instance::example(&host, &policy);
        let (point, tape) = original.write(&host);
        let mut a = Instance::restore(&host, tape.clone(), &point, &policy).unwrap();
        let mut b = Instance::restore(&host, tape, &point, &policy).unwrap();
        let head = a.jobs.peek().unwrap().unwrap();
        let prepared = a.jobs.select().unwrap().unwrap().dispatch().unwrap();
        let quota = a.budget.used(Resource::Jobs);
        assert_eq!(b.jobs.peek().unwrap(), Some(head));
        assert!(matches!(
            a.heap
                .dispatch_job(&host, &mut a.budget, &mut b.jobs, prepared),
            Err(Fault::InvalidState)
        ));
        for live in [&a, &b] {
            assert_eq!(live.budget.used(Resource::Jobs), quota);
            assert_eq!(live.jobs.peek().unwrap(), Some(head));
            let (point, tape) = live.write(&host);
            Instance::restore(&host, tape, &point, &policy).unwrap();
        }
        assert_eq!(a.settle(&host), b.settle(&host));
    }
}

/// The restored queue has a fresh payer even when every balance matches.
#[test]
fn restored_queue_cannot_debit_another_checkpoint() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut original = Instance::example(&host, &policy);
        let (checkpoint, tape) = original.write(&host);
        let mut restored = Instance::restore(&host, tape.clone(), &checkpoint, &policy).unwrap();
        assert!(matches!(
            dispatch(
                &restored.heap,
                &mut restored.jobs,
                &host,
                &mut original.budget
            ),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            ready(original.jobs.reserve(&host, &mut restored.budget)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(original.write(&host).1, tape);
        assert_eq!(restored.write(&host).1, tape);
        assert_eq!(original.settle(&host), restored.settle(&host));
        for &resource in Resource::ALL {
            assert_eq!(
                original.budget.used(resource),
                restored.budget.used(resource)
            );
        }
    }
}

/// A queued adoption cannot retarget either issued resolving function.
#[test]
fn immutable_resolving_functions() {
    let host = Store::default();
    let policy = Policy::default();
    let mut i = Instance::example(&host, &policy);
    dispatch(&i.heap, &mut i.jobs, &host, &mut i.budget).unwrap();
    let Some(Job::Thenable { resolver, .. }) = i.jobs.peek().unwrap() else {
        panic!("expected a queued thenable")
    };
    for (id, callback) in [
        (RESOLVE, Function::Resolve(resolver)),
        (REJECT, Function::Reject(resolver)),
    ] {
        let kind = i.heap.kind(id).unwrap();
        // Even an issued capture cannot replace its sibling.
        let other = if id == REJECT { RESOLVE } else { REJECT };
        assert!(matches!(
            i.heap.replace_kind(&host, &mut i.budget, other, kind),
            Err(Fault::InvalidState)
        ));
        let proposed = ObjectKind::PromiseFunction(callback);
        let rewrite = i.heap.replace_kind(&host, &mut i.budget, id, proposed);
        assert!(matches!(
            i.heap
                .replace_kind(&host, &mut i.budget, THENABLE, proposed),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            i.heap.create_object(&host, &mut i.budget, proposed, None),
            Err(Fault::InvalidState)
        ));
        let (checkpoint, tape) = i.write(&host);
        let mut restored = Instance::restore(&host, tape, &checkpoint, &policy).unwrap();
        assert!(matches!(rewrite, Err(Fault::InvalidState)));
        assert_eq!(restored.heap.kind(id).unwrap(), kind);
        restored.settle(&host);
    }
}

/// An incomplete callback pair cannot consume the queue or expose a staged callback.
#[test]
fn staged_resolving_functions() {
    let host = Store::default();
    let mut i = Instance::example(&host, &Policy::default());
    dispatch(&i.heap, &mut i.jobs, &host, &mut i.budget).unwrap();
    let job = i.jobs.peek().unwrap().unwrap();
    let selection = i.jobs.select().unwrap().unwrap();
    assert_eq!(selection.job(), job);
    let pair = selection.prepare_issue().unwrap().resolver();
    for slots in [8, 9] {
        ready(i.heap.reserve(&host, &mut i.budget, slots, 10)).unwrap();
        let before = i.heap.slot_count().unwrap();
        let count = i.budget.used(Resource::Jobs);
        let batch = i.heap.batch();
        let result = batch.issue_callbacks(
            &host,
            &mut i.budget,
            &mut i.jobs,
            selection.prepare_issue().unwrap(),
            None,
        );
        if slots == 8 {
            assert!(matches!(result, Err(Fault::Capacity)));
            assert_eq!(i.heap.slot_count().unwrap(), before);
            assert_eq!(i.jobs.peek().unwrap(), Some(job));
            assert_eq!(i.budget.used(Resource::Jobs), count);
        } else {
            let Callbacks { resolve, reject } = result.unwrap();
            assert_ne!(resolve, reject);
            assert_eq!(i.budget.used(Resource::Jobs), count - 1);
            assert!(pair.issued(promise_at(&i.heap, A)));
            for (id, function) in [
                (resolve, Function::Resolve(pair)),
                (reject, Function::Reject(pair)),
            ] {
                assert_eq!(
                    i.heap.kind(id).unwrap(),
                    ObjectKind::PromiseFunction(function)
                );
            }
        }
    }
}

/// Even an open Promise may already have exposed resolving functions.
#[test]
fn import_cannot_reclaim_an_issued_round() {
    let host = Store::default();
    let policy = Policy::default();
    let mut i = Instance::with_promises(&host, &policy, &[Promise::new(A).0, Promise::new(B).0]);
    i.heap.intern(&host, &mut i.budget, &[0xd800]).unwrap();
    let pair = Promise::new(A).1;
    for (id, function) in [
        (RESOLVE, Function::Resolve(pair)),
        (REJECT, Function::Reject(pair)),
    ] {
        i.heap
            .replace_kind(
                &host,
                &mut i.budget,
                id,
                ObjectKind::PromiseFunction(function),
            )
            .unwrap();
    }
    let (peer, [shell, _]) = Instance::with_imports(&host, &policy, &[A], LOAD.referrer);
    let load = shell.unwrap().prepare(&peer.heap, LOAD.name).unwrap();
    ready(i.jobs.reserve(&host, &mut i.budget)).unwrap();
    assert!(matches!(
        i.heap
            .enqueue_import(&host, &mut i.budget, &mut i.jobs, load),
        Err(Fault::InvalidState)
    ));
    assert_eq!(i.budget.used(Resource::Jobs), 0);
    let (checkpoint, tape) = i.write(&host);
    Instance::restore(&host, tape, &checkpoint, &policy).unwrap();
}

/// A rejected promise cannot reserve a future result or replace an existing object.
#[test]
fn result_requires_an_existing_object() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut instance = Instance::empty(&host, &policy);
        let heap = &mut instance.heap;
        let budget = &mut instance.budget;
        ready(heap.reserve(&host, budget, 2, 0)).unwrap();
        let next = ObjectId::new(heap.slot_count().unwrap());
        let result = Err(Value::Object(next));
        for initial in [Promise::completed(A, result), Promise::new(A).0] {
            let kind = ObjectKind::Promise(initial);
            assert!(matches!(
                heap.replace_kind(&host, budget, A, kind),
                Err(Fault::InvalidState)
            ));
            assert!(matches!(
                heap.batch().commit_kind(&host, budget, A, kind),
                Err(Fault::InvalidState)
            ));
            assert_eq!(heap.kind(A).unwrap(), ObjectKind::Ordinary);
        }
        let copied = ObjectKind::Promise(Promise::completed(next, result));
        assert!(matches!(
            heap.create_object(&host, budget, copied, None),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            heap.create_promise(&host, budget, FreshPromise::Completed(result), None),
            Err(Fault::InvalidState)
        ));
        let other = heap
            .create_object(&host, budget, ObjectKind::Ordinary, None)
            .unwrap();
        assert_eq!(other, next);
        let id = heap
            .create_promise(&host, budget, FreshPromise::Completed(result), None)
            .unwrap();
        assert_eq!(promise_at(heap, id), Promise::completed(id, result));
    }
}

/// Only an executing body can yield or complete. Abandoning retirement preserves start.
#[test]
fn synchronous_generator_steps_follow_the_live_slot() {
    use jillclimb_heap::{GeneratorState, GeneratorStep};
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
    let start = ObjectKind::Generator(GeneratorState::SuspendedStart);
    let id = heap.create_object(&host, &mut budget, start, None).unwrap();
    let _ = heap
        .prepare_generator_close(&host, &mut budget, id)
        .unwrap();
    assert_eq!(heap.kind(id).unwrap(), start);
    for step in [
        GeneratorStep::Start,
        GeneratorStep::Yield,
        GeneratorStep::Resume,
        GeneratorStep::Finish,
    ] {
        heap.step_generator(&host, &mut budget, id, step).unwrap();
    }
    assert!(matches!(
        heap.prepare_generator_close(&host, &mut budget, id),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.replace_kind(&host, &mut budget, id, start),
        Err(Fault::InvalidState)
    ));
    for step in [
        GeneratorStep::Start,
        GeneratorStep::Resume,
        GeneratorStep::Yield,
        GeneratorStep::Finish,
    ] {
        assert!(matches!(
            heap.step_generator(&host, &mut budget, id, step),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(
        heap.kind(id).unwrap(),
        ObjectKind::Generator(GeneratorState::Completed)
    );
}

/// Empty arena links cannot distinguish peers. A first publication must
/// use the heap's payer even if the edit is obtained with the right meter.
#[test]
fn first_reaction_cannot_join_a_peer_queue_and_meter() {
    let host = Store::default();
    let policy = Policy::default();
    let mut local = Instance::with_promises(&host, &policy, &[Promise::new(A).0]);
    let mut peer = Instance::with_promises(&host, &policy, &[Promise::new(A).0]);
    ready(peer.jobs.reserve(&host, &mut peer.budget)).unwrap();
    assert!(matches!(
        local
            .heap
            .claim_promise(&host, &mut peer.budget, Promise::new(A).1),
        Err(Fault::InvalidState)
    ));
    let result = local.heap.batch().commit_reaction(
        &host,
        &mut local.budget,
        &mut peer.jobs,
        A,
        FORWARD,
        RealmId::PRIMARY,
    );
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(peer.budget.used(Resource::Jobs), 0);
    assert_eq!(
        promise_at(&local.heap, A)
            .dormant(&local.jobs)
            .count()
            .unwrap(),
        0
    );
    peer.forward(&host, A);
    ready(local.jobs.reserve(&host, &mut local.budget)).unwrap();
    local.forward(&host, A);
}

/// Reject a foreign payer before publishing a generator phase or import job.
#[test]
fn first_generator_and_import_check_heap_funding() {
    use jillclimb_heap::AsyncGenerator;
    let host = Store::default();
    let policy = Policy::default();
    let (mut local, [_, shell]) =
        Instance::with_slots(&host, &policy, &[B], LOAD.referrer, &[], &[A]).unwrap();
    let mut peer = Instance::empty(&host, &policy);
    ready(peer.jobs.reserve(&host, &mut peer.budget)).unwrap();
    let start = AsyncGenerator::SuspendedStart;
    assert!(matches!(
        local
            .heap
            .edit_async_generator(&host, &mut peer.budget, A, start),
        Err(Fault::InvalidState)
    ));
    let load = shell.unwrap().prepare(&local.heap, LOAD.name).unwrap();
    let kind = local.heap.kind(B).unwrap();
    assert!(matches!(
        local
            .heap
            .enqueue_import(&host, &mut peer.budget, &mut peer.jobs, load),
        Err(Fault::InvalidState)
    ));
    assert_eq!(peer.jobs.ready(), 0);
    assert_eq!(peer.budget.used(Resource::Jobs), 0);
    assert_eq!(local.heap.kind(B).unwrap(), kind);
    ready(local.jobs.reserve(&host, &mut local.budget)).unwrap();
    local
        .heap
        .edit_async_generator(&host, &mut local.budget, A, start)
        .unwrap()
        .enqueue(
            &mut local.jobs,
            Request {
                completion: Resumption::Next(Value::Undefined),
                callbacks: CALLBACKS,
            },
        )
        .unwrap();
    assert_eq!(local.budget.used(Resource::Jobs), 1);
}

/// An idle peer queue can have capacity even before either arena has an
/// identity. Reject its storage or a foreign stream before writing a header.
#[test]
fn idle_queue_capacity_stays_with_the_checkpoint_meter() {
    let host = Store::default();
    let policy = Policy::default();
    let local = Instance::empty(&host, &policy);
    let mut peer = Instance::empty(&host, &policy);
    ready(peer.jobs.reserve(&host, &mut peer.budget)).unwrap();
    for (jobs, budget) in [
        (&peer.jobs, &local.budget),
        (&local.jobs, &peer.budget),
        (&peer.jobs, &peer.budget),
    ] {
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, budget, 1).unwrap();
        assert!(matches!(
            write_snapshot(&mut out, &local.heap, jobs),
            Err(SnapshotError::Invalid)
        ));
        assert_eq!(tape.0.len(), 1);
    }
    for source in [local, peer] {
        let (tape, checkpoint) = source.capture_heap(&host);
        let restored = source
            .restore_heap(&host, &policy, &checkpoint, tape, A)
            .unwrap();
        assert_eq!(restored, ObjectKind::Ordinary);
    }
}

/// Failed dependency publication must leave the rejection unhandled for retry.
#[test]
fn observe_dependency_after_publication() {
    let host = Store::default();
    let policy = Policy::default();
    let (mut pending, pair) = Promise::new(A);
    let mut source = Instance::with_promises(&host, &policy, &[pending]);
    assert!(pending.claim(pair));
    let result = Settlement::Rejected(Value::Object(REASON));
    let plan = source
        .heap
        .prepare_settlement(
            &host,
            &mut source.budget,
            &mut source.jobs,
            (pending, pair),
            result,
            |_| Ok(RealmId::PRIMARY),
        )
        .unwrap();
    source
        .heap
        .settle_promise(&host, &mut source.budget, plan)
        .unwrap();
    assert!(!promise_at(&source.heap, A).handled());
    let mut other = Budget::new(&policy);
    assert!(matches!(
        source
            .heap
            .observe_dependency::<fn()>(&host, &mut other, A, |_| unreachable!()),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        source
            .heap
            .observe_dependency::<fn()>(&host, &mut source.budget, A, |_| Err(Fault::Capacity)),
        Err(Fault::Capacity)
    ));
    assert!(!promise_at(&source.heap, A).handled());
    source
        .heap
        .observe_dependency(&host, &mut source.budget, A, |_| Ok(|| ()))
        .unwrap();
    assert!(promise_at(&source.heap, A).handled());
}

/// Rejecting a second attachment leaves one restorable job and active pair.
#[test]
fn replayed_await_keeps_the_issuing_job() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        let mut jobs = OwnedJobs::new();
        ready(heap.reserve(&host, &mut budget, 11, 10)).unwrap();
        ready(jobs.reserve(&host, &mut budget)).unwrap();
        let id = heap
            .create_promise(&host, &mut budget, FreshPromise::Completed(Ok(())), None)
            .unwrap();
        let mut batch = heap.batch();
        let (owner, reaction) =
            jillclimb_heap::PromiseFunctions::with_prototype(&host, &mut budget, &mut batch, None)
                .unwrap()
                .await_pair(id, None)
                .unwrap();
        batch
            .commit_reaction(
                &host,
                &mut budget,
                &mut jobs,
                id,
                reaction,
                RealmId::PRIMARY,
            )
            .unwrap();
        ready(jobs.reserve(&host, &mut budget)).unwrap();
        assert!(matches!(
            heap.batch().commit_reaction(
                &host,
                &mut budget,
                &mut jobs,
                id,
                reaction,
                RealmId::PRIMARY
            ),
            Err(Fault::InvalidState)
        ));
        // Recasting the same IDs as forwarding callbacks must not
        // bypass the ownership check for internal handlers.
        let Reactions::Await {
            fulfilled,
            rejected,
        } = reaction
        else {
            panic!("expected await handlers")
        };
        let disguised = Reactions::Then {
            fulfilled: None,
            rejected: None,
            capability: Callbacks {
                resolve: fulfilled,
                reject: rejected,
            },
        };
        assert!(matches!(
            heap.batch().commit_reaction(
                &host,
                &mut budget,
                &mut jobs,
                id,
                disguised,
                RealmId::PRIMARY
            ),
            Err(Fault::InvalidState)
        ));
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
        heap.write_snapshot(&mut out).unwrap();
        write_snapshot(&mut out, &heap, &jobs).unwrap();
        let checkpoint = out.finish().unwrap();
        let (mut input, mut copy) =
            Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
        let mut staged = ready(Heap::stage_snapshot(&host, &mut copy, &mut input, |kind| {
            Ok(matches!(
                kind,
                ObjectKind::Promise(_) | ObjectKind::Await { .. }
            ))
        }))
        .unwrap();
        let restored = ready(read_snapshot(
            &host,
            &mut copy,
            &mut input,
            &mut staged,
            0,
            jillclimb_job_snapshot::Links {
                valid_bigint: |_| false,
                resolve: |_| Ok(None),
            },
            |_, _, _| Ok(false),
        ))
        .unwrap();
        input.finish().unwrap();
        assert_eq!(restored.ready(), 1);
        assert_eq!(
            jillclimb_heap::AwaitHandlers::active(&staged, owner)
                .unwrap()
                .source,
            id
        );
        for &resource in Resource::ALL {
            assert_eq!(budget.used(resource), copy.used(resource));
        }
    }
}

/// Every saved branch and forwarding callback must survive restore, even
/// while the Promise is pending. Failed admission leaves the slot for retry.
#[test]
fn reaction_edges_require_callable_objects() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        for source in [Promise::new(A).0, Promise::completed(A, Ok(()))] {
            let mut instance = Instance::with_promises(&host, &policy, &[source]);
            ready(instance.jobs.reserve(&host, &mut instance.budget)).unwrap();
            let before = promise_at(&instance.heap, A);
            let attach = |instance: &mut Instance, [yes, no, resolve, reject]: [ObjectId; 4]| {
                instance.heap.batch().commit_reaction(
                    &host,
                    &mut instance.budget,
                    &mut instance.jobs,
                    A,
                    Reactions::Then {
                        fulfilled: Some(yes),
                        rejected: Some(no),
                        capability: Callbacks { resolve, reject },
                    },
                    RealmId::PRIMARY,
                )
            };
            let valid = [CTOR; 4];
            for position in 0..valid.len() {
                let mut edges = valid;
                edges[position] = REASON;
                assert!(matches!(
                    attach(&mut instance, edges),
                    Err(Fault::InvalidState)
                ));
                assert_eq!(promise_at(&instance.heap, A), before);
                assert_eq!(instance.budget.used(Resource::Jobs), 0);
            }
            attach(&mut instance, valid).unwrap();
            assert_eq!(
                instance.budget.used(Resource::Jobs),
                usize::from(before.result().is_some())
            );
            let (data, checkpoint) = instance.capture_heap(&host);
            instance
                .restore_heap(&host, &policy, &checkpoint, data, A)
                .unwrap();
        }
    }
}

/// Invalid adoption edges cannot advance the resolver or consume a ready job.
#[test]
fn adoption_checks_both_live_edges() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let (source, pair) = Promise::new(A);
        let mut instance = Instance::with_promises(&host, &policy, &[source]);
        ready(instance.jobs.reserve(&host, &mut instance.budget)).unwrap();
        let adopt = |instance: &mut Instance, target, function| {
            instance.heap.adopt_promise(
                &host,
                &mut instance.budget,
                &mut instance.jobs,
                pair,
                target,
                Callback {
                    function,
                    realm: RealmId::PRIMARY,
                },
            )
        };
        let missing = ObjectId::new(u32::MAX);
        for (target, function) in [(THENABLE, REASON), (missing, CTOR), (THENABLE, missing)] {
            assert!(matches!(
                adopt(&mut instance, target, function),
                Err(Fault::InvalidState)
            ));
            assert_eq!(promise_at(&instance.heap, A), source);
            assert_eq!(instance.budget.used(Resource::Jobs), 0);
        }
        adopt(&mut instance, THENABLE, CTOR).unwrap();
        assert_eq!(instance.budget.used(Resource::Jobs), 1);
        let (data, checkpoint) = instance.capture_heap(&host);
        instance
            .restore_heap(&host, &policy, &checkpoint, data, A)
            .unwrap();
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

/// An unresolved job is charged but absent from the ready FIFO. Saving the
/// FIFO alone would produce an image whose resource totals cannot restore.
#[test]
fn reject_unpublished_reaction() {
    let host = Store::default();
    let policy = Policy::default();
    let mut state = Instance::example(&host, &policy);
    let mut turn = state.jobs.capture().unwrap();
    let jobs = turn.jobs();
    ready(jobs.reserve(&host, &mut state.budget)).unwrap();
    state
        .heap
        .batch()
        .commit_reaction(
            &host,
            &mut state.budget,
            jobs,
            B,
            Reactions::Then {
                fulfilled: Some(RESOLVE),
                rejected: None,
                capability: CALLBACKS,
            },
            RealmId::PRIMARY,
        )
        .unwrap();
    assert!(jobs.needs_source());
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &state.budget, 1).unwrap();
    assert!(matches!(
        write_snapshot(&mut out, &state.heap, jobs),
        Err(SnapshotError::Invalid)
    ));
    drop(turn);
    assert!(matches!(
        write_snapshot(&mut out, &state.heap, &state.jobs),
        Err(SnapshotError::Invalid)
    ));
    ready(state.jobs.publish(&host, &mut state.budget, None)).unwrap();
    let (checkpoint, tape) = state.write(&host);
    let restored = Instance::restore(&host, tape, &checkpoint, &policy).unwrap();
    assert_eq!(restored.jobs.ready(), state.jobs.ready());
    for &resource in Resource::ALL {
        assert_eq!(state.budget.used(resource), restored.budget.used(resource));
    }
}

/// Equivalent thenables do not authorize each other's resolving callbacks.
#[test]
fn issued_selection_stays_with_the_selected_queue() {
    let host = Store::default();
    let policy = Policy::default();
    let [mut a, mut b] = [(); 2].map(|()| {
        let mut i = Instance::example(&host, &policy);
        dispatch(&i.heap, &mut i.jobs, &host, &mut i.budget).unwrap();
        i
    });
    let head = a.jobs.peek().unwrap().unwrap();
    assert_eq!(b.jobs.peek().unwrap(), Some(head));
    let selection = a.jobs.select().unwrap().unwrap();
    assert_eq!(selection.job(), head);
    let own = b.jobs.select().unwrap().unwrap().prepare_issue().unwrap();
    let foreign = selection.prepare_issue().unwrap();
    let charged = b.budget.used(Resource::Jobs);
    assert!(matches!(
        b.heap
            .batch()
            .commit_issue(&host, &mut b.budget, &mut b.jobs, foreign),
        Err(Fault::InvalidState)
    ));
    assert_eq!(b.jobs.peek().unwrap(), Some(head));
    assert_eq!(b.budget.used(Resource::Jobs), charged);
    b.heap
        .batch()
        .commit_issue(&host, &mut b.budget, &mut b.jobs, own)
        .unwrap();
}

/// A moving collection can recycle either the receiver or the prepared value.
#[test]
fn empty_settlement_plan_expires_after_compaction() {
    use jillclimb_gc::{Gc, GcSlot, Space};
    let host = Store::default();
    for omitted in [REASON, B] {
        let mut i = import_fixture(&host, &Policy::default(), &[]);
        let mut prior = promise_at(&i.heap, A);
        let pair = Promise::new(A).1;
        assert!(prior.claim(pair));
        let outcome = Settlement::Fulfilled(Value::Object(RESOLVE));
        let plan = i
            .heap
            .prepare_settlement(
                &host,
                &mut i.budget,
                &mut i.jobs,
                (prior, pair),
                outcome,
                |_| Ok(RealmId::PRIMARY),
            )
            .unwrap();
        let count = i.heap.slot_count().unwrap() as usize;
        let mut slots = vec![GcSlot::default(); count];
        let mut gc = Gc::new(&mut slots, [count, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
        let trace = i.heap.gc_roots(&mut gc).unwrap();
        for id in [REASON, A, B, RESOLVE, REJECT] {
            if id != omitted {
                gc.object(id).unwrap();
            }
        }
        while let Some((space, id)) = gc.pop().unwrap() {
            assert!(space == Space::Heap);
            trace.visit(id, &mut gc).unwrap();
        }
        gc.plan().unwrap();
        trace.compact(&mut gc, &mut i.budget).unwrap();
        let current = gc.object(A).unwrap();
        let value = gc.object(RESOLVE).unwrap();
        assert_eq!(current == A, omitted == B);
        assert_ne!(value, RESOLVE);
        assert!(matches!(
            i.heap.settle_promise(&host, &mut i.budget, plan),
            Err(Fault::InvalidState)
        ));
        assert_eq!(promise_at(&i.heap, A).result(), None);
        let mut target = promise_at(&i.heap, current);
        let claim = Promise::new(current).1;
        assert!(target.claim(claim));
        let outcome = Settlement::Fulfilled(Value::Object(value));
        let fresh = i
            .heap
            .prepare_settlement(
                &host,
                &mut i.budget,
                &mut i.jobs,
                (target, claim),
                outcome,
                |_| Ok(RealmId::PRIMARY),
            )
            .unwrap();
        i.heap.settle_promise(&host, &mut i.budget, fresh).unwrap();
        assert_eq!(promise_at(&i.heap, current).result(), Some(outcome));
    }
}
