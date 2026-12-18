#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::VecDeque;
use std::convert::Infallible;
use std::future::{Future, pending};
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::thread;

use jillclimb_frames::{Arguments, Frame, FrameHost, RegisterAccess, RegisterHost, StackHost};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer,
};
use jillclimb_suspension::{
    ContextReader, Saved, Slot, SuspensionAccess, SuspensionHost, Suspensions,
};
use jillclimb_value::{ObjectId, Value};

const FIRST: ObjectId = ObjectId::new(1);
const SECOND: ObjectId = ObjectId::new(2);
const NONE: Arguments<'static> = Arguments::Values(&[]);

type Stack<'a> = jillclimb_frames::Stack<'a, Storage, u32>;
type Parked = Suspensions<Storage, u32>;

#[derive(Default)]
struct Storage {
    requests: AtomicUsize,
    failure: Mutex<Option<(usize, Failure)>>,
    state: Arc<State>,
}

impl Storage {
    async fn get<T>(&self, n: usize) -> io::Result<Buffer<T>>
    where
        T: Default,
    {
        let index = self.requests.fetch_add(1, SeqCst) + 1;
        let fail = self
            .failure
            .lock()
            .unwrap()
            .filter(|(at, _)| *at == index)
            .map(|(_, f)| f);
        let count = match fail {
            Some(Failure::Refuse) => return Err(io::ErrorKind::OutOfMemory.into()),
            Some(Failure::Short) => n - 1,
            Some(Failure::Long) => n + 1,
            _ => n,
        };
        let mut data = Vec::new();
        data.resize_with(count, T::default);
        let bytes = std::mem::size_of_val(data.as_slice());
        self.state.live.fetch_add(bytes, SeqCst);
        let buffer = Buffer {
            data,
            state: Arc::clone(&self.state),
        };
        if matches!(fail, Some(Failure::Cancel | Failure::Drop)) {
            pending::<()>().await
        }
        Ok(buffer)
    }
}

impl Host for Storage {
    type Error = io::Error;
    fn cancelled(&self) -> bool {
        self.state.cancelled.load(SeqCst)
    }
}
impl FrameHost<u32> for Storage {
    type Frames = Buffer<Frame<u32>>;
    type Error = io::Error;

    async fn frames(&self, n: usize) -> io::Result<Self::Frames> {
        self.get(n).await
    }
}
impl RegisterAccess for Storage {
    type StackError = io::Error;
    type Values = Self;
    fn register_provider(&self) -> &Self::Values {
        self
    }
}

impl StackHost<u32> for Storage {
    type Callers = Self;
    fn frame_provider(&self) -> &Self::Callers {
        self
    }
}
impl RegisterHost for Storage {
    type Registers = Buffer<Value>;
    type Error = io::Error;

    async fn registers(&self, n: usize) -> io::Result<Self::Registers> {
        self.get(n).await
    }
}
impl SuspensionAccess<u32> for Storage {
    type Parked = Self;

    fn suspension_provider(&self) -> &Self {
        self
    }
}

impl SuspensionHost<u32, Buffer<Value>> for Storage {
    type Error = io::Error;
    type Suspensions = Buffer<Slot<u32, Buffer<Value>>>;

    async fn suspensions(&self, n: usize) -> io::Result<Self::Suspensions> {
        self.get(n).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Failure {
    Refuse,
    Short,
    Long,
    Cancel,
    Drop,
}

#[derive(Default)]
struct State {
    live: AtomicUsize,
    views: AtomicUsize,
    short_write: AtomicUsize,
    cancel_at: AtomicUsize,
    cancel_on_drop: AtomicBool,
    cancelled: AtomicBool,
}
impl State {
    fn touch(&self) {
        let views = self.views.fetch_add(1, SeqCst) + 1;
        if views == self.cancel_at.load(SeqCst) {
            self.cancelled.store(true, SeqCst)
        }
    }
}

struct Buffer<T> {
    data: Vec<T>,
    state: Arc<State>,
}

impl<T> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
        self.state.touch();
        &self.data
    }
}
impl<T> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        self.state.touch();
        if self.state.views.load(SeqCst) == self.state.short_write.load(SeqCst) {
            let n = self.data.len().saturating_sub(1);
            return &mut self.data[..n];
        }
        &mut self.data
    }
}
impl<T> Drop for Buffer<T> {
    fn drop(&mut self) {
        if self.state.cancel_on_drop.swap(false, SeqCst) {
            self.state.cancelled.store(true, SeqCst);
        }
        self.state
            .live
            .fetch_sub(std::mem::size_of_val(self.data.as_slice()), SeqCst);
    }
}

#[derive(Clone, Default)]
struct Tape(VecDeque<Atom>);

impl Writer for Tape {
    type Error = Infallible;
    fn write(&mut self, atom: Atom) -> Result<(), Infallible> {
        self.0.push_back(atom);
        Ok(())
    }
}

impl Reader for Tape {
    type Error = Infallible;
    fn read(&mut self) -> Result<Option<Atom>, Infallible> {
        Ok(self.0.pop_front())
    }
}

enum FrameCheck {
    Owner,
    Plain,
    SecondWindow,
    PeakMemory(usize),
}

impl ContextReader<Storage, u32> for FrameCheck {
    async fn context<R>(
        &self,
        host: &Storage,
        budget: &mut Budget,
        input: &mut Decoder<'_, Storage, R>,
        owner: ObjectId,
        registers: usize,
    ) -> Result<u32, SnapshotError<io::Error, R::Error>>
    where
        R: Reader,
    {
        match self {
            Self::Owner => {
                let context = input.u32()?;
                if context != owner.index() || registers != 1 {
                    return Err(SnapshotError::Invalid);
                }
                return Ok(context);
            }
            Self::Plain => {}
            Self::SecondWindow => {
                if owner == SECOND {
                    let _scratch = pin!(budget.storage(host, 1, || host.registers(1))).await?;
                }
            }
            Self::PeakMemory(retained) => {
                let missing = if owner == FIRST { 4 } else { 2 };
                assert_eq!(budget.used(Resource::Frames), 2);
                assert_eq!(
                    budget.used(Resource::MemoryBytes),
                    retained - missing * size_of::<Value>()
                );
                let (scratch, reservation) =
                    pin!(budget.storage(host, 3, || host.registers(3))).await?;
                drop(scratch);
                drop(reservation);
            }
        }
        input.u32()
    }
}

fn run<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension")
    };
    value
}

fn image(owner: ObjectId) -> Saved<'static, u32> {
    Saved {
        owner,
        context: owner.index(),
        arguments: &[Value::Boolean(true)],
        registers: &[Value::Number(23.0)],
    }
}

fn injected<T, F>(host: &Storage, fail: Failure, future: F)
where
    F: Future<Output = Result<T, Fault<io::Error>>>,
{
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    let result = future.as_mut().poll(&mut cx);
    match fail {
        Failure::Refuse => assert!(matches!(result, Poll::Ready(Err(Fault::Host(_))))),
        Failure::Short | Failure::Long => {
            assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))))
        }
        Failure::Cancel => {
            assert!(result.is_pending());
            host.state.cancelled.store(true, SeqCst);
            assert!(matches!(
                future.poll(&mut cx),
                Poll::Ready(Err(Fault::Cancelled))
            ));
        }
        Failure::Drop => assert!(result.is_pending()),
    }
}

/// Borrowed caller arguments, aliases and signed zero survive the end of
/// one evaluation. Resume uses the parked charge at the exact frame limit.
#[test]
fn transfer() {
    let host = Storage::default();
    let mut policy = Policy::default();
    policy.set(Resource::Frames, Limit::Finite(2));
    let mut budget = Budget::new(&policy);
    let mut store = Parked::new();
    {
        let mut stack = Stack::new(&mut budget);
        run(stack.push(&host, 3, 1, NONE)).unwrap();
        stack.top().unwrap().registers[0] = Value::Object(SECOND);
        run(stack.push(&host, 4, 2, Arguments::Registers { first: 0, count: 1 })).unwrap();
        let view = stack.top().unwrap();
        view.registers[0] = view.arguments[0];
        view.registers[1] = Value::Number(-0.0);
        assert_eq!(run(store.suspend(&host, &mut stack, FIRST)).unwrap(), 4);
        assert_eq!(stack.budget().used(Resource::Frames), 2);
        stack.top().unwrap().registers[0] = Value::Undefined;
    }
    assert_eq!(budget.used(Resource::Frames), 1);
    let mut stack = Stack::new(&mut budget);
    run(stack.push(&host, 5, 1, NONE)).unwrap();
    run(store.resume(&host, &mut stack, FIRST)).unwrap();
    assert!(store.is_empty());
    assert_eq!(stack.budget().used(Resource::Frames), 2);
    let view = stack.top().unwrap();
    assert_eq!(view.arguments, [Value::Object(SECOND)]);
    assert_eq!(view.registers[0], view.arguments[0]);
    assert!(view.registers[1].same_value(Value::Number(-0.0)));
    assert_eq!(stack.pop().unwrap(), 4);
    assert_eq!(stack.pop().unwrap(), 5);
    drop(stack);
    assert_eq!(host.state.live.load(SeqCst), 0);
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert_eq!(budget.used(Resource::Frames), 0);
}

/// Failed initial allocation, growth, and reactivation do not expose a
/// partial frame or leak a request, memory, or frame charge.
#[test]
fn failed_requests() {
    for policy in [Policy::default(), Policy::permissive()] {
        for request in 1..=2 {
            for fail in [
                Failure::Refuse,
                Failure::Short,
                Failure::Long,
                Failure::Cancel,
                Failure::Drop,
            ] {
                for phase in 0..3 {
                    let host = Storage::default();
                    let mut budget = Budget::new(&policy);
                    let mut store = Parked::new();
                    if phase != 0 {
                        run(store.restore(&host, &mut budget, image(FIRST))).unwrap()
                    }
                    let mut stack = Stack::new(&mut budget);
                    run(stack.push(&host, 3, 1, NONE)).unwrap();
                    *host.failure.lock().unwrap() =
                        Some((host.requests.load(SeqCst) + request, fail));
                    let bytes = stack.budget().used(Resource::MemoryBytes);
                    let parked = store.len();
                    if phase == 2 {
                        injected(&host, fail, store.resume(&host, &mut stack, FIRST));
                    } else {
                        injected(&host, fail, store.suspend(&host, &mut stack, SECOND));
                    }
                    assert_eq!(store.len(), parked);
                    assert_eq!(*stack.top().unwrap().context, 3);
                    assert_eq!(stack.budget().used(Resource::Frames), parked + 1);
                    assert_eq!(stack.budget().used(Resource::MemoryBytes), bytes);
                    assert_eq!(host.state.live.load(SeqCst), bytes);
                    if !matches!(fail, Failure::Cancel) {
                        if phase == 2 {
                            run(store.resume(&host, &mut stack, FIRST)).unwrap()
                        } else {
                            run(store.suspend(&host, &mut stack, SECOND)).unwrap();
                        }
                    }
                    drop(stack);
                    drop(store);
                    assert_eq!(host.state.live.load(SeqCst), 0);
                }
            }
        }
    }
}

/// Snapshot preflight borrows only the slot table and can stop between
/// two parked frames without charging fuel or consuming either frame.
#[test]
fn inspect_parked_contexts() {
    let host = Storage::default();
    let mut budget = Budget::new(&Policy::default());
    let mut store = Suspensions::<Storage, u32>::new();
    for owner in [FIRST, SECOND] {
        run(store.restore(&host, &mut budget, image(owner))).unwrap();
    }
    let before = host.state.views.load(SeqCst);
    assert!(
        store
            .any_context(&host, |&id| id == SECOND.index())
            .unwrap()
    );
    assert_eq!(host.state.views.load(SeqCst), before + 1);
    assert!(matches!(
        store.any_context(&host, |_| {
            host.state.cancelled.store(true, SeqCst);
            false
        }),
        Err(Fault::Cancelled)
    ));
    assert_eq!(store.len(), 2);
    assert_eq!(budget.used(Resource::Fuel), 0);
}

/// Cancellation from any stable host slice view leaves the caller and
/// original snapshot entry intact with all live capacity accounted for.
#[test]
fn cancelled_view() {
    for resume in [false, true] {
        for at in 1..100 {
            let host = Storage::default();
            let mut budget = Budget::new(&Policy::permissive());
            let mut store = Parked::new();
            run(store.restore(&host, &mut budget, image(FIRST))).unwrap();
            let mut stack = Stack::new(&mut budget);
            run(stack.push(&host, 3, 1, NONE)).unwrap();
            let before = host.state.live.load(SeqCst);
            host.state
                .cancel_at
                .store(host.state.views.load(SeqCst) + at, SeqCst);
            let result = if resume {
                run(store.resume(&host, &mut stack, FIRST))
            } else {
                run(store.suspend(&host, &mut stack, SECOND)).map(|_| ())
            };
            if !host.cancelled() {
                assert!(result.is_ok());
                assert!(at < 99);
                break;
            }
            assert!(matches!(result, Err(Fault::Cancelled)));
            assert_eq!(store.len(), 1);
            assert_eq!(store.entry(0).unwrap().owner, FIRST);
            assert_eq!(*stack.top().unwrap().context, 3);
            assert_eq!(stack.budget().used(Resource::Frames), 2);
            assert_eq!(
                stack.budget().used(Resource::MemoryBytes),
                host.state.live.load(SeqCst)
            );
            assert_eq!(
                host.state.live.load(SeqCst),
                before,
                "resume={resume} view={at}"
            );
        }
    }
}

/// Restore rejects duplicate owners and accounts for live frames and storage.
/// Removing the middle entry cannot change guest identities.
#[test]
fn restore() {
    let host = Storage::default();
    let mut store = Parked::new();
    let mut budget = Budget::new(&Policy::permissive());
    for i in 1..=5 {
        run(store.restore(&host, &mut budget, image(ObjectId::new(i)))).unwrap();
    }
    let bytes = budget.used(Resource::MemoryBytes);
    assert!(matches!(
        run(store.restore(&host, &mut budget, image(FIRST))),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Frames), 5);
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    assert_eq!(budget.used(Resource::Fuel), 0);
    for i in [3, 4, 1, 5, 2] {
        store.discard(&host, &mut budget, ObjectId::new(i)).unwrap();
    }
    assert!(store.is_empty());
    assert_eq!(budget.used(Resource::Frames), 0);
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    for resource in [Resource::Frames, Resource::MemoryBytes] {
        let mut policy = Policy::permissive();
        policy.set(resource, Limit::Finite(0));
        let mut budget = Budget::new(&policy);
        assert!(
            matches!(run(store.restore(&host,&mut budget,image(FIRST))),Err(Fault::Exhausted(r)) if r==resource)
        );
        assert!(store.is_empty());
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::Frames), 0);
    }
}

/// Repeated transfers use constant native stack and release empty storage.
#[test]
fn bounded_stack() {
    thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let host = Storage::default();
            let mut budget = Budget::new(&Policy::default());
            let mut stack = Stack::new(&mut budget);
            let mut store = Parked::new();
            run(stack.push(&host, 1, 1, NONE)).unwrap();
            for i in 0..10_000 {
                stack.top().unwrap().registers[0] = Value::Number(f64::from(i));
                run(store.suspend(&host, &mut stack, FIRST)).unwrap();
                run(store.resume(&host, &mut stack, FIRST)).unwrap();
                assert_eq!(
                    stack.top().unwrap().registers[0],
                    Value::Number(f64::from(i))
                );
            }
            drop(stack);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        })
        .unwrap()
        .join()
        .unwrap();
}

fn packet(
    host: &Storage,
    budget: &Budget,
    parked: &Suspensions<Storage, u32>,
) -> (Tape, Checkpoint) {
    let mut tape = Tape::default();
    let mut out = Encoder::with_suspensions(host, &mut tape, budget, 1, parked.len()).unwrap();
    parked
        .write_snapshot(&mut out, |out, saved| out.u32(saved.context))
        .unwrap();
    let checkpoint = out.finish().unwrap();
    (tape, checkpoint)
}

async fn decode(
    host: &Storage,
    budget: &mut Budget,
    input: &mut Decoder<'_, Storage, Tape>,
) -> Result<Suspensions<Storage, u32>, SnapshotError<io::Error, Infallible>> {
    Parked::read_snapshot(
        host,
        budget,
        input,
        &FrameCheck::Owner,
        |input, _, saved| {
            input.check()?;
            let expected = image(saved.owner);
            if expected.arguments != saved.arguments || expected.registers != saved.registers {
                return Err(SnapshotError::Invalid);
            }
            Ok(())
        },
    )
    .await
}

/// Deleting a parked frame can leave spare capacity and reorder survivors.
/// Restore reproduces their order, charges and future discard costs exactly.
#[test]
fn snapshot_table() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut source = Parked::new();
        let third = ObjectId::new(3);
        for id in [FIRST, SECOND, third] {
            run(source.restore(&host, &mut budget, image(id))).unwrap();
        }
        source.discard(&host, &mut budget, FIRST).unwrap();
        let (mut tape, checkpoint) = packet(&host, &budget, &source);
        let saved = tape.clone();
        let mut ceiling = policy.clone();
        ceiling.set(Resource::Frames, Limit::Finite(2));
        let (mut input, mut imported) =
            Decoder::new(&host, &mut tape, &checkpoint, &ceiling, 1).unwrap();
        let mut restored = run(decode(&host, &mut imported, &mut input)).unwrap();
        input.finish().unwrap();
        assert_eq!(packet(&host, &imported, &restored).0.0, saved.0);
        for (table, meter) in [(&mut source, &mut budget), (&mut restored, &mut imported)] {
            assert_eq!(table.entry(0).unwrap().owner, third);
            table.discard(&host, meter, SECOND).unwrap();
            table.discard(&host, meter, third).unwrap();
        }
        for &resource in Resource::ALL {
            assert_eq!(budget.used(resource), imported.used(resource));
        }
        assert_eq!(host.state.live.load(SeqCst), 0);
    }
}

/// v28 adds two links per retained slot. Reprice spare slots too, without
/// raising the writer's policy or the restoring host's memory ceiling.
#[test]
fn migrate_frame_table() {
    let host = Storage::default();
    let mut live = Budget::new(&Policy::permissive());
    let mut source = Parked::new();
    for id in [FIRST, SECOND] {
        run(source.restore(&host, &mut live, image(id))).unwrap();
    }
    source.discard(&host, &mut live, FIRST).unwrap();
    assert!(source.capacity() > source.len());
    let current = live.used(Resource::MemoryBytes);
    let old = current - source.capacity() * size_of::<[u32; 2]>();
    for version in [26, 27] {
        for (saved_limit, ceiling) in [(old, current), (current, current - 1), (current, current)] {
            let mut policy = Policy::permissive();
            policy.set(Resource::MemoryBytes, Limit::Finite(saved_limit));
            let mut saved = Budget::new(&policy);
            saved.charge(&host, Resource::MemoryBytes, old).unwrap();
            saved.charge(&host, Resource::Frames, source.len()).unwrap();
            saved.charge(&host, Resource::Fuel, 42).unwrap();
            // The wire representation did not change, only the live charge.
            let mut tape = Tape::default();
            let mut out =
                Encoder::with_suspensions(&host, &mut tape, &saved, version, source.len()).unwrap();
            source
                .write_snapshot(&mut out, |out, frame| out.u32(frame.context))
                .unwrap();
            let checkpoint = out.finish().unwrap();
            policy.set(Resource::MemoryBytes, Limit::Finite(ceiling));
            let (mut input, mut budget) =
                Decoder::realm(&host, &mut tape, &checkpoint, &policy).unwrap();
            let result = run(decode(&host, &mut budget, &mut input));
            if saved_limit.min(ceiling) < current {
                assert!(matches!(
                    result,
                    Err(SnapshotError::Fault(Fault::Exhausted(
                        Resource::MemoryBytes
                    )))
                ));
            } else {
                let mut restored = result.unwrap();
                input.reconcile(&budget).unwrap();
                input.finish().unwrap();
                assert_eq!(budget.used(Resource::MemoryBytes), current);
                assert_eq!(budget.used(Resource::Fuel), 42);
                restored.discard(&host, &mut budget, SECOND).unwrap();
            }
            assert_eq!(checkpoint.budget().used(Resource::MemoryBytes), old);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            assert_eq!(budget.used(Resource::Frames), 0);
        }
    }
}

fn two_frames(policy: &Policy) -> (Tape, Checkpoint) {
    let host = Storage::default();
    let mut budget = Budget::new(policy);
    let mut parked = Parked::new();
    for owner in [FIRST, SECOND] {
        run(parked.restore(&host, &mut budget, image(owner))).unwrap();
    }
    packet(&host, &budget, &parked)
}

/// Duplicate owners, invalid cursors, wrong lengths and malformed contents
/// cannot leave an earlier frame or memory charged.
#[test]
fn invalid_parked_records() {
    let policy = Policy::permissive();
    let (tape, checkpoint) = two_frames(&policy);
    assert_eq!(tape.0[10], Atom::U32(SECOND.index()));
    for (index, atom) in [
        (1, Atom::U64(1)),
        (1, Atom::U64(u64::MAX)),
        (2, Atom::U64(1)),
        (10, Atom::U32(FIRST.index())),
        (11, Atom::U64(u64::MAX)),
        (12, Atom::U64(0)),
        (13, Atom::U32(0)),
        (14, Atom::U8(2)),
        (16, Atom::U64(0)),
    ] {
        let host = Storage::default();
        let mut bad = tape.clone();
        bad.0[index] = atom;
        let (mut input, mut budget) =
            Decoder::new(&host, &mut bad, &checkpoint, &policy, 1).unwrap();
        let result = run(decode(&host, &mut budget, &mut input));
        if (index, atom) == (1, Atom::U64(u64::MAX)) {
            // The table size must fit before the host allocates any slots.
            assert!(matches!(
                result,
                Err(SnapshotError::Record(SnapshotRecordError::Size))
            ));
            assert_eq!(host.requests.load(SeqCst), 0);
        } else {
            assert!(matches!(result, Err(SnapshotError::Invalid)));
        }
        assert_eq!(host.state.live.load(SeqCst), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::Frames), 0);
    }
    for limit in [0, 1] {
        let host = Storage::default();
        let mut tape = tape.clone();
        let mut policy = Policy::permissive();
        policy.set(Resource::Frames, Limit::Finite(limit));
        let (mut input, mut budget) =
            Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
        assert!(matches!(
            run(decode(&host, &mut budget, &mut input)),
            Err(SnapshotError::Fault(Fault::Exhausted(Resource::Frames)))
        ));
        assert_eq!(host.requests.load(SeqCst), 0);
    }
}

/// Each table and register request can fail or suspend. Dropping the
/// future discards all earlier entries and permits a clean retry.
#[test]
fn snapshot_storage_boundaries() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (tape, checkpoint) = two_frames(&policy);
        for request in 1..=3 {
            for failure in [
                Failure::Refuse,
                Failure::Short,
                Failure::Long,
                Failure::Cancel,
                Failure::Drop,
            ] {
                let host = Storage::default();
                *host.failure.lock().unwrap() = Some((request, failure));
                let mut data = tape.clone();
                let (mut input, mut budget) =
                    Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
                injected(&host, failure, async {
                    match decode(&host, &mut budget, &mut input).await {
                        Err(SnapshotError::Fault(error)) => Err(error),
                        Err(error) => panic!("unexpected snapshot error {error}"),
                        Ok(table) => Ok(table),
                    }
                });
                assert_eq!(host.state.live.load(SeqCst), 0);
                for resource in [Resource::Frames, Resource::MemoryBytes] {
                    assert_eq!(budget.used(resource), 0);
                }
                host.state.cancelled.store(false, SeqCst);
                *host.failure.lock().unwrap() = None;
                let mut retry = tape.clone();
                let (mut input, mut budget) =
                    Decoder::new(&host, &mut retry, &checkpoint, &policy, 1).unwrap();
                let restored = run(decode(&host, &mut budget, &mut input)).unwrap();
                input.finish().unwrap();
                assert_eq!(packet(&host, &budget, &restored).0.0, tape.0);
            }
        }
    }
}

/// Every snapshot storage view may cancel synchronously, including the
/// final access to the completed entry. No staged live charge survives.
#[test]
fn cancellation_in_all_snapshot_views() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut tape, checkpoint) = two_frames(&policy);
        let clean = tape.clone();
        let host = Storage::default();
        let (mut input, mut budget) =
            Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
        let table = run(decode(&host, &mut budget, &mut input)).unwrap();
        input.finish().unwrap();
        let views = host.state.views.load(SeqCst);
        let bytes = budget.used(Resource::MemoryBytes);
        drop(table);
        for at in 1..=views {
            let h = Storage::default();
            h.state.cancel_at.store(at, SeqCst);
            let mut tape = clean.clone();
            let (mut input, mut b) = Decoder::new(&h, &mut tape, &checkpoint, &policy, 1).unwrap();
            assert!(
                matches!(
                    run(decode(&h, &mut b, &mut input)),
                    Err(SnapshotError::Fault(Fault::Cancelled))
                ),
                "{at}"
            );
            assert_eq!(h.state.live.load(SeqCst), 0);
            for resource in [Resource::Frames, Resource::MemoryBytes] {
                assert_eq!(b.used(resource), 0);
            }
        }
        for (resource, bound) in [(Resource::MemoryBytes, bytes), (Resource::Frames, 2)] {
            for limit in [0, bound - 1, bound, bound + 1] {
                let h = Storage::default();
                let mut data = clean.clone();
                let mut ceiling = policy.clone();
                ceiling.set(resource, Limit::Finite(limit));
                let (mut input, mut b) =
                    Decoder::new(&h, &mut data, &checkpoint, &ceiling, 1).unwrap();
                let result = run(decode(&h, &mut b, &mut input));
                if limit < bound {
                    assert!(
                        matches!(result,Err(SnapshotError::Fault(Fault::Exhausted(r))) if r==resource)
                    );
                    assert_eq!(b.used(Resource::MemoryBytes), 0);
                    assert_eq!(b.used(Resource::Frames), 0);
                } else {
                    assert!(result.is_ok());
                    input.finish().unwrap();
                    assert_eq!(b.used(Resource::MemoryBytes), bytes);
                    drop(result);
                }
                assert_eq!(h.state.live.load(SeqCst), 0);
            }
        }
    }
}

/// Empty and variable windows preserve raw negative-zero and NaN bits,
/// owner order, exact fuel and charges even after swap-removing frames.
#[test]
fn variable_snapshot_windows() {
    let host = Storage::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut parked = Parked::new();
    for i in 0..65usize {
        let id = u32::try_from(i).unwrap();
        let bits = 0xfff0_0000_0000_0001_u64 + u64::from(id);
        let registers = vec![Value::Number(f64::from_bits(bits)); i % 13];
        let arguments = vec![Value::Number(-0.0); i % 11];
        run(parked.restore(
            &host,
            &mut budget,
            Saved {
                context: id,
                owner: ObjectId::new(id),
                arguments: &arguments,
                registers: &registers,
            },
        ))
        .unwrap();
    }
    for i in (1..65).step_by(3) {
        parked
            .discard(&host, &mut budget, ObjectId::new(i))
            .unwrap();
    }
    let (mut tape, checkpoint) = packet(&host, &budget, &parked);
    let saved = tape.0.clone();
    let (mut input, mut imported) =
        Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
    let mut restored = run(Parked::read_snapshot(
        &host,
        &mut imported,
        &mut input,
        &FrameCheck::Plain,
        |_, _, _| Ok(()),
    ))
    .unwrap();
    input.finish().unwrap();
    assert_eq!(packet(&host, &imported, &restored).0.0, saved);
    for (table, meter) in [(&mut parked, &mut budget), (&mut restored, &mut imported)] {
        while !table.is_empty() {
            let owner = table.entry(0).unwrap().owner;
            let mut stack = Stack::new(meter);
            run(table.resume(&host, &mut stack, owner)).unwrap();
            assert_eq!(*stack.top().unwrap().context, owner.index());
            stack.pop().unwrap();
        }
    }
    for &resource in Resource::ALL {
        assert_eq!(budget.used(resource), imported.used(resource));
    }
    assert_eq!(host.state.live.load(SeqCst), 0);
}

/// Refusal, cancellation or a dropped future during verification of the
/// second site must release the first window and both frame reservations.
#[test]
fn suspended_site_verification_is_transactional() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (data, checkpoint) = two_frames(&policy);
        for failure in [
            Failure::Refuse,
            Failure::Short,
            Failure::Long,
            Failure::Cancel,
            Failure::Drop,
        ] {
            let host = Storage::default();
            *host.failure.lock().unwrap() = Some((3, failure));
            let mut tape = data.clone();
            let (mut input, mut budget) =
                Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
            injected(&host, failure, async {
                let result = Parked::read_snapshot(
                    &host,
                    &mut budget,
                    &mut input,
                    &FrameCheck::SecondWindow,
                    |_, prefix, saved| {
                        assert_eq!(saved.owner, FIRST);
                        assert!(prefix.is_empty());
                        Ok(())
                    },
                )
                .await;
                match result {
                    Err(SnapshotError::Fault(error)) => Err(error),
                    Err(error) => panic!("unexpected snapshot error {error}"),
                    Ok(table) => Ok(table),
                }
            });
            assert_eq!(host.state.live.load(SeqCst), 0);
            for resource in [Resource::Frames, Resource::MemoryBytes] {
                assert_eq!(budget.used(resource), 0);
            }
        }
    }
}

/// When context verification runs, only earlier windows are live and
/// temporary verification storage counts against the same memory ceiling.
#[test]
fn verification_uses_original_budget_and_links_only_to_prior_entries() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (source, checkpoint) = two_frames(&policy);
        let retained = checkpoint.budget().used(Resource::MemoryBytes);
        // The second window holds two values. Three scratch slots peak
        // one value above the final retained size.
        let peak = retained + size_of::<Value>();
        for limit in [peak - 1, peak, peak + 1] {
            for reject_last in [false, true] {
                let host = Storage::default();
                let mut ceiling = policy.clone();
                ceiling.set(Resource::MemoryBytes, Limit::Finite(limit));
                let mut tape = source.clone();
                let (mut input, mut budget) =
                    Decoder::new(&host, &mut tape, &checkpoint, &ceiling, 1).unwrap();
                let outcome = run(Parked::read_snapshot(
                    &host,
                    &mut budget,
                    &mut input,
                    &FrameCheck::PeakMemory(retained),
                    |_, prefix, saved| {
                        if saved.owner == FIRST {
                            assert!(prefix.is_empty());
                            assert!(matches!(prefix.entry(0), Err(Fault::InvalidState)));
                        } else {
                            assert_eq!(prefix.len(), 1);
                            let previous = prefix.entry(0).map_err(Fault::widen)?;
                            assert_eq!(previous.owner, FIRST);
                            assert_eq!(previous.registers, image(FIRST).registers);
                            assert!(matches!(prefix.entry(1), Err(Fault::InvalidState)));
                            if reject_last {
                                return Err(SnapshotError::Invalid);
                            }
                        }
                        Ok(())
                    },
                ));
                if limit < peak {
                    assert!(matches!(
                        outcome,
                        Err(SnapshotError::Fault(Fault::Exhausted(
                            Resource::MemoryBytes
                        )))
                    ));
                } else if reject_last {
                    assert!(matches!(outcome, Err(SnapshotError::Invalid)));
                } else {
                    let mut parked = outcome.unwrap();
                    input.finish().unwrap();
                    assert_eq!(packet(&host, &budget, &parked).0.0, source.0);
                    parked.discard(&host, &mut budget, FIRST).unwrap();
                    parked.discard(&host, &mut budget, SECOND).unwrap();
                }
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
                assert_eq!(budget.used(Resource::Frames), 0);
                assert_eq!(host.state.live.load(SeqCst), 0);
            }
        }
    }
}

/// Cancellation raised by a host destructor must be terminal even when
/// it arrives during retirement after the frame transfer already committed.
#[test]
fn retired_suspension_storage_latches_cancellation() {
    for policy in [Policy::default(), Policy::permissive()] {
        for action in 0..4 {
            let host = Storage::default();
            let mut budget = Budget::new(&policy);
            let mut table = Parked::new();
            run(table.restore(&host, &mut budget, image(FIRST))).unwrap();
            let mut stack = Stack::new(&mut budget);
            run(stack.push(&host, 31, 1, NONE)).unwrap();
            host.state.cancel_on_drop.store(true, SeqCst);
            let result = match action {
                0 => run(table.restore(&host, stack.budget(), image(SECOND))),
                1 => run(table.suspend(&host, &mut stack, SECOND)).map(|_| ()),
                2 => run(table.resume(&host, &mut stack, FIRST)),
                _ => table
                    .discard(&host, stack.budget(), FIRST)
                    .map_err(Fault::widen),
            };
            assert!(host.state.cancelled.swap(false, SeqCst));
            assert!(matches!(result, Err(Fault::Cancelled)), "action {action}");
            assert!(matches!(stack.budget().check(&host), Err(Fault::Cancelled)));
            assert_eq!(
                stack.budget().used(Resource::MemoryBytes),
                host.state.live.load(SeqCst)
            );
            drop(stack);
            assert_eq!(budget.used(Resource::Frames), table.len());
            assert_eq!(
                budget.used(Resource::MemoryBytes),
                host.state.live.load(SeqCst)
            );
            drop(table);
            assert_eq!(host.state.live.load(SeqCst), 0);
        }
    }
}

/// A duplicate owner wins before either length is read. A codec error before
/// the cursor finishes wins over window overflow and cancellation in cleanup.
#[test]
fn second_frame_preserves_first_error() {
    struct Interrupt {
        tape: Tape,
        remaining: usize,
    }

    impl Reader for Interrupt {
        type Error = io::Error;

        fn read(&mut self) -> io::Result<Option<Atom>> {
            if self.remaining == 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            self.remaining -= 1;
            Ok(self.tape.0.pop_front())
        }
    }

    for policy in [Policy::default(), Policy::permissive()] {
        let (tape, checkpoint) = two_frames(&policy);
        assert_eq!(tape.0[10], Atom::U32(SECOND.index()));
        for (stop, duplicate) in [(11, true), (11, false), (12, false), (13, false)] {
            let host = Storage::default();
            let mut reader = Interrupt {
                tape: tape.clone(),
                remaining: stop,
            };
            if duplicate {
                reader.tape.0[10] = Atom::U32(FIRST.index());
            }
            reader.tape.0[11] = Atom::U64(u64::MAX);
            let (mut input, mut budget) =
                Decoder::new(&host, &mut reader, &checkpoint, &policy, 1).unwrap();
            host.state.cancel_on_drop.store(true, SeqCst);
            let outcome = run(Parked::read_snapshot(
                &host,
                &mut budget,
                &mut input,
                &FrameCheck::Owner,
                |_, _, saved| {
                    assert_eq!(saved.owner, FIRST);
                    Ok(())
                },
            ));
            if duplicate {
                assert!(matches!(outcome, Err(SnapshotError::Invalid)));
            } else {
                assert!(matches!(outcome, Err(SnapshotError::Codec(error))
                    if error.kind() == io::ErrorKind::BrokenPipe));
            }
            assert_eq!(reader.remaining, 0);
            assert_eq!(host.requests.load(SeqCst), 2);
            assert!(host.cancelled());
            assert_eq!(host.state.live.load(SeqCst), 0);
            for resource in [Resource::MemoryBytes, Resource::Frames] {
                assert_eq!(budget.used(resource), 0);
            }
            host.state.cancelled.store(false, SeqCst);
            let mut clean = tape.clone();
            let (mut input, mut budget) =
                Decoder::new(&host, &mut clean, &checkpoint, &policy, 1).unwrap();
            let restored = run(decode(&host, &mut budget, &mut input)).unwrap();
            input.finish().unwrap();
            assert_eq!(packet(&host, &budget, &restored).0.0, tape.0);
        }
    }
}

/// Reusing a vacant slot checks its current capacity and cancellation before
/// moving the new frame. A short final write keeps the old owner and charges.
#[test]
fn spare_slot_publication_is_atomic() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut last_view = 0;
        for (short, cancel) in [(false, false), (false, true), (true, false), (true, true)] {
            let host = Storage::default();
            let mut budget = Budget::new(&policy);
            let mut table = Parked::new();
            for id in [FIRST, SECOND] {
                run(table.restore(&host, &mut budget, image(id))).unwrap();
            }
            table.discard(&host, &mut budget, SECOND).unwrap();
            assert!(table.capacity() >= 2);
            let live = budget.used(Resource::MemoryBytes);
            let requests = host.requests.load(SeqCst);
            if short {
                host.state.short_write.store(last_view, SeqCst);
            }
            if cancel {
                host.state.cancel_at.store(last_view, SeqCst);
            }

            let result = run(table.restore(&host, &mut budget, image(SECOND)));
            assert_eq!(host.requests.load(SeqCst), requests + 1);
            if !short && !cancel {
                result.unwrap();
                last_view = host.state.views.load(SeqCst);
                assert_eq!(table.entry(1).unwrap().owner, SECOND);
                continue;
            }
            assert_eq!(host.state.views.load(SeqCst), last_view);
            assert_eq!(host.state.cancelled.swap(false, SeqCst), cancel);
            if short {
                assert!(matches!(result, Err(Fault::Capacity)));
            } else {
                assert!(matches!(result, Err(Fault::Cancelled)));
                assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
            }
            assert_eq!(table.len(), 1);
            assert_eq!(table.entry(0).unwrap().owner, FIRST);
            assert_eq!(table.entry(0).unwrap().registers, image(FIRST).registers);
            assert_eq!(budget.used(Resource::Frames), 1);

            assert_eq!(budget.used(Resource::MemoryBytes), live);
            assert_eq!(host.state.live.load(SeqCst), live);
            if !cancel {
                run(table.restore(&host, &mut budget, image(SECOND))).unwrap();
                assert_eq!(table.entry(1).unwrap().owner, SECOND);
            }
            drop(table);
            assert_eq!(host.state.live.load(SeqCst), 0);
        }
    }
}
