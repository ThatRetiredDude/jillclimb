//! A running store retains its credit across invocations and suspension.
#![no_std]
#![forbid(unsafe_code)]

use core::future::{Future, pending, poll_fn};
use core::mem::size_of;
use core::num::NonZeroUsize;
use core::pin::pin;

use climb_credit::{Limit, Policy, PumpError, Request, Resource, checked_poll};
use willclimb_storage::{Allocation, Buffer, Storage};
use willclimb_value::{Trap, Value};

/// One execution service per independently scheduled store.
pub trait Host: Storage {
    /// Authorize a stepped import or atomic notification before handing it
    /// to the adapter. Pending callbacks belong to outer reentrant calls.
    /// This check must not perform I/O or acquire a reservation.
    fn allow_callback(&self, _pending: usize) -> Result<(), HostError> {
        Ok(())
    }

    fn refill(
        &self,
        _request: Request,
    ) -> impl Future<Output = Result<NonZeroUsize, PumpError>> + Send {
        pending()
    }

    /// An explicit import binding authorizes this service. The completed
    /// call is never replayed while waiting for a subsequent fuel grant.
    /// Bound direct imports here. [`Self::allow_callback`] applies only
    /// to stepped execution.
    fn call(
        &self,
        _key: u32,
        _arguments: &[Value],
        _results: &mut [Value],
    ) -> impl Future<Output = Result<(), HostError>> + Send {
        poll_fn(|_| core::task::Poll::Ready(Err(HostError::Denied)))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostError {
    Denied,
    Failed(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Unlinkable,
    Trap(Trap),
    Exception(usize),
    Exhaustion,
    Allocation,
    Overflow,
    Limit(Resource),
    Pump(PumpError),
    Cancelled,
    InvalidState,
    Argument,
    Host(HostError),
}
impl From<willclimb_types::Error> for Error {
    fn from(_: willclimb_types::Error) -> Self {
        Self::InvalidState
    }
}
impl From<Allocation> for Error {
    fn from(_: Allocation) -> Self {
        Self::Allocation
    }
}
impl From<Trap> for Error {
    fn from(t: Trap) -> Self {
        if t == Trap::InvalidState {
            Self::InvalidState
        } else {
            Self::Trap(t)
        }
    }
}

pub struct Task<'h, H> {
    pub host: &'h H,
    pub policy: Policy,
    fuel: usize,
    phase: Phase,
    memory: usize,
}
impl<'h, H: Host> Task<'h, H> {
    pub const fn new(host: &'h H, policy: Policy) -> Self {
        Self {
            host,
            policy,
            fuel: 0,
            phase: Phase::Executing,
            memory: 0,
        }
    }
    /// During restore, bound verification work and live bytes independently
    /// of the execution balance. Only a completed restore publishes the task.
    pub fn begin_restore(&mut self, fuel: usize, memory: usize) -> Result<(), Error> {
        self.bound(Resource::Fuel, fuel)?;
        self.bound(Resource::MemoryBytes, memory)?;
        self.phase = Phase::Verifying { memory };
        Ok(())
    }
    pub const fn exceeded_saved_memory(&self) -> bool {
        matches!(self.phase, Phase::ExceededSavedMemory)
    }
    /// Do not switch back to execution unless every saved byte is accounted for.
    pub const fn end_restore(&mut self, fuel: usize) -> Option<()> {
        if !matches!(self.phase, Phase::Verifying { memory } if memory == self.memory) {
            return None;
        }
        self.phase = Phase::Executing;
        self.fuel = fuel;
        Some(())
    }
    pub const fn spent(&self) -> usize {
        self.fuel
    }
    pub const fn live(&self) -> usize {
        self.memory
    }

    pub fn bound(&self, resource: Resource, amount: usize) -> Result<(), Error> {
        if self.policy.limit(resource) < Limit::Finite(amount) {
            Err(Error::Limit(resource))
        } else {
            Ok(())
        }
    }

    pub fn check(&self) -> Result<(), Error> {
        if self.host.cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    pub async fn call(&self, key: u32, args: &[Value], dst: &mut [Value]) -> Result<(), Error> {
        self.check()?;
        let result = {
            let mut future = pin!(self.host.call(key, args, dst));
            poll_fn(|cx| {
                checked_poll(
                    || self.check(),
                    || future.as_mut().poll(cx).map_err(Error::Host),
                )
            })
            .await
        };
        // Destructors can publish cancellation too.
        self.check()?;
        result
    }
    async fn admit(&mut self, resource: Resource, total: usize) -> Result<(), Error> {
        self.check()?;
        while let Limit::Finite(n) = self.policy.limit(resource) {
            if total <= n {
                break;
            }
            let minimum = total
                .checked_sub(n)
                .and_then(NonZeroUsize::new)
                .ok_or(Error::InvalidState)?;
            let maximum = usize::MAX
                .checked_sub(n)
                .and_then(NonZeroUsize::new)
                .ok_or(Error::InvalidState)?;
            let grant = {
                let mut future = pin!(self.host.refill(Request {
                    resource,
                    minimum,
                    maximum
                }));
                poll_fn(|cx| {
                    checked_poll(
                        || self.check(),
                        || future.as_mut().poll(cx).map_err(Error::Pump),
                    )
                })
                .await
            };
            self.check()?;
            let amount = grant?;
            self.policy
                .set(resource, Limit::Finite(add(n, amount.get())?));
        }
        Ok(())
    }
    pub async fn charge(&mut self, amount: usize) -> Result<(), Error> {
        let total = add(self.fuel, amount)?;
        if !matches!(self.phase, Phase::Executing) {
            self.bound(Resource::VerifyWork, total)?;
        } else if self.policy.limit(Resource::Fuel) < Limit::Finite(total) {
            self.admit(Resource::Fuel, total).await?;
        }
        self.check()?;
        self.fuel = total;
        Ok(())
    }
    /// Exclusive scratch users track their own live bytes. Check the full
    /// peak, including replacement buffers, without retaining it on return.
    pub async fn charge_scratch(&mut self, work: usize, peak: usize) -> Result<(), Error> {
        self.charge(work).await?;
        if peak != 0 {
            self.admit(Resource::MemoryBytes, add(self.memory, peak)?)
                .await?;
        }
        Ok(())
    }
    pub async fn reserve(&mut self, bytes: usize) -> Result<(), Error> {
        let total = add(self.memory, bytes)?;
        match self.phase {
            Phase::Executing => self.admit(Resource::MemoryBytes, total).await?,
            Phase::Verifying { memory } if total <= memory => self.check()?,
            Phase::Verifying { .. } | Phase::ExceededSavedMemory => {
                // The saved extent is not refillable. Keep this distinct from
                // a host limit on temporary storage when reporting the failure.
                self.phase = Phase::ExceededSavedMemory;
                return Err(Error::InvalidState);
            }
        }
        self.memory = total;
        Ok(())
    }
    pub fn release(&mut self, bytes: usize) -> Result<(), Error> {
        self.memory = sub(self.memory, bytes)?;
        Ok(())
    }
}

enum Phase {
    Executing,
    Verifying { memory: usize },
    ExceededSavedMemory,
}

/// The stored capacity is the extent charged to the guest. Reserving a
/// replacement accounts for the peak where both allocations are live.
pub struct List<H: Storage, T: Send + Sync> {
    buffer: H::Buffer<T>,
    capacity: usize,
}
impl<H: Host, T: Send + Sync> List<H, T> {
    pub fn new(host: &H) -> Self {
        Self {
            buffer: host.buffer(),
            capacity: 0,
        }
    }
    pub fn read(&self) -> &[T] {
        self.buffer.as_ref()
    }
    pub fn write(&mut self) -> &mut [T] {
        self.buffer.as_mut()
    }
    pub const fn capacity(&self) -> usize {
        self.capacity
    }
    pub fn count(&self) -> usize {
        self.read().len()
    }
    pub fn at(&self, i: usize) -> Result<&T, Error> {
        self.read().get(i).ok_or(Error::InvalidState)
    }
    pub fn edit(&mut self, i: usize) -> Result<&mut T, Error> {
        self.write().get_mut(i).ok_or(Error::InvalidState)
    }
    pub fn truncate(&mut self, len: usize) {
        self.buffer.truncate(len)
    }
    pub fn pop(&mut self) -> Result<T, Error> {
        self.buffer.pop().ok_or(Error::InvalidState)
    }
    pub fn take(&mut self) -> Result<T, Trap> {
        self.buffer.pop().ok_or(Trap::InvalidState)
    }
    pub fn put(&mut self, item: T) -> Result<(), Error> {
        if self.count() >= self.capacity {
            return Err(Error::InvalidState);
        }
        self.buffer.push(item).map_err(Error::from)
    }
    pub async fn reserve(&mut self, task: &mut Task<'_, H>, capacity: usize) -> Result<(), Error> {
        if self.capacity >= capacity {
            return Ok(());
        }
        let bytes = mul(capacity, size_of::<T>())?;
        // The host may copy every initialized element during growth.
        task.charge(self.count()).await?;
        task.reserve(bytes).await?;
        if let Err(Allocation) = self.buffer.reserve(capacity) {
            task.release(bytes)?;
            return Err(Error::Allocation);
        }
        task.release(mul(self.capacity, size_of::<T>())?)?;
        self.capacity = capacity;
        Ok(())
    }
    pub async fn room(&mut self, task: &mut Task<'_, H>, n: usize) -> Result<(), Error> {
        let next = add(self.count(), n)?;
        if next > self.capacity {
            self.reserve(task, next.max(self.capacity.saturating_mul(2)))
                .await?;
        }
        Ok(())
    }
    pub async fn push(&mut self, task: &mut Task<'_, H>, item: T) -> Result<(), Error> {
        self.room(task, 1).await?;
        self.put(item)
    }

    /// The sole restore scratch list is discarded before the store is
    /// published. Bound both buffers during growth in addition to all
    /// saved live bytes, including any sections not yet read.
    pub async fn push_restore_scratch(
        &mut self,
        task: &mut Task<'_, H>,
        item: T,
    ) -> Result<(), Error> {
        let Phase::Verifying { memory: saved } = task.phase else {
            return Err(Error::InvalidState);
        };
        if self.count() == self.capacity {
            let next = mul(self.capacity, 2)?.max(1);
            let peak = mul(add(self.capacity, next)?, size_of::<T>())?;
            task.bound(Resource::MemoryBytes, add(saved, peak)?)?;
            task.charge(self.capacity).await?;
            self.buffer.reserve(next)?;
            self.capacity = next;
        }
        self.put(item)
    }
}
impl<H: Host, T: Copy + Send + Sync> List<H, T> {
    pub fn get(&self, i: usize) -> Result<T, Error> {
        self.at(i).copied()
    }
    pub async fn fill(
        &mut self,
        task: &mut Task<'_, H>,
        count: usize,
        value: T,
    ) -> Result<(), Error> {
        self.room(task, count).await?;
        let after = add(self.count(), count)?;
        self.buffer.fill(count, value)?;
        if self.count() != after {
            return Err(Error::InvalidState);
        }
        Ok(())
    }
}
pub fn add(a: usize, b: usize) -> Result<usize, Error> {
    a.checked_add(b).ok_or(Error::Overflow)
}
pub fn sub(a: usize, b: usize) -> Result<usize, Error> {
    a.checked_sub(b).ok_or(Error::InvalidState)
}
pub fn mul(a: usize, b: usize) -> Result<usize, Error> {
    a.checked_mul(b).ok_or(Error::Overflow)
}
pub fn ix(i: u32) -> Result<usize, Error> {
    usize::try_from(i).map_err(|_| Error::Overflow)
}
