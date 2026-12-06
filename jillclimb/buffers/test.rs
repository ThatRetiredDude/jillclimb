//! Transactional backing-store allocation and failure injection.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::fmt;
use std::future::poll_fn;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use buffers::{BufferHost, BufferId, BufferSlot, Buffers, Prepared};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use typed_array::{Buffer, Transfer};

const SLOT: usize = size_of::<BufferSlot<Storage<u8>>>();

#[derive(Default)]
struct TestHost {
    live: Rc<Cell<usize>>,
    action: Cell<Option<(Service, Action)>>,
    cancel_after: Cell<Option<usize>>,
}

impl TestHost {
    async fn request<T>(
        &self,
        service: Service,
        count: usize,
        init: impl FnMut() -> T,
    ) -> Result<Storage<T>, Refused> {
        let count = poll_fn(|_| {
            if let Some((target, action)) = self.action.get()
                && target == service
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
        self.live.set(self.live.get() + size_of::<T>() * count);
        Ok(Storage {
            data,
            live: Rc::clone(&self.live),
        })
    }

    fn check(&self, budget: &Budget, bytes: usize) {
        assert_eq!(self.live.get(), bytes);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        assert_eq!(budget.used(Resource::HostOperations), 0);
    }
}

impl Host for TestHost {
    type Error = Refused;

    fn cancelled(&self) -> bool {
        if let Some(count) = self.cancel_after.get() {
            if count == 0 {
                return true;
            }
            self.cancel_after.set(Some(count - 1));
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
    live: Rc<Cell<usize>>,
}

impl<T> AsRef<[T]> for Storage<T> {
    fn as_ref(&self) -> &[T] {
        &self.data
    }
}

impl<T> AsMut<[T]> for Storage<T> {
    fn as_mut(&mut self) -> &mut [T] {
        &mut self.data
    }
}

impl<T> Drop for Storage<T> {
    fn drop(&mut self) {
        self.live
            .set(self.live.get() - self.data.len() * size_of::<T>());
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
    assert_eq!(host.live.get(), 0);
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
                host.action.set(Some((service, action)));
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
                host.action.set(None);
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
            host.action.set(Some((service, Action::Wait)));
            {
                let mut task = pin!(buffers.prepare(&host, &mut budget, shape));
                assert!(task.as_mut().poll(&mut cx).is_pending());
            }
            host.check(&budget, 0);
            {
                let mut task = pin!(buffers.prepare(&host, &mut budget, shape));
                assert!(task.as_mut().poll(&mut cx).is_pending());
                host.cancel_after.set(Some(0));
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
                Ok(())
            })
            .unwrap()
            .commit()
            .unwrap();
        assert_eq!(id.index(), u32::from(index));
    }
    let prepared = finish(buffers.prepare(&host, &mut budget, shape)).unwrap();
    host.cancel_after.set(Some(5));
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
/// allocations. Memory, fuel and host operations have inclusive boundaries.
#[test]
fn reservation_limits() {
    let shape = Buffer::new(1, None).unwrap();
    for (resource, needed) in [
        (Resource::MemoryBytes, 3 * SLOT + 2),
        (Resource::Fuel, 5),
        (Resource::HostOperations, 1),
    ] {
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
