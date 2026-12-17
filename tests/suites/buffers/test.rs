//! Transactional backing-store allocation and failure injection.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::fmt;
use std::future::poll_fn;
use std::mem::size_of_val;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_binary::{ElementType, Numeric};
use jillclimb_buffer_span::{Overlap, Span};
use jillclimb_buffers::{
    BufferHost, BufferId, BufferSlot, Buffers, Prepared, Resized, SharedMemory, SharedPrefix,
};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_snapshot::{
    Atom, Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer,
};
use jillclimb_typed_array::{Buffer, DataView, Transfer, TypedArray};

const SLOT: usize = size_of::<BufferSlot<Storage<u8>>>();

#[derive(Default)]
struct TestHost {
    live: Arc<AtomicUsize>,
    action: Mutex<Option<(Service, Action)>>,
    target_count: Mutex<Option<usize>>,
    shorten: Arc<AtomicBool>,
    cancel_after: Mutex<Option<usize>>,
}

impl TestHost {
    async fn request<T>(
        &self,
        service: Service,
        count: usize,
        init: impl FnMut() -> T,
    ) -> Result<Storage<T>, Refused> {
        let count = poll_fn(|_| {
            let action = *self.action.lock().unwrap();
            if let Some((target, action)) = action
                && target == service
                && self.target_count.lock().unwrap().is_none_or(|n| count == n)
            {
                match action {
                    Action::Wait => Poll::Pending,
                    Action::Reject => Poll::Ready(Err(Refused)),
                    Action::Short => Poll::Ready(Ok(count - 1)),
                    Action::Long => Poll::Ready(Ok(count + 1)),
                }
            } else {
                Poll::Ready(Ok(count))
            }
        })
        .await?;
        let mut data = Vec::new();
        data.try_reserve_exact(count).map_err(|_| Refused)?;
        data.resize_with(count, init);
        self.live.fetch_add(size_of::<T>() * count, Relaxed);
        Ok(Storage {
            data,
            shorten: (service == Service::Slots).then(|| Arc::clone(&self.shorten)),
            live: Arc::clone(&self.live),
        })
    }

    fn check(&self, budget: &Budget, bytes: usize) {
        assert_eq!(self.live.load(Relaxed), bytes);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    }
}

impl Host for TestHost {
    type Error = Refused;

    fn cancelled(&self) -> bool {
        let mut cancel_after = self.cancel_after.lock().unwrap();
        if let Some(count) = *cancel_after {
            if count == 0 {
                return true;
            }
            *cancel_after = Some(count - 1);
        }
        false
    }
}

impl BufferHost for TestHost {
    type BufferBytes = Storage<u8>;
    type BufferSlots = Storage<BufferSlot<Self::BufferBytes>>;

    async fn buffer_slots(&self, count: usize) -> Result<Self::BufferSlots, Refused> {
        self.request(Service::Slots, count, BufferSlot::default)
            .await
    }

    async fn buffer_bytes(&self, count: usize) -> Result<Self::BufferBytes, Refused> {
        self.request(Service::Bytes, count, || 0xa5).await
    }
}

struct Storage<T> {
    data: Vec<T>,
    shorten: Option<Arc<AtomicBool>>,
    live: Arc<AtomicUsize>,
}

impl<T> Storage<T> {
    fn exposed(&self) -> usize {
        self.data.len() - usize::from(self.shorten.as_ref().is_some_and(|v| v.load(Relaxed)))
    }
}

impl<T> AsRef<[T]> for Storage<T> {
    fn as_ref(&self) -> &[T] {
        &self.data[..self.exposed()]
    }
}

impl<T> AsMut<[T]> for Storage<T> {
    fn as_mut(&mut self) -> &mut [T] {
        let length = self.exposed();
        &mut self.data[..length]
    }
}

impl<T> Drop for Storage<T> {
    fn drop(&mut self) {
        self.live
            .fetch_sub(self.data.len() * size_of::<T>(), Relaxed);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Service {
    Slots,
    Bytes,
}

#[derive(Clone, Copy)]
enum Action {
    Reject,
    Long,
    Short,
    Wait,
}

#[derive(Debug, Eq, PartialEq)]
struct Refused;

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("refused")
    }
}

impl std::error::Error for Refused {}

#[derive(Clone, Default)]
struct Tape(Vec<Atom>, usize);

impl Writer for Tape {
    type Error = Infallible;

    fn write(&mut self, atom: Atom) -> Result<(), Infallible> {
        self.0.push(atom);
        Ok(())
    }
}

impl Reader for Tape {
    type Error = Infallible;

    fn read(&mut self) -> Result<Option<Atom>, Infallible> {
        let field = self.0.get(self.1).copied();
        self.1 += 1;
        Ok(field)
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

/// Allocation and regrowth expose no stale host data, transfer preserves
/// the prefix, and detaching releases the allocation without reusing its ID.
#[test]
fn resize_and_transfer() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut buffers = Buffers::new();
    let shape = Buffer::new(4, Some(8)).unwrap();
    let id = finish(buffers.prepare(&host, &mut budget, shape))
        .unwrap()
        .commit()
        .unwrap();
    host.check(&budget, SLOT + 4);
    let (_, bytes) = buffers.get_mut(id).unwrap();
    assert_eq!(bytes, [0; 4]);
    bytes.copy_from_slice(&[1, 2, 3, 4]);
    finish(buffers.resize(&host, &mut budget, id, shape.resized(2).unwrap())).unwrap();
    host.check(&budget, SLOT + 2);
    finish(buffers.resize(&host, &mut budget, id, shape)).unwrap();
    assert_eq!(buffers.get(id).unwrap().1, [1, 2, 0, 0]);
    let next = shape.transferred(Some(9), Transfer::Fixed).unwrap();
    let prepared = finish(buffers.prepare(&host, &mut budget, next)).unwrap();
    let new_id = prepared.commit_transfer(id, Transfer::Fixed).unwrap();
    assert_ne!(id, new_id);
    host.check(&budget, 2 * SLOT + 9);
    assert_eq!(buffers.get(new_id).unwrap().1, [1, 2, 0, 0, 0, 0, 0, 0, 0]);
    let (detached, bytes) = buffers.get(id).unwrap();
    assert!(detached.is_detached());
    assert!(bytes.is_empty());
    buffers.detach(&host, &mut budget, new_id).unwrap();
    host.check(&budget, 2 * SLOT);
    drop(buffers);
    assert_eq!(host.live.load(Relaxed), 0);
}

/// Either service may refuse or expose too few or too many slots. Failed
/// growth preserves all existing data and a retry uses the same identity.
#[test]
fn rejected_requests() {
    for policy in [Policy::default(), Policy::permissive()] {
        for service in [Service::Slots, Service::Bytes] {
            for action in [Action::Reject, Action::Short, Action::Long] {
                let host = TestHost::default();
                let mut budget = Budget::new(&policy);
                let mut buffers = Buffers::new();
                let shape = Buffer::new(2, Some(3)).unwrap();
                let original = finish(buffers.prepare(&host, &mut budget, shape))
                    .unwrap()
                    .commit()
                    .unwrap();
                buffers.get_mut(original).unwrap().1.fill(42);
                *host.action.lock().unwrap() = Some((service, action));
                let error = if matches!(action, Action::Reject) {
                    Fault::Host(Refused)
                } else {
                    Fault::Capacity
                };
                assert_eq!(
                    finish(buffers.prepare(&host, &mut budget, shape))
                        .err()
                        .as_ref(),
                    Some(&error)
                );
                if service == Service::Bytes {
                    let next = shape.resized(3).unwrap();
                    assert_eq!(
                        finish(buffers.resize(&host, &mut budget, original, next)),
                        Err(error)
                    );
                }
                host.check(&budget, SLOT + 2);
                assert_eq!(buffers.get(original).unwrap().1, [42; 2]);
                assert_eq!(buffers.get(BufferId::new(1)), Err(Fault::InvalidState));
                *host.action.lock().unwrap() = None;
                let id = finish(buffers.prepare(&host, &mut budget, shape))
                    .unwrap()
                    .commit()
                    .unwrap();
                assert_eq!(id.index(), 1);
                assert_eq!(buffers.get(original).unwrap().1, [42; 2]);
                host.check(&budget, 2 * SLOT + 4);
            }
        }
    }
}

/// Cancellation and dropping at either suspension point release both
/// partial reservations, even with all quotas disabled.
#[test]
fn suspended_requests() {
    for policy in [Policy::default(), Policy::permissive()] {
        for service in [Service::Slots, Service::Bytes] {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut buffers = Buffers::new();
            let shape = Buffer::new(4, None).unwrap();
            let mut cx = Context::from_waker(Waker::noop());
            *host.action.lock().unwrap() = Some((service, Action::Wait));
            {
                let mut task = pin!(buffers.prepare(&host, &mut budget, shape));
                assert!(task.as_mut().poll(&mut cx).is_pending());
            }
            host.check(&budget, 0);
            {
                let mut task = pin!(buffers.prepare(&host, &mut budget, shape));
                assert!(task.as_mut().poll(&mut cx).is_pending());
                *host.cancel_after.lock().unwrap() = Some(0);
                assert!(matches!(
                    task.poll(&mut cx),
                    Poll::Ready(Err(Fault::Cancelled))
                ));
            }
            host.check(&budget, 0);
            assert_eq!(buffers.get(BufferId::new(0)), Err(Fault::InvalidState));
        }
    }
}

/// Cancellation partway through table relocation returns every non-Copy
/// host allocation to its original slot without publishing the new ID.
#[test]
fn interrupted_relocation() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut buffers = Buffers::new();
    let shape = Buffer::new(1, None).unwrap();
    for index in 0..8_u8 {
        let entry = finish(buffers.prepare(&host, &mut budget, shape)).unwrap();
        let id = entry
            .initialize(|_, data, _| {
                data.fill(index);
                Ok::<(), Fault<Refused>>(())
            })
            .unwrap()
            .commit()
            .unwrap();
        assert_eq!(id.index(), u32::from(index));
    }
    let prepared = finish(buffers.prepare(&host, &mut budget, shape)).unwrap();
    *host.cancel_after.lock().unwrap() = Some(5);
    assert_eq!(
        prepared.commit_transfer(BufferId::new(2), Transfer::Fixed),
        Err(Fault::Cancelled)
    );
    host.check(&budget, 8 * (SLOT + 1));
    for index in 0..8_u8 {
        assert_eq!(
            buffers.get(BufferId::new(u32::from(index))).unwrap().1,
            [index]
        );
    }
    assert_eq!(buffers.get(BufferId::new(8)), Err(Fault::InvalidState));
}

/// Peak reservation includes the old storage and both replacement
/// allocations. Memory and fuel have inclusive boundaries.
#[test]
fn reservation_limits() {
    let shape = Buffer::new(1, None).unwrap();
    for (resource, needed) in [(Resource::MemoryBytes, 3 * SLOT + 2), (Resource::Fuel, 5)] {
        for limit in [0, needed - 1, needed] {
            let mut policy = Policy::permissive();
            policy.set(resource, Limit::Finite(limit));
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut buffers = Buffers::new();
            let mut count = 0;
            for _ in 0..2 {
                let result =
                    finish(buffers.prepare(&host, &mut budget, shape)).and_then(Prepared::commit);
                if let Err(error) = result {
                    assert_eq!(error, Fault::Exhausted(resource));
                    break;
                }
                count += 1;
            }
            assert_eq!(count == 2, limit == needed);
            host.check(&budget, count * (SLOT + 1));
        }
    }
}

/// At each possible cancellation point of a multi-chunk transfer, preserve
/// all aliases and live charges or publish the complete transfer exactly once.
#[test]
fn cancellation_at_every_transfer_boundary() {
    const OLD: usize = 2049;
    const NEW: usize = 4097;
    let source = BufferId::new(1);
    let shape = Buffer::new(OLD, Some(NEW)).unwrap();
    let target = shape.transferred(Some(NEW), Transfer::Preserve).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        // Three occupied slots leave a vacancy. Four require table relocation.
        for count in [3_u8, 4] {
            let mut succeeded = false;
            for checkpoint in 0..64 {
                let host = TestHost::default();
                let mut budget = Budget::new(&policy);
                let mut buffers = Buffers::new();
                for i in 0..count {
                    let id = finish(buffers.prepare(&host, &mut budget, shape))
                        .unwrap()
                        .commit()
                        .unwrap();
                    buffers.get_mut(id).unwrap().1.fill(i);
                }
                let before = 4 * SLOT + usize::from(count) * OLD;
                host.check(&budget, before);
                let expected_id = BufferId::new(u32::from(count));
                *host.cancel_after.lock().unwrap() = Some(checkpoint);
                let operation = finish(buffers.prepare(&host, &mut budget, target))
                    .and_then(|staged| staged.commit_transfer(source, Transfer::Preserve));
                *host.cancel_after.lock().unwrap() = None;
                match operation {
                    Err(error) => {
                        assert_eq!(error, Fault::Cancelled);
                        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
                        assert_eq!(buffers.get(expected_id), Err(Fault::InvalidState));
                        host.check(&budget, before);
                    }
                    Ok(id) => {
                        assert_eq!(id, expected_id);
                        let (new, data) = buffers.get(id).unwrap();
                        assert_eq!(new, target);
                        assert_eq!(data.len(), NEW);
                        assert!(data[..OLD].iter().all(|&b| b == 1));
                        assert!(data[OLD..].iter().all(|&b| b == 0));
                        assert_eq!(
                            buffers.get(source).unwrap(),
                            (shape.detached().unwrap(), &[][..])
                        );
                        let growth = if count == 4 { 4 * SLOT } else { 0 };
                        host.check(&budget, before + NEW - OLD + growth);
                        succeeded = true;
                    }
                }
                for i in 0..count {
                    let id = BufferId::new(u32::from(i));
                    if id != source || !succeeded {
                        let (old, bytes) = buffers.get(id).unwrap();
                        assert_eq!(old, shape);
                        assert_eq!(bytes.len(), OLD);
                        assert!(bytes.iter().all(|&b| b == i));
                    }
                }
                drop(buffers);
                assert_eq!(host.live.load(Relaxed), 0);
                if succeeded {
                    println!(
                        "Transfer with {count} occupied slots passed {checkpoint} cancellation sites"
                    );
                    break;
                }
            }
            assert!(succeeded);
        }
    }
}

/// Larger resizes still poll during the copy. An interrupted copy drops
/// the replacement, preserves the live block and never refunds spent fuel.
#[test]
fn cancellation_during_resize() {
    const OLD: usize = 1023;
    let shape = Buffer::new(OLD, Some(4097)).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut last = 0;
        for size in [1024, 4097] {
            let next = shape.resized(size).unwrap();
            let mut completed = None;
            let mut charged = false;
            for cutoff in 0..64 {
                let host = TestHost::default();
                let mut budget = Budget::new(&policy);
                let mut store = Buffers::new();
                let id = finish(store.prepare(&host, &mut budget, shape))
                    .unwrap()
                    .commit()
                    .unwrap();
                store.get_mut(id).unwrap().1.fill(29);
                let spent = budget.used(Resource::Fuel);
                *host.cancel_after.lock().unwrap() = Some(cutoff);
                let result = finish(store.resize(&host, &mut budget, id, next));
                *host.cancel_after.lock().unwrap() = None;
                let (current, bytes) = store.get(id).unwrap();
                assert!(bytes[..OLD].iter().all(|b| *b == 29));
                host.check(&budget, SLOT + bytes.len());
                if result == Err(Fault::Cancelled) {
                    assert_eq!(current, shape);
                    assert_eq!(budget.check(&host), Err(Fault::Cancelled));
                    let fuel = budget.used(Resource::Fuel);
                    if fuel == spent {
                        assert!(!charged);
                    } else {
                        assert_eq!(fuel, spent + size);
                        charged = true;
                    }
                } else {
                    assert_eq!(result, Ok(Resized::Complete));
                    assert!(charged);
                    assert_eq!(current, next);
                    assert!(bytes[OLD..].iter().all(|b| *b == 0));
                    assert_eq!(budget.used(Resource::Fuel), spent + size);
                    completed = Some(cutoff);
                    break;
                }
            }
            let checkpoints = completed.unwrap();
            assert!(checkpoints > last);
            last = checkpoints;
        }
    }
}

/// Resuming a pending slot request and then a pending byte request must
/// preserve ownership, fuel charges and exclusive construction until commit.
#[test]
fn repeated_suspension() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            for policy in [Policy::default(), Policy::permissive()] {
                let host = TestHost::default();
                let mut budget = Budget::new(&policy);
                let mut buffers = Buffers::new();
                let shape = Buffer::new(3073, Some(4097)).unwrap();
                let mut cx = Context::from_waker(Waker::noop());
                let id = {
                    let mut task = pin!(buffers.prepare(&host, &mut budget, shape));
                    println!("Prepare future {} bytes", size_of_val(&*task));
                    assert!(size_of_val(&*task) <= 8192);
                    for (service, live) in [(Service::Slots, 0), (Service::Bytes, SLOT)] {
                        *host.action.lock().unwrap() = Some((service, Action::Wait));
                        for _ in 0..3 {
                            assert!(task.as_mut().poll(&mut cx).is_pending());
                            assert_eq!(host.live.load(Relaxed), live);
                        }
                    }
                    *host.action.lock().unwrap() = None;
                    let Poll::Ready(result) = task.poll(&mut cx) else {
                        panic!("still pending")
                    };
                    result.unwrap().commit().unwrap()
                };
                host.check(&budget, SLOT + 3073);
                assert_eq!(budget.used(Resource::Fuel), 1 + 3073);
                let task = buffers.resize(&host, &mut budget, id, shape.resized(4097).unwrap());
                println!("Resize future {} bytes", size_of_val(&task));
                assert!(size_of_val(&task) <= 8192);
                finish(task).unwrap();
                host.check(&budget, SLOT + 4097);
                assert_eq!(budget.used(Resource::Fuel), 1 + 3073 + 4097);
                assert!(buffers.get(id).unwrap().1.iter().all(|&b| b == 0));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Restore preserves temporarily invalid views, detached buffers, aliases,
/// growth charges and spent fuel. It never exports discarded data.
#[test]
fn snapshot_revives_shrunken_views() {
    let host = TestHost::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut buffers = Buffers::new();
    let ordinary = Buffer::new(8, Some(18)).unwrap();
    let fixed = Buffer::new(8, None).unwrap();
    let shared = Buffer::shared(3, Some(12)).unwrap();
    let array = TypedArray::new(ElementType::Uint32, ordinary, 4, Some(1)).unwrap();
    let tracking = DataView::new(ordinary, 3, None).unwrap();
    let detached = TypedArray::new(ElementType::BigInt64, fixed, 0, None).unwrap();
    let first = BufferId::new(0);
    let second = BufferId::new(1);
    for shape in [ordinary, fixed, shared] {
        let id = finish(buffers.prepare(&host, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        buffers.get_mut(id).unwrap().1.fill(0xee);
    }
    finish(buffers.resize(&host, &mut budget, first, ordinary.resized(2).unwrap())).unwrap();
    buffers.detach(&host, &mut budget, second).unwrap();
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
    buffers.write_snapshot(&host, &mut out).unwrap();
    array.write_snapshot(&mut out).unwrap();
    tracking.write_snapshot(&mut out).unwrap();
    detached.write_snapshot(&mut out).unwrap();
    let saved = out.finish().unwrap();
    assert_eq!(
        tape.0
            .iter()
            .filter(|&&item| item == Atom::U8(0xee))
            .count(),
        5
    );

    let other = TestHost::default();
    let (mut input, mut restored_budget) =
        Decoder::new(&other, &mut tape, &saved, &Policy::permissive(), 1).unwrap();
    let mut restored = finish(Buffers::read_snapshot(
        &other,
        &mut restored_budget,
        &mut input,
    ))
    .unwrap();
    assert_eq!(TypedArray::read_snapshot(&mut input).unwrap(), array);
    assert_eq!(DataView::read_snapshot(&mut input).unwrap(), tracking);
    assert_eq!(TypedArray::read_snapshot(&mut input).unwrap(), detached);
    input.finish().unwrap();
    assert_eq!(restored.count(), 3);
    assert!(array.valid_for(restored.get(first).unwrap().0));
    assert!(tracking.valid_for(restored.get(first).unwrap().0));
    assert!(detached.valid_for(restored.get(second).unwrap().0));
    assert!(!tracking.valid_for(fixed));
    assert!(!array.valid_for(shared));
    assert!(!array.valid_for(Buffer::new(3, Some(7)).unwrap()));
    for (provider, live, store) in [
        (&host, &mut budget, &mut buffers),
        (&other, &mut restored_budget, &mut restored),
    ] {
        let shape = store.get(first).unwrap().0;
        assert_eq!(array.index(shape, 0), None);
        finish(store.resize(provider, live, first, ordinary)).unwrap();
        let (shape, bytes) = store.get_mut(first).unwrap();
        bytes[array.index(shape, 0).unwrap()].fill(1);
        assert_eq!(&bytes[tracking.bounds(shape).unwrap()], [0, 1, 1, 1, 1]);
        let new = finish(store.prepare(provider, live, ordinary))
            .unwrap()
            .commit()
            .unwrap();
        assert_eq!(new.index(), 3);
        provider.check(live, 4 * SLOT + 8 + 3 + 8);
    }
    assert_eq!(restored_budget.policy(), budget.policy());
    assert_eq!(
        restored_budget.used(Resource::Fuel),
        budget.used(Resource::Fuel)
    );
    for i in 0..4 {
        assert_eq!(
            buffers.get(BufferId::new(i)),
            restored.get(BufferId::new(i))
        );
    }
}

/// Invalid tags, impossible lengths and incomplete buffers abort restore,
/// releasing even bytes belonging to earlier well-formed records.
#[test]
fn malformed_snapshot_unwinds_every_block() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut buffers = Buffers::new();
    for _ in 0..2 {
        finish(buffers.prepare(&host, &mut budget, Buffer::new(2, Some(4)).unwrap()))
            .unwrap()
            .commit()
            .unwrap();
    }
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
    buffers.write_snapshot(&host, &mut out).unwrap();
    let saved = out.finish().unwrap();
    let other = TestHost::default();
    for (field, corrupt) in [
        (1, Atom::U64(u64::MAX)),
        (1, Atom::U64(1000)),
        (8, Atom::U8(3)), // immutable with a maximum
        (8, Atom::U8(4)), // unknown kind
        (9, Atom::U64(3)),
        (9, Atom::U64(u64::MAX)),
        (10, Atom::U8(2)),
        (11, Atom::U64(1)),
        (11, Atom::U64(u64::MAX)),
        (13, Atom::U16(1)),
    ] {
        let mut data = tape.clone();
        data.0[field] = corrupt;
        let (mut input, mut live) = Decoder::new(&other, &mut data, &saved, &policy, 1).unwrap();
        let expected = match (field, corrupt) {
            (1, Atom::U64(1000)) | (9, Atom::U64(3)) | (13, _) => SnapshotError::Incomplete,
            (10, _) => SnapshotError::Record(SnapshotRecordError::Flag),
            _ => SnapshotError::Invalid,
        };
        assert_eq!(
            finish(Buffers::read_snapshot(&other, &mut live, &mut input)).err(),
            Some(expected),
            "field {field} replaced with {corrupt:?}"
        );
        other.check(&live, 0);
        assert_eq!(live.used(Resource::Fuel), budget.used(Resource::Fuel));
    }
    let mut stricter = policy;
    stricter.set(Resource::MemoryBytes, Limit::Finite(2 * SLOT + 3));
    let (mut input, mut live) = Decoder::new(&other, &mut tape, &saved, &stricter, 1).unwrap();
    assert!(matches!(
        finish(Buffers::read_snapshot(&other, &mut live, &mut input)),
        Err(SnapshotError::Fault(Fault::Exhausted(
            Resource::MemoryBytes
        )))
    ));
    other.check(&live, 0);
}

/// Unknown element kinds, reversed extents and unaligned fixed views
/// never become descriptors, even under a permissive policy.
#[test]
fn malformed_view() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let budget = Budget::new(&policy);
    let buffer = Buffer::new(16, None).unwrap();
    let array = TypedArray::new(ElementType::Float64, buffer, 8, Some(1)).unwrap();
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
    array.write_snapshot(&mut out).unwrap();
    let saved = out.finish().unwrap();
    for (field, corrupt) in [
        (1, Atom::U8(255)),
        (2, Atom::U64(7)),
        (2, Atom::U64(u64::MAX)),
        (3, Atom::U8(2)),
        (4, Atom::U64(0)),
        (4, Atom::U64(9)),
        (4, Atom::U64(u64::MAX)),
    ] {
        let mut data = tape.clone();
        data.0[field] = corrupt;
        let (mut input, _) = Decoder::new(&host, &mut data, &saved, &policy, 1).unwrap();
        let expected = if field == 3 {
            SnapshotError::Record(SnapshotRecordError::Flag)
        } else {
            SnapshotError::Invalid
        };
        assert_eq!(TypedArray::read_snapshot(&mut input), Err(expected));
    }
}

/// Each host request during restore is independently cancellable and
/// fallible. A failure never leaves charges for previously restored blocks.
#[test]
fn restore_host_failures() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut buffers = Buffers::new();
        for n in [1, 2] {
            let shape = Buffer::new(n, None).unwrap();
            finish(buffers.prepare(&host, &mut budget, shape))
                .unwrap()
                .commit()
                .unwrap();
        }
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
        buffers.write_snapshot(&host, &mut out).unwrap();
        let saved = out.finish().unwrap();
        for (service, count) in [
            (Service::Slots, 2),
            (Service::Bytes, 1),
            (Service::Bytes, 2),
        ] {
            for action in [Action::Reject, Action::Short, Action::Long, Action::Wait] {
                let other = TestHost::default();
                let mut data = tape.clone();
                let (mut input, mut live) =
                    Decoder::new(&other, &mut data, &saved, &policy, 1).unwrap();
                *other.action.lock().unwrap() = Some((service, action));
                *other.target_count.lock().unwrap() = Some(count);
                {
                    let mut task = pin!(Buffers::read_snapshot(&other, &mut live, &mut input));
                    let mut cx = Context::from_waker(Waker::noop());
                    let expected = match action {
                        Action::Reject => Fault::Host(Refused),
                        Action::Short | Action::Long => Fault::Capacity,
                        Action::Wait => {
                            assert!(task.as_mut().poll(&mut cx).is_pending());
                            *other.cancel_after.lock().unwrap() = Some(0);
                            Fault::Cancelled
                        }
                    };
                    let Poll::Ready(Err(failure)) = task.poll(&mut cx) else {
                        panic!("expected refused restore");
                    };
                    assert_eq!(failure, SnapshotError::Fault(expected));
                }
                other.check(&live, 0);
                assert_eq!(live.used(Resource::Fuel), budget.used(Resource::Fuel));
            }
        }
    }
}

/// A large remaining payload cannot justify forged allocation sizes,
/// even when the destination policy disables all optional quotas.
#[test]
fn forged_capacities_are_rejected_before_reservation() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut buffers = Buffers::new();
    finish(buffers.prepare(&host, &mut budget, Buffer::new(1, None).unwrap()))
        .unwrap()
        .commit()
        .unwrap();
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
    buffers.write_snapshot(&host, &mut out).unwrap();
    out.u64(0).unwrap();
    out.u64(0).unwrap();
    let saved = out.finish().unwrap();
    for (service, field) in [(Service::Slots, 1), (Service::Bytes, 3)] {
        let other = TestHost::default();
        *other.action.lock().unwrap() = Some((service, Action::Reject));
        let mut data = tape.clone();
        data.0[field] = Atom::U64(2);
        let (mut input, mut live) = Decoder::new(&other, &mut data, &saved, &policy, 1).unwrap();
        assert!(matches!(
            finish(Buffers::read_snapshot(&other, &mut live, &mut input)),
            Err(SnapshotError::Record(SnapshotRecordError::Usage(
                Resource::MemoryBytes
            )))
        ));
        other.check(&live, 0);
    }
}

/// A bulk write reads old bytes on overlap. Cancellation, invalid capacity
/// and a dropped storage request leave every alias and charge unchanged.
#[test]
fn staged_writes() {
    for policy in [Policy::default(), Policy::permissive()] {
        for cutoff in 0..45 {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut store = Buffers::new();
            let shape = Buffer::shared(4, Some(8)).unwrap();
            let id = finish(store.prepare(&host, &mut budget, shape))
                .unwrap()
                .commit()
                .unwrap();
            store.get_mut(id).unwrap().1.copy_from_slice(&[1, 2, 3, 4]);
            let write = |store: &Buffers<TestHost>, dest: &mut [u8], budget: &mut Budget| {
                assert_eq!(budget.used(Resource::MemoryBytes), SLOT + 8);
                let raw = store.get(id)?.1;
                for (i, byte) in raw.iter().take(3).enumerate() {
                    budget.charge(&host, Resource::Fuel, 1)?;
                    dest[i + 1] = *byte;
                }
                Ok(())
            };
            for action in [Action::Reject, Action::Short, Action::Long, Action::Wait] {
                *host.action.lock().unwrap() = Some((Service::Bytes, action));
                {
                    let mut f = pin!(store.update(&host, &mut budget, id, write));
                    let result = f.as_mut().poll(&mut Context::from_waker(Waker::noop()));
                    match action {
                        Action::Reject => {
                            assert!(matches!(result, Poll::Ready(Err(Fault::Host(Refused)))))
                        }
                        Action::Short | Action::Long => {
                            assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))))
                        }
                        Action::Wait => assert!(result.is_pending()),
                    }
                }
                host.check(&budget, SLOT + 4);
                assert_eq!(store.get(id).unwrap().1, [1, 2, 3, 4]);
            }
            *host.action.lock().unwrap() = None;
            *host.cancel_after.lock().unwrap() = Some(cutoff);
            let result = finish(store.update(&host, &mut budget, id, write));
            let expected = match result {
                Ok(()) => [1, 1, 2, 3],
                Err(Fault::Cancelled) => [1, 2, 3, 4],
                other => panic!("{other:?}"),
            };
            if cutoff == 44 {
                assert_eq!(expected, [1, 1, 2, 3]);
            }
            host.check(&budget, SLOT + 4);
            assert_eq!(store.get(id).unwrap(), (shape, &expected[..]));
        }
    }
}

/// A saved span cannot read or write a partial element after shrinkage.
/// Retrying after growth uses the surviving low byte and a zeroed high byte.
#[test]
fn saved_spans_follow_the_current_extent() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut store = Buffers::new();
        let shape = Buffer::new(9, Some(12)).unwrap();
        let id = finish(store.prepare(&host, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        let bytes = [1, 2, 3, 4, 5, 6, 7, 8, 9];
        store.get_mut(id).unwrap().1.copy_from_slice(&bytes);
        let view = TypedArray::new(ElementType::Uint16, shape, 2, None).unwrap();
        let span = |i| Span::elements::<Refused>(id, view, shape, i, 1);
        let head = span(0).unwrap();
        let tail = span(2).unwrap();
        assert!(matches!(span(3), Err(Fault::InvalidState)));
        assert!(matches!(span(usize::MAX), Err(Fault::Overflow)));

        finish(store.resize(&host, &mut budget, id, shape.resized(7).unwrap())).unwrap();
        *host.action.lock().unwrap() = Some((Service::Bytes, Action::Reject));
        for (dest, source) in [(head, tail), (tail, head)] {
            assert_eq!(
                finish(dest.copy_from(&host, &mut budget, &mut store, source, Overlap::Within)),
                Err(Fault::InvalidState)
            );
            assert_eq!(store.get(id).unwrap().1, &bytes[..7]);
            host.check(&budget, SLOT + 7);
        }
        *host.action.lock().unwrap() = None;
        finish(store.resize(&host, &mut budget, id, shape)).unwrap();
        finish(head.copy_from(&host, &mut budget, &mut store, tail, Overlap::Within)).unwrap();
        assert_eq!(store.get(id).unwrap().1, [1, 2, 7, 0, 5, 6, 7, 0, 0]);
        host.check(&budget, SLOT + 9);
        store.detach(&host, &mut budget, id).unwrap();
        assert_eq!(
            finish(tail.copy_from(&host, &mut budget, &mut store, head, Overlap::Within)),
            Err(Fault::InvalidState)
        );
        host.check(&budget, SLOT);
    }
}

/// copyWithin requires the same backing block and element kind. Other
/// transfers may convert while preserving element count and numeric domain.
#[test]
fn span_copy_rejects_incompatible_views() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut store = Buffers::new();
        let shape = Buffer::new(8, None).unwrap();
        let mut block = || {
            finish(store.prepare(&host, &mut budget, shape))
                .unwrap()
                .commit()
                .unwrap()
        };
        let a = block();
        let b = block();
        let bytes = [255, 2, 3, 4, 5, 6, 7, 8];
        store.get_mut(a).unwrap().1.copy_from_slice(&bytes);
        let single = |id, element| {
            let view = TypedArray::new(element, shape, 0, None).unwrap();
            Span::elements::<Refused>(id, view, shape, 0, 1).unwrap()
        };
        let target = single(a, ElementType::Uint16);
        let signed = single(a, ElementType::Int8);
        *host.action.lock().unwrap() = Some((Service::Bytes, Action::Reject));
        for (source, overlap) in [
            (single(b, ElementType::Uint16), Overlap::Within),
            (signed, Overlap::Within),
            (single(a, ElementType::BigInt64), Overlap::Clone),
            (Span::bytes::<Refused>(a, 0, 2).unwrap(), Overlap::Forward),
        ] {
            assert_eq!(
                finish(target.copy_from(&host, &mut budget, &mut store, source, overlap)),
                Err(Fault::InvalidState)
            );
            assert_eq!(store.get(a).unwrap().1, bytes);
            assert_eq!(store.get(b).unwrap().1, [0; 8]);
            host.check(&budget, 2 * SLOT + 16);
        }
        *host.action.lock().unwrap() = None;
        finish(target.copy_from(&host, &mut budget, &mut store, signed, Overlap::Clone)).unwrap();
        assert_eq!(store.get(a).unwrap().1, [255, 255, 3, 4, 5, 6, 7, 8]);
        assert_eq!(store.get(b).unwrap().1, [0; 8]);
        host.check(&budget, 2 * SLOT + 16);
    }
}

/// Only indices in the subview reach the converter. A fault in the last
/// conversion must discard the earlier staged edit.
#[test]
fn span_edit_is_limited_to_its_subview() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut store = Buffers::new();
        let shape = Buffer::new(4, None).unwrap();
        let id = finish(store.prepare(&host, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        store.get_mut(id).unwrap().1.copy_from_slice(&[1, 2, 3, 4]);
        let span = Span::bytes::<Refused>(id, 1, 2).unwrap();
        let result = finish(span.assign(&host, &mut budget, &mut store, |meter, index| {
            host.check(meter, SLOT + 8);
            match index {
                0 => Ok(Ok::<_, ()>(Numeric::Number(42.0))),
                1 => Err(Fault::InvalidState),
                _ => unreachable!(),
            }
        }));
        assert_eq!(result, Err(Fault::InvalidState));
        assert_eq!(store.get(id).unwrap().1, [1, 2, 3, 4]);
        host.check(&budget, SLOT + 4);
        finish(span.replace(&host, &mut budget, &mut store, |bytes, _| {
            assert_eq!(bytes, [2, 3]);
            bytes.reverse();
            Ok(())
        }))
        .unwrap();
        assert_eq!(store.get(id).unwrap().1, [1, 3, 2, 4]);
        host.check(&budget, SLOT + 4);
    }
}

/// A one-unit shortfall in peak memory or in the last staged write
/// aborts the whole update while preserving identity and live charges.
#[test]
fn bulk_update_quotas() {
    let shape = Buffer::new(4, Some(8)).unwrap();
    for base in [Policy::default(), Policy::permissive()] {
        for (resource, required) in [(Resource::MemoryBytes, SLOT + 8), (Resource::Fuel, 13)] {
            for limit in [required - 1, required] {
                let host = TestHost::default();
                let mut policy = base.clone();
                policy.set(resource, Limit::Finite(limit));
                let mut budget = Budget::new(&policy);
                let mut store = Buffers::new();
                let id = finish(store.prepare(&host, &mut budget, shape))
                    .unwrap()
                    .commit()
                    .unwrap();
                let result = finish(store.update(&host, &mut budget, id, |_, bytes, budget| {
                    for byte in bytes {
                        budget.charge(&host, Resource::Fuel, 1)?;
                        *byte = 1;
                    }
                    Ok(())
                }));
                if limit < required {
                    assert_eq!(result, Err(Fault::Exhausted(resource)));
                    assert_eq!(store.get(id).unwrap(), (shape, &[0; 4][..]));
                } else {
                    result.unwrap();
                    assert_eq!(store.get(id).unwrap(), (shape, &[1; 4][..]));
                }
                host.check(&budget, SLOT + 4);
            }
        }
    }
}

/// Transfer seals a fixed copy after zeroing the tail. Neither a live
/// nor a restored block exposes writable bytes, even via a bulk edit.
#[test]
fn immutable_storage_survives_restore() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut buffers = Buffers::new();
        let source = Buffer::new(2, Some(3)).unwrap();
        let old = finish(buffers.prepare(&host, &mut budget, source))
            .unwrap()
            .commit()
            .unwrap();
        buffers.get_mut(old).unwrap().1.copy_from_slice(&[9, 8]);
        let shape = source.transferred(Some(4), Transfer::Immutable).unwrap();
        assert_eq!(shape, Buffer::immutable(4).unwrap());
        assert!(shape.is_immutable() && shape.is_fixed_length() && !shape.is_shared());
        let id = finish(buffers.prepare(&host, &mut budget, shape))
            .unwrap()
            .commit_transfer(old, Transfer::Immutable)
            .unwrap();
        assert!(buffers.get(old).unwrap().0.is_detached());
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
        buffers.write_snapshot(&host, &mut out).unwrap();
        let saved = out.finish().unwrap();
        let other = TestHost::default();
        let (mut input, mut live) = Decoder::new(&other, &mut tape, &saved, &policy, 1).unwrap();
        let mut restored = finish(Buffers::read_snapshot(&other, &mut live, &mut input)).unwrap();
        input.finish().unwrap();
        for (provider, meter, store) in [
            (&host, &mut budget, &mut buffers),
            (&other, &mut live, &mut restored),
        ] {
            assert_eq!(store.get_mut(id), Err(Fault::InvalidState));
            assert_eq!(store.detach(provider, meter, id), Err(Fault::InvalidState));
            assert_eq!(
                finish(store.resize(provider, meter, id, source)),
                Err(Fault::InvalidState)
            );
            let update = store.update(
                provider,
                meter,
                id,
                |_, _, _| -> Result<(), Fault<Refused>> { panic!("immutable destination") },
            );
            assert_eq!(finish(update), Err(Fault::InvalidState));
            for mode in [Transfer::Fixed, Transfer::Preserve, Transfer::Immutable] {
                let staged = finish(store.prepare(provider, meter, shape)).unwrap();
                assert_eq!(staged.commit_transfer(id, mode), Err(Fault::InvalidState));
                assert_eq!(store.count(), 2);
            }
            assert_eq!(store.get(id).unwrap().0, shape);
            assert_eq!(store.get(id).unwrap().1, [9, 8, 0, 0]);
            provider.check(meter, 2 * SLOT + 4);
        }
    }
}

/// Losing even a spare table slot rejects all reads and writes. A failed
/// transfer retains its source, releases staging and can be retried.
#[test]
fn later_slot_capacity() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut buffers = Buffers::new();
        let shape = Buffer::new(1, None).unwrap();
        for _ in 0..3 {
            finish(buffers.prepare(&host, &mut budget, shape))
                .unwrap()
                .commit()
                .unwrap();
        }
        let id = BufferId::new(0);
        buffers.get_mut(id).unwrap().1[0] = 17;
        host.shorten.store(true, Relaxed);
        assert_eq!(buffers.get(id), Err(Fault::Capacity));
        assert_eq!(buffers.get_mut(id), Err(Fault::Capacity));
        assert_eq!(buffers.detach(&host, &mut budget, id), Err(Fault::Capacity));
        let staged = finish(buffers.prepare(&host, &mut budget, shape)).unwrap();
        assert_eq!(
            staged.commit_transfer(id, Transfer::Fixed),
            Err(Fault::Capacity)
        );
        host.check(&budget, 4 * SLOT + 3);
        host.shorten.store(false, Relaxed);
        assert_eq!(buffers.get(id).unwrap().1, [17]);
        let staged = finish(buffers.prepare(&host, &mut budget, shape)).unwrap();
        let new = staged.commit_transfer(id, Transfer::Fixed).unwrap();
        assert_eq!(buffers.get(new).unwrap().1, [17]);
        assert!(buffers.get(id).unwrap().0.is_detached());
        host.check(&budget, 4 * SLOT + 3);
    }
}

/// The same charge applies before and after growth. A recorded extent
/// must describe a shared block and fit the queue's notification count.
#[test]
fn shared_extent_without_a_grant() {
    let bytes = SharedMemory::bytes::<Infallible>;
    let header = size_of::<SharedMemory<'_>>();
    let empty = Buffer::shared(0, None).unwrap();
    assert_eq!(bytes(empty, None), Ok(header));
    let growable = Buffer::shared(0, Some(9)).unwrap();
    for shape in [
        growable,
        growable.grown(9).unwrap(),
        Buffer::shared(9, None).unwrap(),
    ] {
        assert_eq!(bytes(shape, None), Ok(header + 16));
    }
    let ordinary = Buffer::new(0, None).unwrap();
    assert_eq!(bytes(ordinary, None), Err(Fault::InvalidState));
    let maximum = usize::try_from(u32::MAX).unwrap();
    let base = bytes(empty, Some(0)).unwrap();
    let stride = bytes(empty, Some(1)).unwrap() - base;
    assert_eq!(bytes(empty, Some(maximum)), Ok(base + maximum * stride));
    assert_eq!(bytes(empty, Some(maximum + 1)), Err(Fault::Overflow));
}

/// Fixed aliases retain their own length and a single charged allocation
/// through repeated growth, bulk writes, restore and further growth.
#[test]
fn local_shared_growth() {
    let host = TestHost::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut buffers = Buffers::new();
    let mut last = None;
    for len in 1..=3 {
        let shape = Buffer::shared(len, None).unwrap();
        let id = finish(buffers.prepare(&host, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        buffers
            .bind_local_shared(&mut budget, last.map(SharedPrefix::Local), id)
            .unwrap();
        buffers.get_mut(id).unwrap().1[len - 1] = u8::try_from(len).unwrap();
        last = Some(id);
    }
    host.check(&budget, 4 * SLOT + 3);
    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
    buffers.write_snapshot(&host, &mut out).unwrap();
    let saved = out.finish().unwrap();

    let other = TestHost::default();
    // Reject a hidden or shrinking extent, self-reference and alias chains.
    for (field, corrupt) in [
        (6, Atom::U64(4)),
        (11, Atom::U64(0)),
        (14, Atom::U32(1)),
        (16, Atom::U64(2)),
        (19, Atom::U32(1)),
    ] {
        let mut data = tape.clone();
        data.0[field] = corrupt;
        let (mut input, mut live) = Decoder::new(&other, &mut data, &saved, &policy, 1).unwrap();
        assert!(matches!(
            finish(Buffers::read_snapshot(&other, &mut live, &mut input)),
            Err(SnapshotError::Invalid)
        ));
        other.check(&live, 0);
    }

    let (mut input, mut live) = Decoder::new(&other, &mut tape, &saved, &policy, 1).unwrap();
    let mut restored = finish(Buffers::read_snapshot(&other, &mut live, &mut input)).unwrap();
    input.finish().unwrap();
    let first = BufferId::new(0);
    let middle = BufferId::new(1);
    let last = last.unwrap();
    for (provider, credit, store) in [
        (&host, &mut budget, &mut buffers),
        (&other, &mut live, &mut restored),
    ] {
        assert_eq!(store.get(last).unwrap().1, [1, 2, 3]);
        assert!(store.same_block(provider, first, last).unwrap());
        assert!(store.same_block(provider, middle, last).unwrap());
        for id in [first, middle, last] {
            assert!(matches!(
                finish(store.bind(provider, credit, id, jillclimb_buffers::SharedId::new(0))),
                Err(jillclimb_buffers::BindError::AlreadyBound)
            ));
        }
        finish(store.update(provider, credit, middle, |_, prefix, _| {
            prefix.copy_from_slice(&[7, 8]);
            Ok(())
        }))
        .unwrap();
        assert_eq!(store.get(first).unwrap().1, [7]);
        assert_eq!(store.get(last).unwrap().1, [7, 8, 3]);
        let next = finish(store.prepare(provider, credit, Buffer::shared(4, None).unwrap()))
            .unwrap()
            .commit()
            .unwrap();
        assert!(
            store
                .bind_local_shared(credit, Some(SharedPrefix::Local(middle)), next)
                .is_err()
        );
        store
            .bind_local_shared(credit, Some(SharedPrefix::Local(last)), next)
            .unwrap();
        assert_eq!(store.get(next).unwrap().1, [7, 8, 3, 0]);
        // Different wrapper IDs share staged writes during a forward
        // slice. A shorter destination still reads the original suffix.
        let span = |id, start, count| Span::bytes::<Refused>(id, start, count).unwrap();
        let src = span(last, 0, 2);
        let dst = span(next, 1, 2);
        finish(dst.copy_from(provider, credit, store, src, Overlap::Clone)).unwrap();
        assert_eq!(store.get(next).unwrap().1, [7, 7, 8, 0]);
        store.get_mut(next).unwrap().1[1] = 8;
        finish(dst.copy_from(provider, credit, store, src, Overlap::Forward)).unwrap();
        assert_eq!(store.get(next).unwrap().1, [7, 7, 7, 0]);
        finish(span(middle, 0, 2).copy_from(
            provider,
            credit,
            store,
            span(next, 2, 2),
            Overlap::Forward,
        ))
        .unwrap();
        assert_eq!(store.get(next).unwrap().1, [7, 0, 7, 0]);
        provider.check(credit, 4 * SLOT + 4);
    }
}

/// The generic alias service cannot redirect a memory-owned fixed buffer.
#[test]
fn bound_alias_requires_its_owner() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut buffers = Buffers::new();
    let shape = Buffer::shared(1, None).unwrap();
    let first = finish(buffers.prepare(&host, &mut budget, shape))
        .unwrap()
        .commit()
        .unwrap();
    let next = finish(buffers.prepare(&host, &mut budget, shape))
        .unwrap()
        .commit()
        .unwrap();
    buffers.bind_local_shared(&mut budget, None, first).unwrap();
    buffers
        .sync(
            first,
            true,
            jillclimb_buffers::MemoryId(0),
            jillclimb_buffers::MirrorTransfer::Initialize(&[42]),
        )
        .unwrap();
    for previous in [
        SharedPrefix::Local(first),
        SharedPrefix::Mirror(first, jillclimb_buffers::MemoryId(1)),
    ] {
        assert_eq!(
            buffers.bind_local_shared(&mut budget, Some(previous), next),
            Err(Fault::InvalidState)
        );
    }
    assert_eq!(buffers.get(first).unwrap().1, [42]);
    assert_eq!(buffers.get(next).unwrap().1, [0]);
}
