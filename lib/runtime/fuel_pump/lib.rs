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
/// The provider must work for any sendable state, including short borrows.
/// In particular, it cannot require static lifetimes to erase the state
/// into a global slot shared by unrelated schedulers.
pub trait FuelLock {
    type Slot<S: Send>: Send + Sync;

    fn occupied<S>(state: S) -> Self::Slot<S>
    where
        S: Send;
    fn with<S, T>(slot: &Self::Slot<S>, edit: impl FnOnce(&mut S) -> T) -> T
    where
        S: Send;
}

/// Use one pump per independently executing instance. The host delegates
/// `Host::refill` to this pump and the executor funds the current request.
/// After `Pending`, check [`Self::request`]. The task may be waiting for
/// I/O instead of credit. Resume the same future to preserve its progress.
///
/// Fuel is cooperative. Synchronous work can continue until the next
/// suspension point. Enforce wall-clock deadlines separately.
pub struct FuelPump<L: FuelLock> {
    slot: L::Slot<FuelState>,
}

impl<L: FuelLock> FuelPump<L> {
    pub fn new() -> Self {
        Self {
            slot: L::occupied(FuelState {
                generation: 0,
                pending: None,
            }),
        }
    }

    fn with<T>(&self, edit: impl FnOnce(&mut FuelState) -> T) -> T {
        L::with(&self.slot, edit)
    }

    /// Dropping this future withdraws its request and any unclaimed credit.
    /// No allowance or waker carries over to the next task.
    pub async fn refill(&self, request: Request) -> Result<NonZeroUsize, PumpError> {
        // Arm withdrawal inside the edit, but keep the guard outside the
        // host lock even if the provider unwinds after installing the wait.
        let mut registration = None;
        self.with(|state| {
            if state.pending.is_some() {
                return Err(PumpError::Busy);
            }
            state.generation = state.generation.checked_add(1).ok_or(PumpError::Overflow)?;
            state.pending = Some(Pending::Waiting {
                request,
                previous: 0,
                waker: None,
            });
            registration = Some(Registration(self));
            Ok(())
        })?;
        let result = poll_fn(|cx| {
            // Waker clone, drop and wake may all reenter the host. Only
            // move wakers while locked. Check credit and arm together.
            let mut waker = Some(cx.waker().clone());
            self.with(|state| {
                let Some(pending) = state.pending.as_mut() else {
                    return Poll::Ready(Err(PumpError::InvalidState));
                };
                match pending {
                    Pending::Waiting { waker: armed, .. } => {
                        mem::swap(armed, &mut waker);
                        Poll::Pending
                    }
                    Pending::Funded(granted) => Poll::Ready(Ok(*granted)),
                }
            })
        })
        .await;
        drop(registration);
        result
    }

    /// Observe the remaining credit bounds. A successful grant invalidates
    /// every ticket for these bounds, including concurrent observations.
    pub fn request(&self) -> Option<FuelTicket<'_, L>> {
        self.with(|state| {
            let Pending::Waiting { request, .. } = state.pending.as_ref()? else {
                return None;
            };
            Some(FuelTicket {
                pump: self,
                generation: state.generation,
                request: *request,
            })
        })
    }

    /// Signal cancellation after publishing it through `Host::cancelled`.
    /// The interpreter checks cancellation on both sides of registration.
    pub fn wake(&self) {
        let mut wake = Notify(None);
        self.with(|state| {
            if let Some(Pending::Waiting { waker, .. }) = state.pending.as_mut() {
                wake.0 = waker.take();
            }
        });
    }
}

impl<L: FuelLock> Default for FuelPump<L> {
    fn default() -> Self {
        Self::new()
    }
}

/// An observation of a single credit request, bound to its issuing pump.
pub struct FuelTicket<'p, L: FuelLock> {
    pump: &'p FuelPump<L>,
    generation: u64,
    request: Request,
}

impl<L: FuelLock> FuelTicket<'_, L> {
    pub const fn request(&self) -> Request {
        self.request
    }

    pub fn grant_minimum(self) -> Result<(), GrantError> {
        let amount = self.request.minimum();
        self.grant(amount)
    }

    pub fn grant_maximum(self) -> Result<(), GrantError> {
        let amount = self.request.maximum();
        self.grant(amount)
    }

    /// Commit a positive grant. A partial grant keeps the task parked.
    /// A failed grant leaves the pump unchanged. Observe it again to retry.
    pub fn grant(self, amount: NonZeroUsize) -> Result<(), GrantError> {
        let mut wake = Notify(None);
        self.pump.with(|state| {
            let pending = state.pending.as_mut().ok_or(GrantError::Stale)?;
            let Pending::Waiting {
                request,
                previous,
                waker,
            } = pending
            else {
                return Err(GrantError::Stale);
            };
            if state.generation != self.generation || *request != self.request {
                return Err(GrantError::Stale);
            }
            let granted = amount.checked_add(*previous).ok_or(GrantError::Overflow)?;
            let Some(balance) = request
                .remaining(amount)
                .map_err(|_| GrantError::Overflow)?
            else {
                wake.0 = waker.take();
                *pending = Pending::Funded(granted);
                return Ok(());
            };
            *request = balance;
            *previous = granted.get();
            Ok(())
        })
    }
}

/// Opaque state protected by the embedder's lock.
struct FuelState {
    generation: u64,
    pending: Option<Pending>,
}

enum Pending {
    Waiting {
        request: Request,
        previous: usize,
        waker: Option<Waker>,
    },
    Funded(NonZeroUsize),
}

/// A committed notification survives unwinding out of the host lock.
struct Notify(Option<Waker>);

impl Drop for Notify {
    fn drop(&mut self) {
        if let Some(waker) = self.0.take() {
            waker.wake();
        }
    }
}

struct Registration<'a, L: FuelLock>(&'a FuelPump<L>);

impl<L: FuelLock> Drop for Registration<'_, L> {
    fn drop(&mut self) {
        // Release the lock before dropping the executor's last waker.
        let mut retired = None;
        self.0.with(|state| retired = state.pending.take());
        drop(retired);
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
