//! Exclusive ownership during a top-level realm operation.
#![no_std]

use core::mem;
use core::task::Waker;

use jillclimb_policy::{Budget, Fault, Host, Stop};

/// An inline slot with serialized, allocation-free updates. Invoke each
/// closure exactly once and release the lock before returning.
pub trait Lock<T> {
    fn occupied(value: T) -> Self;
    fn with<R>(&self, edit: impl FnOnce(&mut T) -> R) -> R;
}

/// External registrations have a lifetime independent of the slot.
/// Retire them when discarding guest state or when a terminal failure
/// makes a retained state unusable. Both checks run outside the host
/// lock and must never block, allocate or call the guest.
pub trait Retirement<T>: Sync {
    fn stopped(&self, state: &T) -> bool;
    fn retire(&self);
}

/// Keep lease transfer and snapshot registration in the same critical
/// section so the next release cannot race past a waiting executor.
pub struct Slot<T> {
    state: Option<Idle<T>>,
    waiting: bool,
    waker: Option<Waker>,
}

impl<T> Slot<T> {
    pub const fn new(state: T) -> Self {
        Self {
            state: Some(Idle { live: Some(state) }),
            waiting: false,
            waker: None,
        }
    }

    pub fn wake(lock: &impl Lock<Self>) {
        if let Some(waker) = lock.with(|slot| slot.waker.take()) {
            waker.wake();
        }
    }
}

/// One outstanding request. No guest state is retained between polls.
pub struct SnapshotWait<'a, T, L: Lock<Slot<T>>> {
    lock: &'a L,
    marker: core::marker::PhantomData<fn() -> T>,
}

impl<'a, T, L: Lock<Slot<T>>> SnapshotWait<'a, T, L> {
    pub fn new(lock: &'a L) -> Option<Self> {
        if lock.with(|slot| mem::replace(&mut slot.waiting, true)) {
            return None;
        }
        Some(Self {
            lock,
            marker: core::marker::PhantomData,
        })
    }

    /// Arm before checking readiness. Only a different lease may wake
    /// this request. Cloning or dropping a waker can reenter the host.
    pub fn acquire(&self, waker: &Waker) -> Option<ReadLease<'_, T, L>> {
        let mut next = Some(waker.clone());
        let mut transfer = self.lock.with(|slot| {
            mem::swap(&mut slot.waker, &mut next);
            slot.state.take()
        });
        Some(ReadLease {
            owned: transfer.as_mut()?.live.take(),
            lock: self.lock,
            notify: false,
        })
    }
}

impl<T, L: Lock<Slot<T>>> Drop for SnapshotWait<'_, T, L> {
    fn drop(&mut self) {
        drop(self.lock.with(|slot| {
            slot.waiting = false;
            slot.waker.take()
        }));
    }
}

/// A read operation owns the slot but cannot replace, mutate or retire it.
/// An occupied slot holding `None` represents a retired realm.
pub struct ReadLease<'a, T, L: Lock<Slot<T>>> {
    owned: Option<T>,
    notify: bool,
    lock: &'a L,
}

impl<'a, T, L: Lock<Slot<T>>> ReadLease<'a, T, L> {
    // Borrow the transfer before applying `?` and match the resulting
    // lease directly. Intermediate results can duplicate the whole
    // guest state on the native stack.
    pub fn new(lock: &'a L) -> Option<Self> {
        let mut transfer = lock.with(|slot| slot.state.take());
        Some(Self {
            owned: transfer.as_mut()?.live.take(),
            notify: true,
            lock,
        })
    }

    /// Transfer exclusive access without exposing a boundary to another turn.
    pub fn into_write(self, retirement: &'a dyn Retirement<T>) -> WriteLease<'a, T, L> {
        WriteLease {
            slot: self,
            changes: Changes { pending: false },
            retirement,
        }
    }

    pub const fn state(&self) -> Option<&T> {
        self.owned.as_ref()
    }
}

impl<T, L: Lock<Slot<T>>> Drop for ReadLease<'_, T, L> {
    fn drop(&mut self) {
        let waker = self.lock.with(|slot| {
            slot.state = Some(Idle {
                live: self.owned.take(),
            });
            if self.notify { slot.waker.take() } else { None }
        });
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// An interrupted operation that may have mutated guest state must
/// discard that state before releasing the slot.
pub struct WriteLease<'a, T, L: Lock<Slot<T>>> {
    slot: ReadLease<'a, T, L>,
    changes: Changes,
    retirement: &'a dyn Retirement<T>,
}

impl<'a, T, L: Lock<Slot<T>>> WriteLease<'a, T, L> {
    /// Install cleanup before granting mutable access, including to the budget.
    pub fn new(lock: &'a L, retirement: &'a dyn Retirement<T>) -> Option<Self> {
        let mut transfer = lock.with(|slot| slot.state.take());
        Some(Self {
            slot: ReadLease {
                owned: transfer.as_mut()?.live.take(),
                notify: true,
                lock,
            },
            changes: Changes { pending: false },
            retirement,
        })
    }

    pub fn edit(&mut self) -> Option<(&mut T, &mut Changes)> {
        Some((self.slot.owned.as_mut()?, &mut self.changes))
    }
}

impl<T, L: Lock<Slot<T>>> Drop for WriteLease<'_, T, L> {
    fn drop(&mut self) {
        if self.changes.pending
            || self
                .slot
                .state()
                .is_some_and(|state| self.retirement.stopped(state))
        {
            self.retirement.retire();
        }
        if self.changes.pending {
            self.slot.owned = None;
        }
    }
}

/// The realm may publish marked changes only after checking its budget.
pub struct Changes {
    pending: bool,
}

impl Changes {
    pub const fn mark(&mut self) {
        self.pending = true;
    }

    pub fn publish<H>(&mut self, host: &H, budget: &mut Budget) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        self.publish_compact(host, budget).map_err(Stop::fault)
    }

    /// Synchronous publication can only fail with a terminal budget stop.
    pub fn publish_compact<H>(&mut self, host: &H, budget: &mut Budget) -> Result<(), Stop>
    where
        H: Host,
    {
        budget.poll(host)?;
        self.pending = false;
        Ok(())
    }
}

/// An idle slot can still be retired after interruption.
struct Idle<T> {
    live: Option<T>,
}
