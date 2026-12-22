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

use jillclimb_binary::{ElementType, Input, Numeric};
use jillclimb_buffer_span::{Overlap, Span, Within};
use jillclimb_buffers::{BufferHost, BufferSlot, Buffers, Prepared, Resized, SharedMemory};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_snapshot::{
    Atom, Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer,
};
use jillclimb_typed_array::{Buffer, DataView, Transfer, TypedArray};

const SLOT: usize = size_of::<BufferSlot<Storage<u8>>>();

#[derive(Default)]
struct TestHost {
    live: Arc<AtomicUsize>,
    panic_on_drop: Arc<AtomicBool>,
    action: Mutex<Option<(Service, Action)>>,
    grant_fuel: AtomicBool,
    unwind: AtomicBool,
    asked: AtomicBool,
    target_count: Mutex<Option<usize>>,
    shorten: Arc<AtomicBool>,
    shorten_bytes: Arc<AtomicBool>,
    swap_slots: Arc<AtomicUsize>,
    exchanged: Arc<Mutex<Option<BufferSlot<Storage<u8>>>>>,
    cancel_after: Arc<Mutex<Option<usize>>>,
    cancel_on_write: Arc<AtomicBool>,
    pulse: Arc<Mutex<Option<(Service, Loan)>>>,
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
            service,
            pulse: Arc::clone(&self.pulse),
            data,
            exchanged: None,
            cancel_after: Arc::clone(&self.cancel_after),
            cancel_on_write: Arc::clone(&self.cancel_on_write),
            swap_slots: (service == Service::Slots).then(|| Arc::clone(&self.swap_slots)),
            shorten: Arc::clone(match service {
                Service::Slots => &self.shorten,
                Service::Bytes => &self.shorten_bytes,
            }),
            live: Arc::clone(&self.live),
            panic_on_drop: Arc::clone(&self.panic_on_drop),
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
                if self.unwind.load(Relaxed) {
                    drop(cancel_after);
                    panic!("interrupted poll");
                }
                return true;
            }
            *cancel_after = Some(count - 1);
        }
        false
    }

    async fn refill(
        &self,
        request: jillclimb_policy::Request,
    ) -> Result<std::num::NonZeroUsize, jillclimb_policy::PumpError> {
        poll_fn(|_| {
            if request.resource() == Resource::Fuel && self.grant_fuel.load(Relaxed) {
                Poll::Ready(Ok(request.minimum()))
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

impl BufferHost for TestHost {
    type BufferBytes = Storage<u8>;
    type BufferSlots = Storage<BufferSlot<Self::BufferBytes>>;

    fn authorize_shared(
        &self,
        _: jillclimb_buffers::SharedToken,
    ) -> Result<Option<jillclimb_buffers::SharedId>, Refused> {
        self.asked.store(true, Relaxed);
        Ok(None)
    }

    async fn buffer_slots(&self, count: usize) -> Result<Self::BufferSlots, Refused> {
        let mut slots = self
            .request(Service::Slots, count, BufferSlot::default)
            .await?;
        slots.exchanged = Some(Arc::clone(&self.exchanged));
        Ok(slots)
    }

    async fn buffer_bytes(&self, count: usize) -> Result<Self::BufferBytes, Refused> {
        self.request(Service::Bytes, count, || 0xa5).await
    }
}

struct Storage<T> {
    service: Service,
    data: Vec<T>,
    cancel_after: Arc<Mutex<Option<usize>>>,
    cancel_on_write: Arc<AtomicBool>,
    pulse: Arc<Mutex<Option<(Service, Loan)>>>,
    swap_slots: Option<Arc<AtomicUsize>>,
    exchanged: Option<Arc<Mutex<Option<T>>>>,
    shorten: Arc<AtomicBool>,
    live: Arc<AtomicUsize>,
    panic_on_drop: Arc<AtomicBool>,
}

impl<T> Storage<T> {
    fn on_loan(&self, view: Loan) {
        if let Some(target) = *self.pulse.lock().unwrap() {
            *self.cancel_after.lock().unwrap() = (target == (self.service, view)).then_some(0);
        }
    }

    fn exposed(&self) -> usize {
        self.data.len() - usize::from(self.shorten.load(Relaxed))
    }
}

impl<T> AsRef<[T]> for Storage<T> {
    fn as_ref(&self) -> &[T] {
        self.on_loan(Loan::Read);
        &self.data[..self.exposed()]
    }
}

impl<T> AsMut<[T]> for Storage<T> {
    fn as_mut(&mut self) -> &mut [T] {
        self.on_loan(Loan::Write);
        if let Some(index) = &self.swap_slots {
            if self.cancel_on_write.swap(false, Relaxed) {
                *self.cancel_after.lock().unwrap() = Some(0);
            }
            let second = index.swap(0, Relaxed);
            if second != 0 {
                self.data.swap(second - 1, second);
            }
        }
        if let Some(exchanged) = &self.exchanged
            && let Some(slot) = &mut *exchanged.lock().unwrap()
        {
            std::mem::swap(slot, &mut self.data[0]);
        }
        let length = self.exposed();
        &mut self.data[..length]
    }
}

impl<T> Drop for Storage<T> {
    fn drop(&mut self) {
        self.live
            .fetch_sub(self.data.len() * size_of::<T>(), Relaxed);
        assert!(
            !self.panic_on_drop.swap(false, Relaxed),
            "retiring host storage"
        );
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Service {
    Slots,
    Bytes,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Loan {
    Read,
    Write,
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
    let (_, bytes) = buffers.get_mut(&host, &mut budget, id).unwrap();
    assert_eq!(bytes, [0; 4]);
    bytes.copy_from_slice(&[1, 2, 3, 4]);
    finish(buffers.resize(&host, &mut budget, id, shape.resized(2).unwrap())).unwrap();
    host.check(&budget, SLOT + 2);
    finish(buffers.resize(&host, &mut budget, id, shape)).unwrap();
    assert_eq!(buffers.get(id).unwrap().1, [1, 2, 0, 0]);
    let plan = buffers
        .transfer(&host, id, Some(9), Transfer::Fixed)
        .unwrap();
    let prepared = finish(plan.prepare(&mut budget)).unwrap();
    let new_id = prepared.commit().unwrap();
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
                buffers
                    .get_mut(&host, &mut budget, original)
                    .unwrap()
                    .1
                    .fill(42);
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
                assert!(buffers.id_at(1).is_none());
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
            assert!(buffers.id_at(0).is_none());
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
    let plan = buffers
        .transfer(&host, buffers.id_at(2).unwrap(), None, Transfer::Fixed)
        .unwrap();
    let prepared = finish(plan.prepare(&mut budget)).unwrap();
    *host.cancel_after.lock().unwrap() = Some(5);
    assert_eq!(prepared.commit(), Err(Fault::Cancelled));
    host.check(&budget, 8 * (SLOT + 1));
    for index in 0..8_u8 {
        assert_eq!(
            buffers
                .get(buffers.id_at(u32::from(index)).unwrap())
                .unwrap()
                .1,
            [index]
        );
    }
    assert!(buffers.id_at(8).is_none());
}

/// A host unwind after the first relocation poll preserves both source
/// allocations, their live charge, and the next identity for retry.
#[test]
fn unwound_relocation() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut buffers = Buffers::new();
    let shape = Buffer::new(1, None).unwrap();
    for index in 0..2_u8 {
        let id = finish(buffers.prepare(&host, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        buffers.get_mut(&host, &mut budget, id).unwrap().1[0] = index;
    }
    let prepared = finish(buffers.prepare(&host, &mut budget, shape)).unwrap();
    host.unwind.store(true, Relaxed);
    *host.cancel_after.lock().unwrap() = Some(1);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| prepared.commit())).unwrap_err();
    *host.cancel_after.lock().unwrap() = None;
    host.check(&budget, 2 * (SLOT + 1));
    for index in 0..2_u8 {
        assert_eq!(
            buffers
                .get(buffers.id_at(u32::from(index)).unwrap())
                .unwrap()
                .1,
            [index]
        );
    }
    let id = finish(buffers.prepare(&host, &mut budget, shape))
        .unwrap()
        .commit()
        .unwrap();
    assert_eq!(id.index(), 2);
    host.check(&budget, 4 * SLOT + 3);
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
                    buffers.get_mut(&host, &mut budget, id).unwrap().1.fill(i);
                }
                let before = 4 * SLOT + usize::from(count) * OLD;
                host.check(&budget, before);
                let source = buffers.id_at(1).unwrap();
                let expected = u32::from(count);
                *host.cancel_after.lock().unwrap() = Some(checkpoint);
                let plan = buffers
                    .transfer(&host, source, Some(NEW), Transfer::Preserve)
                    .unwrap();
                let operation = finish(plan.prepare(&mut budget))
                    .and_then(jillclimb_buffers::Publication::commit);
                *host.cancel_after.lock().unwrap() = None;
                match operation {
                    Err(error) => {
                        assert_eq!(error, Fault::Cancelled);
                        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
                        assert!(buffers.id_at(expected).is_none());
                        host.check(&budget, before);
                    }
                    Ok(id) => {
                        assert_eq!(id.index(), expected);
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
                    let id = buffers.id_at(u32::from(i)).unwrap();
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
                store.get_mut(&host, &mut budget, id).unwrap().1.fill(29);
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
    for shape in [ordinary, fixed, shared] {
        let id = finish(buffers.prepare(&host, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        buffers
            .get_mut(&host, &mut budget, id)
            .unwrap()
            .1
            .fill(0xee);
    }
    let first = buffers.id_at(0).unwrap();
    let second = buffers.id_at(1).unwrap();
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
        let (shape, bytes) = store.get_mut(provider, live, first).unwrap();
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
            buffers.get(buffers.id_at(i).unwrap()),
            restored.get(buffers.id_at(i).unwrap())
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
            store
                .get_mut(&host, &mut budget, id)
                .unwrap()
                .1
                .copy_from_slice(&[1, 2, 3, 4]);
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
        store
            .get_mut(&host, &mut budget, id)
            .unwrap()
            .1
            .copy_from_slice(&bytes);
        let view = TypedArray::new(ElementType::Uint16, shape, 2, None).unwrap();
        let span = |i| Span::elements::<Refused>(id, view, shape, i, 1);
        let head = Within::new::<Refused>(id, view, shape, 0, 2, 1).unwrap();
        let tail = Within::new::<Refused>(id, view, shape, 2, 0, 1).unwrap();
        assert!(matches!(span(3), Err(Fault::InvalidState)));
        assert!(matches!(span(usize::MAX), Err(Fault::Overflow)));

        finish(store.resize(&host, &mut budget, id, shape.resized(7).unwrap())).unwrap();
        *host.action.lock().unwrap() = Some((Service::Bytes, Action::Reject));
        for dest in [head, tail] {
            assert_eq!(
                finish(dest.copy(&host, &mut budget, &mut store)),
                Err(Fault::InvalidState)
            );
            assert_eq!(store.get(id).unwrap().1, &bytes[..7]);
            host.check(&budget, SLOT + 7);
        }
        *host.action.lock().unwrap() = None;
        finish(store.resize(&host, &mut budget, id, shape)).unwrap();
        finish(head.copy(&host, &mut budget, &mut store)).unwrap();
        assert_eq!(store.get(id).unwrap().1, [1, 2, 7, 0, 5, 6, 7, 0, 0]);
        host.check(&budget, SLOT + 9);
        store.detach(&host, &mut budget, id).unwrap();
        assert_eq!(
            finish(tail.copy(&host, &mut budget, &mut store)),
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
        store
            .get_mut(&host, &mut budget, a)
            .unwrap()
            .1
            .copy_from_slice(&bytes);
        let single = |id, element| {
            let view = TypedArray::new(element, shape, 0, None).unwrap();
            Span::elements::<Refused>(id, view, shape, 0, 1).unwrap()
        };
        let target = single(a, ElementType::Uint16);
        let signed = single(a, ElementType::Int8);
        *host.action.lock().unwrap() = Some((Service::Bytes, Action::Reject));
        for (source, overlap) in [
            (single(b, ElementType::BigUint64), Overlap::Forward),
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

/// Each staged subview element is charged to its owner. Foreign payers
/// cannot enter the edit, and failed conversions discard earlier local edits.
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
        store
            .get_mut(&host, &mut budget, id)
            .unwrap()
            .1
            .copy_from_slice(&[1, 2, 3, 4]);
        let span = Span::bytes::<Refused>(id, 1, 2).unwrap();
        let mut other = Budget::new(&policy);
        let before = budget.used(Resource::Fuel);
        let result = finish(span.assign(
            &host,
            &mut other,
            &mut store,
            |_, _, _| -> Result<Result<(), ()>, _> { panic!("foreign edit") },
        ));
        assert_eq!(result, Err(Fault::InvalidState));
        assert_eq!(budget.used(Resource::Fuel), before);
        assert_eq!(other.used(Resource::Fuel), 0);
        let result = finish(
            span.assign(&host, &mut budget, &mut store, |meter, index, slot| {
                host.check(meter, SLOT + 8);
                let Input::Number(slot) = slot else {
                    return Err(Fault::InvalidState);
                };
                slot.set(42.0);
                match index {
                    0 => Ok(Ok::<_, ()>(())),
                    1 => Err(Fault::Overflow),
                    _ => unreachable!(),
                }
            }),
        );
        assert_eq!(result, Err(Fault::Overflow));
        // Only the first conversion completed and paid for a store.
        assert_eq!(budget.used(Resource::Fuel), before + 4 + 1);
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
        let before = budget.used(Resource::Fuel);
        finish(span.fill(&host, &mut budget, &mut store, Numeric::Number(42.0))).unwrap();
        assert_eq!(budget.used(Resource::Fuel), before + 4 + 2);
        assert_eq!(store.get(id).unwrap().1, [1, 42, 42, 4]);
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
        buffers
            .get_mut(&host, &mut budget, old)
            .unwrap()
            .1
            .copy_from_slice(&[9, 8]);
        let shape = source.transferred(Some(4), Transfer::Immutable).unwrap();
        assert_eq!(shape, Buffer::immutable(4).unwrap());
        assert!(shape.is_immutable() && shape.is_fixed_length() && !shape.is_shared());
        let plan = buffers
            .transfer(&host, old, Some(4), Transfer::Immutable)
            .unwrap();
        let id = finish(plan.prepare(&mut budget)).unwrap().commit().unwrap();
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
            assert_eq!(store.get_mut(provider, meter, id), Err(Fault::InvalidState));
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
                assert!(matches!(
                    store.transfer(provider, id, None, mode),
                    Err(jillclimb_buffers::TransferError::Shape(
                        jillclimb_typed_array::Error::WrongKind
                    ))
                ));
                assert_eq!(store.count(), 2);
            }
            // An unsuitable extension argument never needs a writable slot.
            provider.cancel_on_write.store(true, Relaxed);
            assert!(matches!(
                store.extension_write(provider, meter, id),
                Ok(None)
            ));
            assert!(matches!(
                store.extension_write(provider, meter, old),
                Ok(None)
            ));
            assert!(provider.cancel_on_write.swap(false, Relaxed));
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
        let id = buffers.id_at(0).unwrap();
        buffers.get_mut(&host, &mut budget, id).unwrap().1[0] = 17;
        host.shorten.store(true, Relaxed);
        assert_eq!(buffers.get(id), Err(Fault::Capacity));
        assert_eq!(
            buffers.get_mut(&host, &mut budget, id),
            Err(Fault::Capacity)
        );
        assert_eq!(buffers.detach(&host, &mut budget, id), Err(Fault::Capacity));
        assert!(matches!(
            buffers.transfer(&host, id, None, Transfer::Fixed),
            Err(jillclimb_buffers::TransferError::Fault(Fault::Capacity))
        ));
        host.shorten.store(false, Relaxed);
        let plan = buffers.transfer(&host, id, None, Transfer::Fixed).unwrap();
        let staged = finish(plan.prepare(&mut budget)).unwrap();
        host.shorten.store(true, Relaxed);
        assert_eq!(staged.commit(), Err(Fault::Capacity));
        host.check(&budget, 4 * SLOT + 3);
        host.shorten.store(false, Relaxed);
        assert_eq!(buffers.get(id).unwrap().1, [17]);
        let plan = buffers.transfer(&host, id, None, Transfer::Fixed).unwrap();
        let staged = finish(plan.prepare(&mut budget)).unwrap();
        let new = staged.commit().unwrap();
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
        finish(buffers.bind_local_shared(&host, &mut budget, last, id)).unwrap();
        buffers.get_mut(&host, &mut budget, id).unwrap().1[len - 1] = u8::try_from(len).unwrap();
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
    let first = buffers.id_at(0).unwrap();
    let middle = buffers.id_at(1).unwrap();
    let last = last.unwrap();
    for (provider, credit, store) in [
        (&host, &mut budget, &mut buffers),
        (&other, &mut live, &mut restored),
    ] {
        // Only the latest full prefix can lend a mirror after growth.
        for (view, len) in [(first, 3), (last, 2)] {
            assert!(matches!(
                store.bound_mirror(view, true, len),
                Err(Fault::InvalidState)
            ));
        }
        assert_eq!(store.bound_mirror(last, true, 3).unwrap().byte_length(), 3);
        // Even the base's own key cannot detach a shared block.
        let key = store.mirror_id(first).unwrap();
        assert_eq!(
            store.detach_mirror(provider, credit, first, key),
            Err(Fault::InvalidState)
        );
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
        // Stale aliases cannot spend credit for an impossible prefix copy.
        let spent = credit.used(Resource::Fuel);
        assert!(finish(store.bind_local_shared(provider, credit, Some(middle), next)).is_err());
        assert_eq!(credit.used(Resource::Fuel), spent);
        finish(store.bind_local_shared(provider, credit, Some(last), next)).unwrap();
        assert_eq!(store.get(next).unwrap().1, [7, 8, 3, 0]);
        // Different wrapper IDs share staged writes during a forward
        // slice. A shorter destination still reads the original suffix.
        let span = |id, start, count| Span::bytes::<Refused>(id, start, count).unwrap();
        let src = span(last, 0, 2);
        let dst = span(next, 1, 2);
        finish(dst.copy_from(provider, credit, store, src, Overlap::Clone)).unwrap();
        assert_eq!(store.get(next).unwrap().1, [7, 7, 8, 0]);
        store.get_mut(provider, credit, next).unwrap().1[1] = 8;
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

/// A write through an old shared prefix invalidates the latest mirror.
/// Failed transfers stay retryable, and a clean mirror needs no input.
#[test]
fn mirror_alias_and_retry() {
    let host = TestHost::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut buffers = Buffers::new();
    let mut last = None;
    let mut first = None;
    for len in 1..=2 {
        let shape = Buffer::shared(len, None).unwrap();
        let id = finish(buffers.prepare(&host, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        finish(buffers.bind_local_shared(&host, &mut budget, last, id)).unwrap();
        buffers
            .mirror(id, true, len)
            .unwrap()
            .write(&[1, 2][..len])
            .unwrap();
        first.get_or_insert(id);
        last = Some(id);
    }
    let latest = last.unwrap();
    assert!(!buffers.mirror(latest, true, 2).unwrap().needs_read());
    let charge = budget.used(Resource::MemoryBytes);
    // A failed write through the shorter prefix must not replay old bytes
    // over a pending change to the external memory.
    let mut external = [1, 9];
    assert_eq!(
        buffers.with_atomic_destination(&host, first.unwrap(), 0..1, |_| Err::<(), _>(
            Fault::InvalidState
        )),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        buffers.write(&host, &mut budget, first.unwrap(), 1..2, &[3]),
        Err(Fault::Capacity)
    );
    assert_eq!(
        buffers.write(&host, &mut budget, first.unwrap(), 0..1, &[]),
        Err(Fault::InvalidState)
    );
    buffers
        .write(&host, &mut budget, first.unwrap(), 1..1, &[])
        .unwrap();
    buffers
        .mirror(latest, true, 2)
        .unwrap()
        .read(&mut external)
        .unwrap();
    assert_eq!(external, [1, 9]);
    buffers
        .mirror(latest, true, 2)
        .unwrap()
        .write(&external)
        .unwrap();
    // An unchanged second peer has no delta, but the first peer's
    // bytes must never be replayed over it after a local edit.
    assert_eq!(buffers.get(latest).unwrap().1, external);
    let mut external = [2, 8];
    buffers
        .mirror(latest, true, 2)
        .unwrap()
        .write(&external)
        .unwrap();
    buffers
        .get_mut(&host, &mut budget, first.unwrap())
        .unwrap()
        .1[0] = 3;
    for length in [1, 3] {
        let mut wrong = [0; 3];
        let mirror = buffers.mirror(latest, true, 2).unwrap();
        assert!(mirror.needs_read());
        mirror.read(&mut wrong[..length]).unwrap_err();
        assert_eq!(wrong, [0; 3]);
    }
    buffers
        .mirror(latest, true, 2)
        .unwrap()
        .read(&mut external)
        .unwrap();
    assert_eq!(external, [3, 8]);

    // A successful lane invalidates the whole owning block. Cancellation
    // after range admission cannot invalidate a synchronized prefix.
    buffers
        .write(&host, &mut budget, first.unwrap(), 0..1, &[4])
        .unwrap();
    buffers
        .mirror(latest, true, 2)
        .unwrap()
        .read(&mut external)
        .unwrap();
    assert_eq!(external, [4, 8]);
    *host.cancel_after.lock().unwrap() = Some(0);
    assert_eq!(
        buffers.write(&host, &mut budget, first.unwrap(), 0..1, &[5]),
        Err(Fault::Cancelled)
    );
    assert!(!buffers.mirror(latest, true, 2).unwrap().needs_read());
    assert_eq!(buffers.get(latest).unwrap().1, [4, 8]);
    host.check(&budget, charge);
}

/// Rejected mirror storage leaves the original detach key and charge intact.
#[test]
fn protect_after_mirror_admission() {
    let host = TestHost::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut buffers = Buffers::new();
    let shape = Buffer::new(1, None).unwrap();
    let id = finish(buffers.prepare(&host, &mut budget, shape))
        .unwrap()
        .commit()
        .unwrap();
    let charge = budget.used(Resource::MemoryBytes);
    host.shorten_bytes.store(true, Relaxed);
    assert!(matches!(buffers.mirror(id, false, 1), Err(Fault::Capacity)));
    host.shorten_bytes.store(false, Relaxed);
    assert_eq!(buffers.get(id).unwrap().0, shape);
    // Abandoning a transfer or rejecting its peer must not seize the key.
    assert!(buffers.mirror(id, false, 1).unwrap().needs_read());
    assert_eq!(buffers.get(id).unwrap().0, shape);
    buffers
        .mirror(id, false, 1)
        .unwrap()
        .read(&mut [])
        .unwrap_err();
    buffers
        .mirror(id, false, 1)
        .unwrap()
        .write(&[])
        .unwrap_err();
    buffers
        .mirror(id, false, 1)
        .unwrap()
        .write(&[9, 8])
        .unwrap_err();
    assert_eq!(buffers.get(id).unwrap().0, shape);
    buffers.mirror(id, false, 1).unwrap().write(&[7]).unwrap();
    assert_eq!(
        buffers.get(id).unwrap(),
        (shape.protected().unwrap(), &[7][..])
    );
    host.check(&budget, charge);
}

/// Failed retirement preserves the key, visible bytes and charge. Only the
/// successful mirror path releases storage, exactly once.
#[test]
fn mirror_detach_is_atomic() {
    for (cancel, pulse) in [(true, false), (false, true), (false, false)] {
        let host = TestHost::default();
        let mut budget = Budget::new(&Policy::default());
        let mut buffers = Buffers::new();
        let shape = Buffer::new(1, None).unwrap();
        let id = finish(buffers.prepare(&host, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        let key = buffers.mirror_id(id).unwrap();
        assert_eq!(
            buffers.detach_mirror(&host, &mut budget, id, key),
            Err(Fault::InvalidState)
        );
        buffers.mirror(id, false, 1).unwrap().write(&[7]).unwrap();
        if cancel || pulse {
            *host.cancel_after.lock().unwrap() = cancel.then_some(0);
            *host.pulse.lock().unwrap() = pulse.then_some((Service::Slots, Loan::Read));
            assert_eq!(
                buffers.detach_mirror(&host, &mut budget, id, key),
                Err(Fault::Cancelled)
            );
            host.check(&budget, SLOT + 1);
            assert_eq!(
                buffers.get(id).unwrap(),
                (shape.protected().unwrap(), &[7][..])
            );
            continue;
        }
        let mut empty = Budget::new(&Policy::default());
        assert_eq!(
            buffers.detach_mirror(&host, &mut empty, id, key),
            Err(Fault::InvalidState)
        );
        host.check(&budget, SLOT + 1);
        assert_eq!(
            buffers.get(id).unwrap(),
            (shape.protected().unwrap(), &[7][..])
        );
        assert_eq!(
            buffers.detach(&host, &mut budget, id),
            Err(Fault::InvalidState)
        );
        buffers.detach_mirror(&host, &mut budget, id, key).unwrap();
        host.check(&budget, SLOT);
        assert!(buffers.get(id).unwrap().0.is_detached());
        assert_eq!(
            buffers.detach_mirror(&host, &mut budget, id, key),
            Err(Fault::InvalidState)
        );
    }
}

/// No later loan can clear a stop or authorize unavailable backing bytes.
#[test]
fn service_mirror_requires_each_loan() {
    for target in [
        (Service::Slots, Loan::Read),
        (Service::Slots, Loan::Write),
        (Service::Bytes, Loan::Read),
        (Service::Bytes, Loan::Write),
    ] {
        let host = TestHost::default();
        let mut budget = Budget::new(&Policy::default());
        let mut buffers = Buffers::new();
        let shape = Buffer::new(1, None).unwrap();
        let id = finish(buffers.prepare(&host, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        buffers.mirror(id, false, 1).unwrap().write(&[7]).unwrap();
        let view = buffers.mirror_id(id).unwrap();
        let mut admit = || {
            buffers
                .extension_mirror(
                    &host,
                    &mut budget,
                    id,
                    jillclimb_buffers::MirrorRequest::Reauthorize,
                )
                .map(|loan| loan.id())
        };
        host.shorten_bytes.store(true, Relaxed);
        assert!(matches!(admit(), Err(Fault::Capacity)));
        host.shorten_bytes.store(false, Relaxed);
        assert!(admit() == Ok(view));

        *host.pulse.lock().unwrap() = Some(target);
        assert!(matches!(admit(), Err(Fault::Cancelled)));
        *host.pulse.lock().unwrap() = None;
        *host.cancel_after.lock().unwrap() = None;
        assert!(matches!(admit(), Err(Fault::Cancelled)));
        assert_eq!(
            buffers.get(id).unwrap(),
            (shape.protected().unwrap(), &[7][..])
        );
        host.check(&budget, SLOT + 1);
    }
}

/// Moving two published records in place cannot redirect a prepared detach,
/// either in the current allocation or during table growth.
#[test]
fn transfer_rejects_reordered_slots() {
    for count in [2u8, 3, 4] {
        let host = TestHost::default();
        let mut budget = Budget::new(&Policy::permissive());
        let mut buffers = Buffers::new();
        let shape = Buffer::new(1, None).unwrap();
        for i in 0..count {
            let id = finish(buffers.prepare(&host, &mut budget, shape))
                .unwrap()
                .commit()
                .unwrap();
            buffers.get_mut(&host, &mut budget, id).unwrap().1[0] = i;
        }
        let index = count - 1;
        let source = buffers.id_at(u32::from(index - 1)).unwrap();
        let other = buffers.id_at(u32::from(index)).unwrap();
        let live = budget.used(Resource::MemoryBytes);
        let plan = buffers
            .transfer(&host, source, None, Transfer::Fixed)
            .unwrap();
        let prepared = finish(plan.prepare(&mut budget)).unwrap();
        host.swap_slots.store(usize::from(index), Relaxed);
        assert_eq!(prepared.commit(), Err(Fault::InvalidState));
        host.check(&budget, live);
        assert!(buffers.id_at(u32::from(count)).is_none());
        assert_eq!(buffers.get(other), Err(Fault::InvalidState));
        assert_eq!(
            buffers.detach(&host, &mut budget, source),
            Err(Fault::InvalidState)
        );
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &budget, 1).unwrap();
        assert_eq!(
            buffers.write_snapshot(&host, &mut out),
            Err(SnapshotError::Fault(Fault::InvalidState))
        );

        // Restore the backing order on the next mutable view, then retry.
        host.swap_slots.store(usize::from(index), Relaxed);
        // A read before a write would still encounter the misplaced record.
        buffers.detach(&host, &mut budget, source).unwrap();
        assert_eq!(buffers.get(other).unwrap().1, [index]);
        for i in 0..index - 1 {
            assert_eq!(
                buffers.get(buffers.id_at(u32::from(i)).unwrap()).unwrap().1,
                [i]
            );
        }
        host.check(&budget, live - 1);
    }
}

/// A second meter with identical live charges cannot write, resize or take a refund.
#[test]
fn buffers_keep_their_payer() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut other = Budget::new(&policy);
        let mut buffers = Buffers::new();
        let mut unrelated = Buffers::new();
        let shape = Buffer::new(2, Some(4)).unwrap();
        let id = finish(buffers.prepare(&host, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        let other_id = finish(unrelated.prepare(&host, &mut other, shape))
            .unwrap()
            .commit()
            .unwrap();
        let before = (
            other.used(Resource::MemoryBytes),
            other.used(Resource::Fuel),
        );
        assert_eq!(
            buffers.get_mut(&host, &mut other, id),
            Err(Fault::InvalidState)
        );
        assert!(matches!(
            buffers.extension_write(&host, &mut other, id),
            Err(Fault::InvalidState)
        ));
        assert_eq!(
            buffers.write(&host, &mut other, id, 0..1, &[7]),
            Err(Fault::InvalidState)
        );
        assert_eq!(buffers.get(id).unwrap().1[0], 0);
        buffers.write(&host, &mut budget, id, 0..1, &[9]).unwrap();
        assert_eq!(buffers.get(id).unwrap().1[0], 9);
        assert_eq!(
            buffers.detach(&host, &mut other, id),
            Err(Fault::InvalidState)
        );
        assert!(matches!(
            finish(buffers.prepare(&host, &mut other, shape)),
            Err(Fault::InvalidState)
        ));
        let next = Buffer::new(4, Some(4)).unwrap();
        assert!(matches!(
            finish(buffers.resize(&host, &mut other, id, next)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            finish(buffers.update::<()>(&host, &mut other, id, |_, _, _| panic!("foreign write"))),
            Err(Fault::InvalidState)
        ));
        assert_eq!(
            before,
            (
                other.used(Resource::MemoryBytes),
                other.used(Resource::Fuel)
            )
        );
        assert_eq!(buffers.get(id).unwrap().0, shape);
        buffers.detach(&host, &mut budget, id).unwrap();
        unrelated.detach(&host, &mut other, other_id).unwrap();
        assert_eq!(budget.used(Resource::MemoryBytes), SLOT);
        assert_eq!(other.used(Resource::MemoryBytes), SLOT);
    }
}

/// A slot callback that signals cancellation cannot retire a backing or its key.
#[test]
fn cancel_during_detach() {
    for mirror in [true, false] {
        let host = TestHost::default();
        let mut budget = Budget::new(&Policy::default());
        let mut buffers = Buffers::new();
        let shape = Buffer::new(1, None).unwrap();
        let id = finish(buffers.prepare(&host, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        let key = buffers.mirror_id(id).unwrap();
        buffers.get_mut(&host, &mut budget, id).unwrap().1[0] = 7;
        if mirror {
            buffers
                .mirror(id, false, 1)
                .unwrap()
                .read(&mut [0])
                .unwrap();
        }
        let before = buffers.get(id).unwrap().0;
        host.cancel_on_write.store(true, Relaxed);
        let result = if mirror {
            buffers.detach_mirror(&host, &mut budget, id, key)
        } else {
            buffers.detach(&host, &mut budget, id)
        };
        assert!(host.cancelled());
        assert_eq!(result, Err(Fault::Cancelled));
        host.check(&budget, SLOT + 1);
        assert_eq!(buffers.get(id).unwrap(), (before, &[7][..]));
        if mirror {
            assert!(!buffers.mirror(id, false, 1).unwrap().needs_read());
        }
    }
}

/// A cancelled shared binding leaves each backing and its charge intact.
#[test]
fn cancelled_prefix_binding() {
    for grow in [true, false] {
        let host = TestHost::default();
        let mut budget = Budget::new(&Policy::default());
        let mut buffers = Buffers::new();
        let first = finish(buffers.prepare(&host, &mut budget, Buffer::shared(1, None).unwrap()))
            .unwrap()
            .commit()
            .unwrap();
        let next = finish(buffers.prepare(&host, &mut budget, Buffer::shared(2, None).unwrap()))
            .unwrap()
            .commit()
            .unwrap();
        buffers.get_mut(&host, &mut budget, first).unwrap().1[0] = 7;
        let previous = if grow {
            finish(buffers.bind_local_shared(&host, &mut budget, None, first)).unwrap();
            Some(first)
        } else {
            None
        };
        let live = budget.used(Resource::MemoryBytes);
        let fuel = budget.used(Resource::Fuel);
        host.cancel_on_write.store(true, Relaxed);
        let result = finish(buffers.bind_local_shared(&host, &mut budget, previous, next));
        assert!(host.cancelled());
        assert_eq!(result, Err(Fault::Cancelled));
        host.check(&budget, live);
        assert_eq!(budget.used(Resource::Fuel), fuel + usize::from(grow));
        assert_eq!(buffers.get(first).unwrap().1, [7]);
        assert_eq!(buffers.get(next).unwrap().1, [0, 0]);
        assert_eq!(buffers.owner(next).unwrap(), next);
        assert!(buffers.mirror(next, true, 2).is_err());
    }
}

/// Dropping a parked prefix copy preserves both allocations and permits one paid retry.
#[test]
fn parked_prefix_binding() {
    const FUEL: usize = 16;
    let host = TestHost::default();
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(FUEL));
    let mut budget = Budget::new(&policy);
    let mut buffers = Buffers::new();
    let first = finish(buffers.prepare(&host, &mut budget, Buffer::shared(1, None).unwrap()))
        .unwrap()
        .commit()
        .unwrap();
    let next = finish(buffers.prepare(&host, &mut budget, Buffer::shared(2, None).unwrap()))
        .unwrap()
        .commit()
        .unwrap();
    finish(buffers.bind_local_shared(&host, &mut budget, None, first)).unwrap();
    buffers.get_mut(&host, &mut budget, first).unwrap().1[0] = 7;
    let live = budget.used(Resource::MemoryBytes);
    let remaining = FUEL - budget.used(Resource::Fuel);
    budget.charge(&host, Resource::Fuel, remaining).unwrap();
    budget.start_execution();
    // Invalid destinations fail immediately even when a real copy would park.
    assert_eq!(
        finish(buffers.bind_local_shared(&host, &mut budget, Some(first), first)),
        Err(Fault::InvalidState)
    );
    {
        let wait = pin!(buffers.bind_local_shared(&host, &mut budget, Some(first), next));
        assert!(
            wait.poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    host.check(&budget, live);
    assert_eq!(budget.used(Resource::Fuel), FUEL);
    assert_eq!(buffers.owner(next).unwrap(), next);
    assert_eq!(buffers.get(next).unwrap().1, [0, 0]);
    host.grant_fuel.store(true, Relaxed);
    finish(buffers.bind_local_shared(&host, &mut budget, Some(first), next)).unwrap();
    host.check(&budget, live - 1);
    assert_eq!(budget.used(Resource::Fuel), FUEL + 1);
    assert_eq!(buffers.owner(next).unwrap(), first);
    assert_eq!(buffers.get(next).unwrap().1, [7, 0]);
}

/// Restore may request a grant only while the budget holding the escrow
/// charge is active, even if the mutable slot borrow signals cancellation.
#[test]
fn only_the_active_escrow_payer_can_request_a_grant() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let mut sender = Budget::new(&policy);
    let shape = Buffer::shared(1, None).unwrap();
    let charge = SLOT + SharedMemory::bytes::<Infallible>(shape, None).unwrap();
    sender.spend(&host, Resource::MemoryBytes, charge).unwrap();
    let image = |token| {
        let mut tape = Tape::default();
        let mut out = Encoder::new(&host, &mut tape, &sender, 1).unwrap();
        out.size(1).unwrap();
        shape.write_snapshot(&mut out).unwrap();
        out.flag(true).unwrap();
        out.u64(token).unwrap();
        out.flag(false).unwrap();
        let saved = out.finish().unwrap();
        (tape, saved)
    };
    let (tape, saved) = image(0);
    let mut trailing = tape.clone();
    trailing.0.push(Atom::U8(0));
    let (mut input, mut budget) = Decoder::new(&host, &mut trailing, &saved, &policy, 1).unwrap();
    let _staged = finish(Buffers::read_snapshot(&host, &mut budget, &mut input)).unwrap();
    assert!(matches!(
        input.finish_restore(&mut budget),
        Err(SnapshotError::Trailing)
    ));
    assert!(!host.asked.load(Relaxed));

    let mut copy = tape.clone();
    let (mut peer, mut second) = Decoder::new(&host, &mut copy, &saved, &policy, 1).unwrap();
    let other = finish(Buffers::read_snapshot(&host, &mut second, &mut peer)).unwrap();
    let mut foreign = peer.finish_restore(&mut second).unwrap();
    for cancel in [false, true] {
        let receiver = TestHost::default();
        let mut image = tape.clone();
        let (mut input, mut payer) =
            Decoder::new(&receiver, &mut image, &saved, &policy, 1).unwrap();
        let buffers = finish(Buffers::read_snapshot(&receiver, &mut payer, &mut input)).unwrap();
        let mut restored = input.finish_restore(&mut payer).unwrap();
        if cancel {
            receiver.cancel_on_write.store(true, Relaxed);
            assert_eq!(
                buffers.authorize_shared(&mut restored, None).err(),
                Some(Fault::Cancelled)
            );
        } else {
            assert_eq!(
                buffers.authorize_shared(&mut foreign, None).err(),
                Some(Fault::InvalidState)
            );
            assert!(!host.asked.load(Relaxed));
        }
        assert!(!receiver.asked.load(Relaxed));
        if !cancel {
            // Retry from the image. The refused table may have already
            // obtained other grants and must not escape its transaction.
            let mut image = tape.clone();
            let (mut input, mut retry) =
                Decoder::new(&receiver, &mut image, &saved, &policy, 1).unwrap();
            let buffers =
                finish(Buffers::read_snapshot(&receiver, &mut retry, &mut input)).unwrap();
            let mut restored = input.finish_restore(&mut retry).unwrap();
            assert!(matches!(
                buffers.authorize_shared(&mut restored, None),
                Err(Fault::MissingCapability(_))
            ));
            assert!(receiver.asked.load(Relaxed));
        }
        assert_eq!(payer.used(Resource::MemoryBytes), charge);
    }
    // Both decoders checked their own escrow and payer. A host lending
    // another decoder's record cannot issue that token on this restore.
    let (mut alternate, saved) = image(1);
    let (mut input, mut payer) = Decoder::new(&host, &mut alternate, &saved, &policy, 1).unwrap();
    let buffers = finish(Buffers::read_snapshot(&host, &mut payer, &mut input)).unwrap();
    let mut restored = input.finish_restore(&mut payer).unwrap();
    *host.exchanged.lock().unwrap() = Some(BufferSlot::default());
    assert_eq!(
        other.authorize_shared(&mut foreign, None).err(),
        Some(Fault::InvalidState)
    );
    assert_eq!(
        buffers.authorize_shared(&mut restored, None).err(),
        Some(Fault::InvalidState)
    );
    assert!(!host.asked.load(Relaxed));
    assert_eq!(payer.used(Resource::MemoryBytes), charge);
    assert_eq!(second.used(Resource::MemoryBytes), charge);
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
    finish(buffers.bind_local_shared(&host, &mut budget, None, first)).unwrap();
    climb_buffer_bytes::transfer(
        buffers.bound_mirror(first, true, 1).unwrap(),
        climb_mirror::memory_id(0).unwrap(),
        jillclimb_buffers::MirrorTransfer::Initialize(&[42]),
    )
    .unwrap();
    for previous in [
        jillclimb_buffers::SharedPrefix::Local(first),
        jillclimb_buffers::SharedPrefix::Mirror(first, climb_mirror::memory_id(1).unwrap()),
    ] {
        assert_eq!(
            finish(buffers.bind_prefix(&host, &mut budget, Some(previous), next)),
            Err(Fault::InvalidState)
        );
    }
    assert_eq!(buffers.get(first).unwrap().1, [42]);
    assert_eq!(buffers.get(next).unwrap().1, [0]);
}

/// A moving heap can issue more buffers than it retains at once. Only
/// bound aliases have a second, narrower identity in the native store.
#[test]
fn alias_cannot_exceed_native_view_identity() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let mut tape = Tape::default();
    let sender = Budget::new(&policy);
    let mut out = Encoder::new(&host, &mut tape, &sender, 1).unwrap();
    out.u64(1 << 62).unwrap(); // serials present, no surviving buffer
    out.u64(u64::from(u32::MAX)).unwrap();
    let saved = out.finish().unwrap();
    let (mut input, mut budget) = Decoder::new(&host, &mut tape, &saved, &policy, 1).unwrap();
    let mut buffers = finish(Buffers::read_snapshot(&host, &mut budget, &mut input)).unwrap();
    input.finish().unwrap();

    let shape = Buffer::shared(1, None).unwrap();
    let first = finish(buffers.prepare(&host, &mut budget, shape))
        .unwrap()
        .commit()
        .unwrap();
    let next = finish(buffers.prepare(&host, &mut budget, shape))
        .unwrap()
        .commit()
        .unwrap();
    finish(buffers.bind_local_shared(&host, &mut budget, None, first)).unwrap();
    let memory = climb_mirror::memory_id(0).unwrap();
    climb_buffer_bytes::transfer(
        buffers.bound_mirror(first, true, 1).unwrap(),
        memory,
        jillclimb_buffers::MirrorTransfer::Initialize(&[42]),
    )
    .unwrap();
    let previous = jillclimb_buffers::SharedPrefix::Mirror(first, memory);
    let alias = finish(buffers.bind_prefix(&host, &mut budget, Some(previous), next));
    assert_eq!(alias, Err(Fault::Overflow));
    let view = buffers.bound_mirror(first, true, 1).unwrap();
    assert_eq!(view.id().view(), u32::MAX);
    finish(buffers.bind_local_shared(&host, &mut budget, None, next)).unwrap();
    assert_eq!(buffers.get(first).unwrap().1, [42]);
    assert_eq!(buffers.get(next).unwrap().1, [0]);
    host.check(&budget, 2 * SLOT + 2);
}

/// Unwinding the old block's destructor leaves the replacement visible and
/// funded. Detaching it later must release only its own bytes.
#[test]
fn local_replacement_keeps_its_charge_before_retiring_storage() {
    for length in [2, 4, 8] {
        let host = TestHost::default();
        let mut budget = Budget::new(&Policy::default());
        let mut buffers = Buffers::new();
        let shape = Buffer::new(4, Some(8)).unwrap();
        let id = finish(buffers.prepare(&host, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        buffers.get_mut(&host, &mut budget, id).unwrap().1[0] = 1;
        let next = shape.resized(length).unwrap();
        host.panic_on_drop.store(true, Relaxed);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if shape == next {
                finish(buffers.update(&host, &mut budget, id, |_, bytes, _| {
                    bytes[0] = 2;
                    Ok(())
                }))
                .unwrap();
            } else {
                finish(buffers.resize(&host, &mut budget, id, next)).unwrap();
            }
        }));
        assert!(result.is_err());
        let (seen, bytes) = buffers.get(id).unwrap();
        assert_eq!(seen, next);
        assert_eq!(bytes[0], if shape == next { 2 } else { 1 });
        host.check(&budget, SLOT + length);
        buffers.detach(&host, &mut budget, id).unwrap();
        host.check(&budget, SLOT);
    }
}

/// An unwinding prefix destructor cannot leave the new identity outside
/// the alias chain with its backing storage already moved to the owner.
#[test]
fn prefix_binding_retires_storage_after_linking_both_slots() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut buffers = Buffers::new();
    let first = finish(buffers.prepare(&host, &mut budget, Buffer::shared(1, None).unwrap()))
        .unwrap()
        .commit()
        .unwrap();
    let next = finish(buffers.prepare(&host, &mut budget, Buffer::shared(2, None).unwrap()))
        .unwrap()
        .commit()
        .unwrap();
    finish(buffers.bind_local_shared(&host, &mut budget, None, first)).unwrap();
    buffers.get_mut(&host, &mut budget, first).unwrap().1[0] = 7;
    host.panic_on_drop.store(true, Relaxed);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        finish(buffers.bind_local_shared(&host, &mut budget, Some(first), next)).unwrap();
    }));
    assert!(result.is_err());
    host.check(&budget, 2 * SLOT + 2);
    assert_eq!(buffers.owner(next).unwrap(), first);
    assert_eq!(buffers.get(next).unwrap().1, [7, 0]);
    buffers.get_mut(&host, &mut budget, next).unwrap().1[0] = 9;
    assert_eq!(buffers.get(first).unwrap().1, [9]);
}

/// The source bytes and replaced table can both run host code on drop.
/// Neither destructor may observe a half-published transfer.
#[test]
fn transfer_commits_before_retiring_either_allocation() {
    for count in [1, 3] {
        let host = TestHost::default();
        let mut budget = Budget::new(&Policy::default());
        let mut buffers = Buffers::new();
        let shape = Buffer::new(1, None).unwrap();
        for _ in 0..count {
            finish(buffers.prepare(&host, &mut budget, shape))
                .unwrap()
                .commit()
                .unwrap();
        }
        let source = buffers.id_at(0).unwrap();
        buffers.get_mut(&host, &mut budget, source).unwrap().1[0] = 7;
        let plan = buffers
            .transfer(&host, source, Some(2), Transfer::Fixed)
            .unwrap();
        let pending = finish(plan.prepare(&mut budget)).unwrap();
        host.panic_on_drop.store(true, Relaxed);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pending.commit()));
        result.unwrap_err();
        let next = buffers.id_at(count).unwrap();
        assert!(buffers.get(source).unwrap().0.is_detached());
        assert_eq!(buffers.get(next).unwrap().1, [7, 0]);
        let count = usize::try_from(count).unwrap();
        host.check(&budget, (count + 1) * (SLOT + 1));
        buffers.detach(&host, &mut budget, next).unwrap();
        host.check(&budget, (count + 1) * (SLOT + 1) - 2);
    }
}

/// An externally bound slot owes the whole block even if the private
/// allocation's destructor unwinds. Only the old bytes may be refunded.
#[test]
fn unwinding_a_shared_bind_retains_the_grant_charge() {
    use jillclimb_buffers::{SharedBlocks, SharedId};
    use std::sync::atomic::AtomicU64;

    static BLOCKS: SharedBlocks = SharedBlocks::new();

    struct Binding<'a>(TestHost, SharedMemory<'a>);

    impl Host for Binding<'_> {
        type Error = Refused;
        fn cancelled(&self) -> bool {
            self.0.cancelled()
        }
    }

    impl BufferHost for Binding<'_> {
        type BufferBytes = Storage<u8>;
        type BufferSlots = Storage<BufferSlot<Self::BufferBytes>>;

        fn shared_memory(&self, _: SharedId) -> Option<&SharedMemory<'_>> {
            Some(&self.1)
        }

        async fn buffer_bytes(&self, n: usize) -> Result<Self::BufferBytes, Refused> {
            self.0.buffer_bytes(n).await
        }

        async fn buffer_slots(&self, n: usize) -> Result<Self::BufferSlots, Refused> {
            self.0.buffer_slots(n).await
        }
    }

    let mut words = [AtomicU64::new(0)];
    let shape = Buffer::shared(8, None).unwrap();
    let host = Binding(
        TestHost::default(),
        SharedMemory::new(&BLOCKS, &mut words, 8, None).unwrap(),
    );
    let mut budget = Budget::new(&Policy::default());
    let mut buffers = Buffers::new();
    let id = finish(buffers.prepare(&host, &mut budget, shape))
        .unwrap()
        .commit()
        .unwrap();
    let key = SharedId::new(0);
    host.0.panic_on_drop.store(true, Relaxed);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        finish(buffers.bind(&host, &mut budget, id, key)).unwrap();
    }));
    assert!(result.is_err());
    assert_eq!(
        buffers.shared_id::<Infallible>(&host, id).unwrap(),
        Some(key)
    );
    assert_eq!(host.0.live.load(Relaxed), SLOT);
    let grant = SharedMemory::bytes::<Infallible>(shape, None).unwrap();
    assert_eq!(budget.used(Resource::MemoryBytes), SLOT + grant);
}

/// Host cleanup cannot redirect retirement after the native peer unbinds.
#[test]
fn bound_retirement_keeps_the_admitted_slot() {
    let host = TestHost::default();
    let mut payer = Budget::new(&Policy::default());
    let mut buffers = Buffers::new();
    let shape = Buffer::new(1, None).unwrap();
    let id = finish(buffers.prepare(&host, &mut payer, shape))
        .unwrap()
        .commit()
        .unwrap();
    let memory = climb_mirror::memory_id(0).unwrap();
    climb_buffer_bytes::transfer(
        buffers.bound_mirror(id, false, 1).unwrap(),
        memory,
        jillclimb_buffers::MirrorTransfer::Initialize(&[42]),
    )
    .unwrap();
    let charge = payer.used(Resource::MemoryBytes);
    let view = buffers.mirror_id(id).unwrap();
    let obsolete = || climb_mirror::obsolete(memory, &view);
    // Admission failure, dropping a loan and a foreign payer preserve the block.
    host.shorten.store(true, Relaxed);
    assert!(matches!(
        buffers.retirement(&host, &mut payer, id, obsolete()),
        Err(Fault::Capacity)
    ));
    host.shorten.store(false, Relaxed);
    let _ = buffers
        .retirement(&host, &mut payer, id, obsolete())
        .unwrap();
    let mut other = Budget::new(&Policy::default());
    let loan = buffers
        .retirement(&host, &mut payer, id, obsolete())
        .unwrap();
    assert_eq!(loan.commit(&mut other), Err(Fault::InvalidState));
    assert_eq!(payer.used(Resource::MemoryBytes), charge);
    assert_eq!(buffers.get(id).unwrap().1, &[42]);

    let loan = buffers
        .retirement(&host, &mut payer, id, obsolete())
        .unwrap();
    host.shorten.store(true, Relaxed);
    loan.commit(&mut payer).unwrap();
    host.shorten.store(false, Relaxed);
    assert_eq!(payer.used(Resource::MemoryBytes), charge - 1);
    assert!(buffers.shape(&host, id).unwrap().is_detached());
}

/// Equal lengths cannot authorize writing a different byte from the one read.
#[test]
fn mirror_rejects_shifted_bytes() {
    struct Shifted([u8; 2]);
    impl AsRef<[u8]> for Shifted {
        fn as_ref(&self) -> &[u8] {
            &self.0[..1]
        }
    }
    impl AsMut<[u8]> for Shifted {
        fn as_mut(&mut self) -> &mut [u8] {
            &mut self.0[1..]
        }
    }

    let mut bytes = climb_buffer_bytes::Bytes::new((), Some(Shifted([3, 4])));
    assert!(matches!(bytes.mirror(1), Err(climb_buffer_bytes::Capacity)));
    assert_eq!(bytes.read(1).unwrap(), [3]);
}

/// A cancelled obsolete-mirror retirement must retain the old view and its charge.
#[test]
fn cancelled_retirement_retains_native_mirror() {
    let host = TestHost::default();
    let mut payer = Budget::new(&Policy::default());
    let memory = climb_mirror::memory_id(0).unwrap();
    let mut buffers = Buffers::new();
    let shape = Buffer::new(1, None).unwrap();
    let id = finish(buffers.prepare(&host, &mut payer, shape))
        .unwrap()
        .commit()
        .unwrap();
    let loan = buffers.bound_mirror(id, false, 1).unwrap();
    let view = loan.id();
    climb_buffer_bytes::transfer(
        loan,
        memory,
        jillclimb_buffers::MirrorTransfer::Initialize(&[11]),
    )
    .unwrap();

    *host.pulse.lock().unwrap() = Some((Service::Slots, Loan::Read));
    let result = buffers
        .retirement(&host, &mut payer, id, climb_mirror::obsolete(memory, &view))
        .and_then(|loan| loan.commit(&mut payer));
    *host.pulse.lock().unwrap() = None;
    assert_eq!(
        (result, buffers.get(id).unwrap()),
        (
            Err(Fault::Cancelled),
            (shape.protected().unwrap(), &[11][..])
        )
    );
    host.check(&payer, SLOT + 1);
}

/// A host that cancels while lending backing storage cannot expose writes
/// or invalidate a clean mirror.
#[test]
fn cancelled_slice_admission() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut buffers = Buffers::new();
    let id = finish(buffers.prepare(&host, &mut budget, Buffer::new(1, None).unwrap()))
        .unwrap()
        .commit()
        .unwrap();
    buffers.mirror(id, false, 1).unwrap().write(&[7]).unwrap();
    let fuel = budget.used(Resource::Fuel);
    host.cancel_on_write.store(true, Relaxed);
    let result = buffers
        .get_mut(&host, &mut budget, id)
        .map(|(_, bytes)| bytes[0] = 8);
    assert!(host.cancelled());
    assert_eq!(result, Err(Fault::Cancelled));
    assert!(!buffers.mirror(id, false, 1).unwrap().needs_read());
    assert_eq!(buffers.get(id).unwrap().1, [7]);
    assert_eq!(budget.used(Resource::Fuel), fuel);
    host.check(&budget, SLOT + 1);
}

/// Collecting a private mirror reuses its index, never its detach key.
/// Snapshot restoration must preserve the new occupant's native binding.
#[test]
fn retirement_after_compaction() {
    use jillclimb_gc::{Gc, GcSlot, Space};

    let host = TestHost::default();
    let mut payer = Budget::new(&Policy::default());
    let mut buffers = Buffers::new();
    let memory = climb_mirror::memory_id(0).unwrap();
    let mut publish = || {
        let shape = Buffer::new(1, None).unwrap();
        let id = finish(buffers.prepare(&host, &mut payer, shape))
            .unwrap()
            .commit()
            .unwrap();
        let mirror = buffers.bound_mirror(id, false, 1).unwrap();
        let view = mirror.id();
        climb_buffer_bytes::transfer(
            mirror,
            memory,
            jillclimb_buffers::MirrorTransfer::Initialize(&[42]),
        )
        .unwrap();
        (id, view)
    };
    let (dead, obsolete) = publish();
    let (live, current) = publish();

    let mut slots = [GcSlot::default(); 2];
    let mut gc = Gc::new(&mut slots, [0, 0, 0, 2, 0, 0, 0, 0], &|| false).unwrap();
    let trace = buffers.gc_trace(&mut gc).unwrap();
    gc.index(Space::Buffer, live.index()).unwrap();
    while let Some((_, id)) = gc.pop().unwrap() {
        trace.visit(id, &mut gc).unwrap();
    }
    gc.plan().unwrap();
    trace.compact(&mut gc, &mut payer).unwrap();

    let mut tape = Tape::default();
    let mut out = Encoder::new(&host, &mut tape, &payer, 1).unwrap();
    buffers.write_snapshot(&host, &mut out).unwrap();
    let saved = out.finish().unwrap();
    let other = TestHost::default();
    let (mut input, mut budget) =
        Decoder::new(&other, &mut tape, &saved, &Policy::permissive(), 1).unwrap();
    let mut restored = finish(Buffers::read_snapshot(&other, &mut budget, &mut input)).unwrap();
    input.finish().unwrap();

    for (provider, budget, store) in [
        (&host, &mut payer, &mut buffers),
        (&other, &mut budget, &mut restored),
    ] {
        let mapped = store.id_at(0).unwrap();
        assert_eq!(mapped, dead);
        assert!(store.mirror_id(mapped).unwrap() == current);
        assert!(store.bound_mirror(mapped, false, 1).unwrap().id() == current);
        assert!(matches!(
            store.retirement(
                provider,
                budget,
                mapped,
                climb_mirror::obsolete(memory, &obsolete)
            ),
            Err(Fault::InvalidState)
        ));
        assert_eq!(store.get(mapped).unwrap().1, &[42]);
        provider.check(budget, 2 * SLOT + 1);
        store
            .retirement(
                provider,
                budget,
                mapped,
                climb_mirror::obsolete(memory, &current),
            )
            .unwrap()
            .commit(budget)
            .unwrap();
        provider.check(budget, 2 * SLOT);
    }
}

/// A host can swap in a different store's row without changing the
/// slice address, dense index, birth serial, memory address or payer.
#[test]
fn foreign_row_cannot_retire_a_mirror() {
    let host = TestHost::default();
    let mut payer = Budget::new(&Policy::default());
    let memory = climb_mirror::memory_id(0).unwrap();
    let mut publish = |byte: u8| {
        let mut buffers = Buffers::new();
        let shape = Buffer::new(1, None).unwrap();
        let id = finish(buffers.prepare(&host, &mut payer, shape))
            .unwrap()
            .commit()
            .unwrap();
        let mirror = buffers.bound_mirror(id, false, 1).unwrap();
        let view = mirror.id();
        climb_buffer_bytes::transfer(
            mirror,
            memory,
            jillclimb_buffers::MirrorTransfer::Initialize(&[byte]),
        )
        .unwrap();
        (buffers, id, view)
    };
    let (mut left, id, view) = publish(11);
    let (mut right, other, peer) = publish(22);
    assert_eq!(id, other);
    assert!(view == peer);
    *host.exchanged.lock().unwrap() = Some(BufferSlot::default());
    assert!(matches!(
        left.bound_mirror(id, false, 1),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        right.retirement(
            &host,
            &mut payer,
            other,
            climb_mirror::obsolete(memory, &peer)
        ),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(right.get(other), Err(Fault::InvalidState)));
    host.check(&payer, 2 * (SLOT + 1));
    let _ = right.bound_mirror(other, false, 1).unwrap();
    let _ = left.bound_mirror(id, false, 1).unwrap();
    *host.exchanged.lock().unwrap() = None;
    assert_eq!(left.get(id).unwrap().1, &[11]);
    assert_eq!(right.get(other).unwrap().1, &[22]);
    right
        .retirement(
            &host,
            &mut payer,
            other,
            climb_mirror::obsolete(memory, &peer),
        )
        .unwrap()
        .commit(&mut payer)
        .unwrap();
    host.check(&payer, 2 * SLOT + 1);
}

/// A peer's equally sized empty plan cannot destroy a rooted buffer or refund it.
#[test]
fn collection_keeps_the_traced_buffer_table() {
    use jillclimb_gc::{Gc, GcSlot, Space};

    let host = TestHost::default();
    let mut payer = Budget::new(&Policy::default());
    let mut live = Buffers::new();
    let mut peer = Buffers::new();
    for table in [&mut live, &mut peer] {
        finish(table.prepare(&host, &mut payer, Buffer::new(1, None).unwrap()))
            .unwrap()
            .commit()
            .unwrap();
    }
    let id = live.id_at(0).unwrap();
    let lengths = [0, 0, 0, 1, 0, 0, 0, 0];
    let mut own = [GcSlot::default()];
    let mut foreign = own;
    let mut gc = Gc::new(&mut own, lengths, &|| false).unwrap();
    let mut other = Gc::new(&mut foreign, lengths, &|| false).unwrap();
    let trace = live.gc_trace(&mut gc).unwrap();
    assert!(matches!(peer.gc_trace(&mut gc), Err(Fault::InvalidState)));
    let second = peer.gc_trace(&mut other).unwrap();
    assert!(matches!(
        trace.visit(0, &mut other),
        Err(Fault::InvalidState)
    ));
    gc.index(Space::Buffer, id.index()).unwrap();
    while let Some((_, index)) = gc.pop().unwrap() {
        trace.visit(index, &mut gc).unwrap();
    }
    gc.plan().unwrap();
    other.plan().unwrap();
    let result = trace.compact(&mut other, &mut payer);
    host.check(&payer, 2 * (SLOT + 1));
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(live.get(id).unwrap().1, [0]);
    second.compact(&mut other, &mut payer).unwrap();
    host.check(&payer, SLOT + 1);
}

/// Staging the JS wrapper can change the view of copied custom-section bytes.
/// A refusal leaves table growth, earlier slots and the next birth ID intact.
#[test]
fn revalidate_copied_bytes_before_publication() {
    for count in [0, 3, 4] {
        let host = TestHost::default();
        let mut budget = Budget::new(&Policy::default());
        let mut buffers = Buffers::new();
        for n in 0..count {
            finish(buffers.prepare_bytes(&host, &mut budget, &[n]))
                .unwrap()
                .commit()
                .unwrap();
        }
        let live = budget.used(Resource::MemoryBytes);
        let prepared = finish(buffers.prepare_bytes(&host, &mut budget, &[7, 9])).unwrap();
        host.shorten_bytes.store(true, Relaxed);
        let result = prepared.commit();
        host.shorten_bytes.store(false, Relaxed);
        assert_eq!(result, Err(Fault::Capacity));
        host.check(&budget, live);
        assert!(buffers.id_at(u32::from(count)).is_none());
        for n in 0..count {
            let id = buffers.id_at(u32::from(n)).unwrap();
            assert_eq!(buffers.get(id).unwrap().1, [n]);
        }
        let id = finish(buffers.prepare_bytes(&host, &mut budget, &[7, 9]))
            .unwrap()
            .commit()
            .unwrap();
        assert_eq!(buffers.get(id).unwrap().1, [7, 9]);
        assert_eq!(buffers.mirror_id(id).unwrap().view(), u32::from(count));
        host.check(&budget, budget.used(Resource::MemoryBytes));
    }
}

/// Clearing a provider's flag does not revive a stopped buffer payer.
#[test]
fn stopped_extension_write() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut buffers = Buffers::new();
    let id = finish(buffers.prepare(&host, &mut budget, Buffer::new(1, None).unwrap()))
        .unwrap()
        .commit()
        .unwrap();
    buffers.get_mut(&host, &mut budget, id).unwrap().1[0] = 7;
    *host.cancel_after.lock().unwrap() = Some(0);
    assert_eq!(budget.check(&host), Err(Fault::Cancelled));
    *host.cancel_after.lock().unwrap() = None;
    assert_eq!(budget.check(&host), Err(Fault::Cancelled));
    match buffers.extension_write(&host, &mut budget, id) {
        Ok(Some(bytes)) => bytes.into_mut().fill(9),
        Err(Fault::Cancelled) => {}
        _ => panic!(),
    }
    assert_eq!(buffers.get(id).unwrap().1, [7]);
    host.check(&budget, SLOT + 1);
}
