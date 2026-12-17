//! Host-controlled execution and allocation credit for one parked task.
#![no_std]
#![forbid(unsafe_code)]

use core::error::Error;
use core::fmt;
use core::future::poll_fn;
use core::mem;
use core::num::NonZeroUsize;
use core::task::{Poll, Waker};

use climb_credit::{PumpError, Request};

/// A private, inline slot for one pump. Serialize updates and run each
/// closure exactly once. Construction and updates must not allocate.
pub trait FuelLock: Sync {
    fn new(state: FuelState) -> Self;
    fn with<T>(&self, edit: impl FnOnce(&mut FuelState) -> T) -> T;
}

/// Use one pump per independently executing instance. The host delegates
/// `Host::refill` to this pump and the executor funds the current request.
/// After `Pending`, check [`Self::request`]. The task may be waiting for
/// I/O instead of credit. Resume the same future to preserve its progress.
///
/// Fuel is cooperative. Synchronous work can continue until the next
/// suspension point. Enforce wall-clock deadlines separately.
pub struct FuelPump<L> {
    slot: L,
}

impl<L: FuelLock> FuelPump<L> {
    pub fn new() -> Self {
        Self {
            slot: L::new(FuelState {
                generation: 0,
                pending: None,
            }),
        }
    }

    /// Dropping this future withdraws its request and any unclaimed credit.
    /// No allowance or waker carries over to the next task.
    pub async fn refill(&self, request: Request) -> Result<NonZeroUsize, PumpError> {
        if request.minimum > request.maximum {
            return Err(PumpError::InvalidState);
        }
        self.slot.with(|state| {
            if state.pending.is_some() {
                return Err(PumpError::Busy);
            }
            state.generation = state.generation.checked_add(1).ok_or(PumpError::Overflow)?;
            state.pending = Some(Pending {
                credit: Credit::Waiting(request, 0),
                waker: None,
            });
            Ok(())
        })?;
        let _registration = Registration(&self.slot);
        poll_fn(|cx| {
            // Waker clone, drop and wake may all reenter the host. Only
            // move wakers while locked. Check credit and arm together.
            let mut waker = Some(cx.waker().clone());
            self.slot.with(|state| {
                let Some(pending) = state.pending.as_mut() else {
                    return Poll::Ready(Err(PumpError::InvalidState));
                };
                if let Credit::Funded(granted) = pending.credit {
                    return Poll::Ready(Ok(granted));
                }
                mem::swap(&mut pending.waker, &mut waker);
                Poll::Pending
            })
        })
        .await
    }

    /// Observe the remaining credit bounds. A successful grant invalidates
    /// every ticket for these bounds, including concurrent observations.
    pub fn request(&self) -> Option<FuelTicket<'_, L>> {
        self.slot.with(|state| {
            let Credit::Waiting(request, _) = state.pending.as_ref()?.credit else {
                return None;
            };
            Some(FuelTicket {
                slot: &self.slot,
                generation: state.generation,
                request,
            })
        })
    }

    /// Signal cancellation after publishing it through `Host::cancelled`.
    /// The interpreter checks cancellation on both sides of registration.
    pub fn wake(&self) {
        let waker = self.slot.with(|state| state.pending.as_mut()?.waker.take());
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<L: FuelLock> Default for FuelPump<L> {
    fn default() -> Self {
        Self::new()
    }
}

/// An observation of a single credit request, bound to its issuing pump.
pub struct FuelTicket<'p, L> {
    slot: &'p L,
    generation: u64,
    request: Request,
}

impl<L: FuelLock> FuelTicket<'_, L> {
    pub const fn request(&self) -> Request {
        self.request
    }

    /// Commit a positive grant. A partial grant keeps the task parked.
    /// A failed grant has no effect.
    pub fn grant(&self, amount: NonZeroUsize) -> Result<(), GrantError> {
        let waker = self.slot.with(|state| {
            let pending = state.pending.as_mut().ok_or(GrantError::Stale)?;
            let Credit::Waiting(request, previous) = pending.credit else {
                return Err(GrantError::Stale);
            };
            if state.generation != self.generation || request != self.request {
                return Err(GrantError::Stale);
            }
            if amount > request.maximum {
                return Err(GrantError::Overflow);
            }
            let granted = amount.checked_add(previous).ok_or(GrantError::Overflow)?;
            if amount >= request.minimum {
                pending.credit = Credit::Funded(granted);
                return Ok(pending.waker.take());
            }
            let remaining = |bound: NonZeroUsize| {
                bound
                    .get()
                    .checked_sub(amount.get())
                    .and_then(NonZeroUsize::new)
                    .ok_or(GrantError::Overflow)
            };
            let balance = Request {
                resource: request.resource,
                minimum: remaining(request.minimum)?,
                maximum: remaining(request.maximum)?,
            };
            pending.credit = Credit::Waiting(balance, granted.get());
            Ok(None)
        })?;
        if let Some(waker) = waker {
            waker.wake();
        }
        Ok(())
    }
}

/// Opaque state protected by the embedder's lock.
pub struct FuelState {
    generation: u64,
    pending: Option<Pending>,
}

struct Pending {
    credit: Credit,
    waker: Option<Waker>,
}

enum Credit {
    Waiting(Request, usize),
    Funded(NonZeroUsize),
}

struct Registration<'a, L: FuelLock>(&'a L);

impl<L: FuelLock> Drop for Registration<'_, L> {
    fn drop(&mut self) {
        // Release the lock before dropping the executor's last waker.
        drop(self.0.with(|state| state.pending.take()));
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GrantError {
    Stale,
    Overflow,
}

impl fmt::Display for GrantError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stale => f.write_str("fuel request changed or withdrawn"),
            Self::Overflow => f.write_str("fuel grant exceeds available capacity"),
        }
    }
}

impl Error for GrantError {}
