//! Exclusive ownership during a top-level realm operation.
#![no_std]

use jillclimb_policy::{Budget, Fault, Host, Stop};

/// An initially occupied slot. Both operations must be atomic with respect
/// to each other. The interpreter owns the state while the slot is vacant,
/// including during suspension. No lock guard lives across an await.
pub trait Lock<T> {
    fn occupied(value: T) -> Self;
    fn acquire(&self) -> Option<T>;
    fn release(&self, value: T);
}

/// External registrations have a lifetime independent of the slot.
/// Retire them when discarding guest state or when a terminal failure
/// makes a retained state unusable. Both checks run outside the host
/// lock and must never block, allocate or call the guest.
pub trait Retirement<T>: Sync {
    fn stopped(&self, state: &T) -> bool;
    fn retire(&self);
}

/// A read operation owns the slot but cannot replace, mutate or retire it.
/// An occupied slot holding `None` represents a retired realm.
pub struct ReadLease<'a, T, L: Lock<Option<T>>> {
    owned: Option<T>,
    lock: &'a L,
}

impl<'a, T, L: Lock<Option<T>>> ReadLease<'a, T, L> {
    // Borrow the transfer before applying `?` and match the resulting
    // lease directly. Intermediate results can duplicate the whole
    // guest state on the native stack.
    pub fn new(lock: &'a L) -> Option<Self> {
        let mut transfer = lock.acquire();
        Some(Self {
            owned: transfer.as_mut()?.take(),
            lock,
        })
    }

    pub const fn state(&self) -> Option<&T> {
        self.owned.as_ref()
    }
}

impl<T, L: Lock<Option<T>>> Drop for ReadLease<'_, T, L> {
    fn drop(&mut self) {
        self.lock.release(self.owned.take());
    }
}

/// An interrupted operation that may have mutated guest state must
/// discard that state before releasing the slot.
pub struct WriteLease<'a, T, L: Lock<Option<T>>> {
    slot: ReadLease<'a, T, L>,
    changes: Changes,
    retirement: &'a dyn Retirement<T>,
}

impl<'a, T, L: Lock<Option<T>>> WriteLease<'a, T, L> {
    /// Install cleanup before granting mutable access, including to the budget.
    pub fn new(lock: &'a L, retirement: &'a dyn Retirement<T>) -> Option<Self> {
        let mut transfer = lock.acquire();
        Some(Self {
            slot: ReadLease {
                owned: transfer.as_mut()?.take(),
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

impl<T, L: Lock<Option<T>>> Drop for WriteLease<'_, T, L> {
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
