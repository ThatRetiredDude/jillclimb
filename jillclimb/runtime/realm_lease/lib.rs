//! Exclusive ownership during a top-level realm operation.
#![no_std]

use core::future::poll_fn;
use core::mem;
use core::sync::atomic::{AtomicBool, Ordering};
use core::task::{Poll, Waker};

use jillclimb_policy::Stop;

/// An inline slot with serialized, allocation-free updates. Invoke each
/// closure exactly once and release the lock before returning.
/// Edits return no value. Ownership and wake obligations stay with
/// the caller, even if the host unwinds after unlocking.
pub trait Lock<T> {
    fn occupied(value: T) -> Self;
    fn with(&self, edit: impl FnOnce(&mut T));
}

/// External registrations have a lifetime independent of the slot.
/// Retire them when discarding guest state or when a terminal failure
/// makes a retained state unusable. These checks run outside the host
/// lock and must never block, allocate or call the guest.
pub trait Owner<T>: Sync {
    type Lock: Lock<Slot<T>> + Sync;

    /// The slot and its publication and retirement hooks have one owner.
    fn slot(&self) -> &Self::Lock;
    /// Poll the executing host and the budget belonging to this state.
    fn poll(&self, state: &mut T) -> Result<(), Stop>;
    fn stopped(&self, state: &T) -> bool;
    fn retire(&self);
}

/// Keep lease transfer and snapshot registration in the same critical
/// section so the next release cannot race past a waiting executor.
pub struct Slot<T> {
    state: Option<Idle<T>>,
    waiter: Option<Waiter>,
}

impl<T> Slot<T> {
    pub const fn new(state: T) -> Self {
        Self {
            state: Some(Idle { live: Some(state) }),
            waiter: None,
        }
    }

    pub fn wake(lock: &impl Lock<Self>) {
        let mut wake = Wake(None);
        lock.with(|slot| wake.0 = slot.disarm());
    }

    fn disarm(&mut self) -> Option<Waker> {
        self.waiter.as_mut()?.waker.take()
    }
}

struct Waiter {
    waker: Option<Waker>,
}

/// Keep the waiter and the hooks for snapshot collection on the same
/// owner. The exclusive lease lasts through export without releasing the
/// slot between checking for blockers and collecting live guest objects.
pub struct SnapshotEdit<'a, T, L: Lock<Slot<T>> + Sync> {
    wait: SnapshotWait<'a, T, L>,
    owner: &'a dyn Owner<T, Lock = L>,
}

impl<'a, T, L: Lock<Slot<T>> + Sync> SnapshotEdit<'a, T, L> {
    pub fn new(owner: &'a dyn Owner<T, Lock = L>) -> Option<Self> {
        Some(Self {
            wait: SnapshotWait::new(owner.slot())?,
            owner,
        })
    }

    /// Keep the registration borrowed until the accepted edit ends.
    /// The readiness check can report cancellation even during a turn.
    pub async fn acquire<E>(
        &mut self,
        mut ready: impl FnMut(Option<SnapshotCheck<'_, '_, T, L>>) -> Result<bool, E>,
    ) -> Result<WriteLease<'_, T, L>, E> {
        let owner = self.owner;
        let lock = self.wait.lock;
        poll_fn(move |cx| {
            let mut lease = ReadLease::acquire(lock, Some(cx.waker().clone()))
                .map(|slot| WriteLease { slot, owner });
            if ready(lease.as_mut().map(SnapshotCheck))?
                && let Some(edit) = lease
            {
                return Poll::Ready(Ok(edit));
            }
            Poll::Pending
        })
        .await
    }
}

/// A readiness callback may inspect the slot but cannot replace, publish
/// or release the write lease under the waiter.
pub struct SnapshotCheck<'s, 'a, T, L: Lock<Slot<T>> + Sync>(&'s mut WriteLease<'a, T, L>);

impl<'s, T, L: Lock<Slot<T>> + Sync> SnapshotCheck<'s, '_, T, L> {
    pub fn inspect(self) -> Result<&'s T, Stop> {
        self.0.inspect()
    }
}

/// One outstanding request. No guest state is retained between polls.
pub struct SnapshotWait<'a, T, L: Lock<Slot<T>>> {
    lock: &'a L,
    marker: core::marker::PhantomData<fn() -> T>,
}

impl<'a, T, L: Lock<Slot<T>>> SnapshotWait<'a, T, L> {
    pub fn new(lock: &'a L) -> Option<Self> {
        let mut wait = None;
        lock.with(|slot| {
            if slot.waiter.is_none() {
                slot.waiter = Some(Waiter { waker: None });
                wait = Some(Self {
                    lock,
                    marker: core::marker::PhantomData,
                });
            }
        });
        wait
    }

    /// Arm before checking readiness. Only a different lease may wake
    /// this request. Cloning or dropping a waker can reenter the host.
    /// The borrowed request cannot replace its own waker while holding a
    /// lease whose release deliberately skips notification.
    pub fn acquire(&mut self, waker: &Waker) -> Option<ReadLease<'_, T, L>> {
        ReadLease::acquire(self.lock, Some(waker.clone()))
    }
}

impl<T, L: Lock<Slot<T>>> Drop for SnapshotWait<'_, T, L> {
    fn drop(&mut self) {
        let mut removed = None;
        self.lock.with(|slot| removed = slot.waiter.take());
        drop(removed);
    }
}

/// A read operation owns the slot but cannot replace, mutate or retire it.
/// An occupied slot holding `None` represents a retired realm.
pub struct ReadLease<'a, T, L: Lock<Slot<T>>> {
    owned: Option<T>,
    notify: bool,
    changes: Changes,
    lock: &'a L,
}

impl<'a, T, L: Lock<Slot<T>>> ReadLease<'a, T, L> {
    pub fn new(lock: &'a L) -> Option<Self> {
        Self::acquire(lock, None)
    }

    // Keep the release obligation outside the host call. The lock
    // can unwind after editing the slot, even before returning a result.
    fn acquire(lock: &'a L, waker: Option<Waker>) -> Option<Self> {
        let mut lease = None;
        let mut next = waker.map(|waker| Waiter { waker: Some(waker) });
        let notify = next.is_none();
        lock.with(|slot| {
            if !notify {
                mem::swap(&mut slot.waiter, &mut next);
            }
            if let Some(idle) = slot.state.as_mut() {
                lease = Some(Self {
                    owned: idle.live.take(),
                    changes: Changes::new(),
                    notify,
                    lock,
                });
                slot.state = None;
            }
        });
        // Dropping a displaced waker may also unwind. Keep ownership
        // until that callback finishes, outside the lock.
        drop(next);
        lease
    }

    pub const fn state(&self) -> Option<&T> {
        self.owned.as_ref()
    }
}

impl<T, L: Lock<Slot<T>>> Drop for ReadLease<'_, T, L> {
    fn drop(&mut self) {
        // Publish retirement before discarding storage outside the
        // lock. If its destructor unwinds, a snapshot still wakes
        // and observes the retired slot.
        let discard = *self.changes.pending.get_mut();
        let mut wake = Wake(None);
        self.lock.with(|slot| {
            slot.state = Some(Idle {
                live: if discard { None } else { self.owned.take() },
            });
            if self.notify {
                wake.0 = slot.disarm();
            }
        });
        if discard {
            self.owned = None;
        }
    }
}

/// An interrupted operation that may have mutated guest state must
/// discard that state before releasing the slot.
pub struct WriteLease<'a, T, L: Lock<Slot<T>> + Sync> {
    slot: ReadLease<'a, T, L>,
    owner: &'a dyn Owner<T, Lock = L>,
}

impl<'a, T, L: Lock<Slot<T>> + Sync> WriteLease<'a, T, L> {
    /// Install cleanup before granting mutable access, including to the budget.
    pub fn new(owner: &'a dyn Owner<T, Lock = L>) -> Option<Self> {
        ReadLease::new(owner.slot()).map(|slot| Self { slot, owner })
    }

    /// Latch cancellation before observing guest state. This grants no
    /// mutation permission and leaves any earlier publication pending.
    pub fn inspect(&mut self) -> Result<&T, Stop> {
        let state = self.slot.owned.as_mut().ok_or(Stop::InvalidState)?;
        self.owner.poll(state)?;
        Ok(state)
    }

    pub fn edit(&mut self) -> Option<(&mut T, &Changes)> {
        Some((self.slot.owned.as_mut()?, &self.slot.changes))
    }

    /// End the edit before polling its state. Only this lease can clear
    /// its marker, and only after the configured host accepts publication.
    pub fn publish(&mut self) -> Result<(), Stop> {
        self.inspect()?;
        *self.slot.changes.pending.get_mut() = false;
        Ok(())
    }
}

impl<T, L: Lock<Slot<T>> + Sync> Drop for WriteLease<'_, T, L> {
    fn drop(&mut self) {
        if *self.slot.changes.pending.get_mut()
            || self
                .slot
                .state()
                .is_some_and(|state| self.owner.stopped(state))
        {
            self.owner.retire();
        }
    }
}

/// Editors can mark an interruption-sensitive change. A shared reference
/// prevents replacing or swapping the marker and stays Send across awaits.
pub struct Changes {
    pending: AtomicBool,
}

impl Changes {
    const fn new() -> Self {
        Self {
            pending: AtomicBool::new(false),
        }
    }

    /// Inspection and clearing require exclusive lease access, after all
    /// marker borrows end. The flag does not synchronize guest state.
    pub fn mark(&self) {
        self.pending.store(true, Ordering::Relaxed);
    }
}

/// An idle slot can still be retired after interruption.
struct Idle<T> {
    live: Option<T>,
}

/// Disarming transfers one notification, even if the host unwinds.
struct Wake(Option<Waker>);

impl Drop for Wake {
    fn drop(&mut self) {
        if let Some(waker) = self.0.take() {
            waker.wake();
        }
    }
}
