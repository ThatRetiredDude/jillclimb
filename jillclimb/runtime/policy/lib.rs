//! Resource accounting shared by compilation, verification and execution.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt::{self, Display, Formatter};
use core::future::{Future, pending, poll_fn};
use core::num::NonZeroUsize;
use core::ops::{Deref, DerefMut};
use core::pin::pin;

use climb_credit::{Entries, checked_poll};
use jillclimb_errors::BytecodeError;
use jillclimb_shared_binding::BindingError;

pub use climb_credit::{Limit, Policy, PumpError, Request, Resource};

// Keep widening const-callable and share the exhaustive forwarding rules with
// provider conversion, whose callback may only run at runtime.
macro_rules! map_host {
    ($fault:expr, $error:ident => $host:expr) => {
        match $fault {
            Self::Host($error) => $host,
            Self::Bytecode(error) => Fault::Bytecode(error),
            Self::SharedBinding(error) => Fault::SharedBinding(error),
            Self::MissingCapability(capability) => Fault::MissingCapability(capability),
            Self::Cancelled => Fault::Cancelled,
            Self::Exhausted(resource) => Fault::Exhausted(resource),
            Self::Capacity => Fault::Capacity,
            Self::Overflow => Fault::Overflow,
            Self::InvalidState => Fault::InvalidState,
            Self::Unsupported => Fault::Unsupported,
        }
    };
}

/// Poll a cancellation signal without granting other runtime capabilities.
/// Wake suspended tasks when the signal changes.
pub trait Cancellation: Sync {
    fn is_cancelled(&self) -> bool;

    /// The default supplies no additional credit. Running hosts forward
    /// the request to their scheduler without exposing other services.
    fn credit(
        &self,
        _request: Request,
    ) -> impl Future<Output = Result<NonZeroUsize, PumpError>> + Send {
        pending()
    }
}

/// Services shared by all host interfaces. Bound source and JSON input
/// and allocator overhead separately from guest storage. When limiting
/// concurrency across realms, hold each service permit until completion
/// and release it if the future is dropped early.
pub trait Host: Sync {
    /// This type affects native stack use even when every host call succeeds.
    /// Keep large diagnostics in host-owned storage and return a small typed
    /// handle. Test the linked client on its actual executor stack, including
    /// polling and dropping suspended operations.
    type Error: Error + Send + 'static;

    /// Polled even when every quota is unlimited. Wake suspended tasks when
    /// requesting cancellation so the interpreter can observe it.
    fn cancelled(&self) -> bool;

    /// Wait for CPU or memory credit from the scheduler. The future owns
    /// the request until granted or dropped. Park without self-waking and
    /// arrange for cancellation to wake a parked task. The default never
    /// supplies credit.
    fn refill(
        &self,
        _request: Request,
    ) -> impl Future<Output = Result<NonZeroUsize, PumpError>> + Send {
        pending()
    }
}

impl<H: Host> Cancellation for H {
    fn is_cancelled(&self) -> bool {
        self.cancelled()
    }

    fn credit(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<NonZeroUsize, PumpError>> + Send {
        self.refill(request)
    }
}

/// One meter for the lifetime of an operation or realm, retained across suspension.
#[derive(Debug)]
pub struct Budget {
    policy: Policy,
    used: Entries<usize>,
    reserved: Entries<usize>,
    stopped: Option<Stop>,
    executing: bool,
}

impl Budget {
    pub fn new(policy: &Policy) -> Self {
        Self {
            policy: policy.clone(),
            used: Entries::uniform(0),
            reserved: Entries::uniform(0),
            stopped: None,
            executing: false,
        }
    }

    /// The realm owns its continuation. Standalone codecs and synchronous
    /// checked primitives have no task to suspend.
    pub const fn start_execution(&mut self) {
        self.executing = true;
    }

    /// Isolate the CPU cost of primary realm setup without detaching live
    /// storage charges or cancellation. Never run guest code in this scope.
    pub const fn host_setup(&mut self) -> HostSetup<'_> {
        let limit = self.policy.limit(Resource::Fuel);
        let spent = self.used(Resource::Fuel);
        self.policy.set(Resource::Fuel, Limit::Unlimited);
        self.used.set(Resource::Fuel, 0);
        HostSetup {
            budget: self,
            limit,
            spent,
        }
    }

    /// Gate entry before allocating frames or changing guest state. Actual
    /// instruction charges are made by the dispatch loop.
    pub async fn enter<H>(&mut self, host: &H) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        pin!(self.admit_fuel(host, 1)).await.map_err(Stop::fault)
    }

    /// In a running task, wait for enough credit to finish a synchronous
    /// stage. The stage must still charge for the work it actually does.
    pub async fn admit_fuel<H>(&mut self, host: &H, amount: usize) -> Result<(), Stop>
    where
        H: Cancellation,
    {
        if self.needs(Resource::Fuel, amount) {
            pin!(self.wait(host, Resource::Fuel, amount)).await?;
        }
        self.poll(host)
    }

    /// Charge one transition of a resumable synchronous algorithm. If it
    /// needs a grant, preserve its cursor and await `enter` before retrying.
    pub fn try_fuel<H>(&mut self, host: &H) -> Result<bool, Stop>
    where
        H: Cancellation,
    {
        if self.needs(Resource::Fuel, 1) {
            self.poll(host)?;
            return Ok(false);
        }
        self.spend(host, Resource::Fuel, 1)?;
        Ok(true)
    }

    /// Settle synchronous work and preflight the next instruction or stage.
    /// No work is replayed if the scheduler parks the current future.
    pub async fn fuel<H>(&mut self, host: &H, amount: usize) -> Result<(), Stop>
    where
        H: Cancellation,
    {
        if self.needs(Resource::Fuel, amount) {
            pin!(self.wait(host, Resource::Fuel, amount)).await?;
        }
        self.spend(host, Resource::Fuel, amount)
    }

    pub async fn charge_fuel<H>(&mut self, host: &H, amount: usize) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        pin!(self.fuel(host, amount)).await.map_err(Stop::fault)
    }

    /// Guest compilation shares the execution schedule. Host compilation
    /// has its own work quotas and must not consume a realm's fuel.
    pub async fn guest_step(&mut self, host: &impl Cancellation) -> Result<(), Stop> {
        if self.executing {
            self.fuel(host, 1).await?;
        }
        Ok(())
    }

    /// Check peak admission before reserving bytes or starting an allocator.
    pub async fn memory<H>(&mut self, host: &H, amount: usize) -> Result<(), Stop>
    where
        H: Cancellation,
    {
        if self.needs(Resource::Fuel, 0) {
            pin!(self.wait(host, Resource::Fuel, 0)).await?;
        }
        if self.needs(Resource::MemoryBytes, amount) {
            pin!(self.wait(host, Resource::MemoryBytes, amount)).await?;
        }
        Ok(())
    }

    const fn needs(&self, resource: Resource, amount: usize) -> bool {
        self.executing
            && matches!(self.policy.limit(resource), Limit::Finite(limit)
                if self.used(resource).saturating_add(amount) > limit)
    }

    async fn wait<H>(&mut self, host: &H, resource: Resource, amount: usize) -> Result<(), Stop>
    where
        H: Cancellation,
    {
        let target = self
            .used(resource)
            .checked_add(amount)
            .ok_or_else(|| self.latch(Stop::Overflow))?;
        while let Limit::Finite(limit) = self.policy.limit(resource) {
            let Some(minimum) = NonZeroUsize::new(target.saturating_sub(limit)) else {
                break;
            };
            self.poll(host)?;
            let grant = {
                let maximum = NonZeroUsize::new(usize::MAX.saturating_sub(limit))
                    .ok_or_else(|| self.latch(Stop::Overflow))?;
                let mut future = pin!(host.credit(Request {
                    resource,
                    minimum,
                    maximum
                }));
                poll_fn(|cx| checked_poll(|| self.poll(host), || future.as_mut().poll(cx).map(Ok)))
                    .await?
            };
            self.poll(host)?;
            let grant = grant.map_err(|cause| {
                self.latch(match cause {
                    PumpError::Busy | PumpError::InvalidState => Stop::InvalidState,
                    PumpError::Overflow => Stop::Overflow,
                })
            })?;
            let next = limit
                .checked_add(grant.get())
                .ok_or_else(|| self.latch(Stop::Overflow))?;
            self.policy.set(resource, Limit::Finite(next));
        }
        Ok(())
    }

    pub const fn policy(&self) -> &Policy {
        &self.policy
    }

    pub const fn used(&self, resource: Resource) -> usize {
        self.used.get(resource)
    }

    /// Inspect the first latched failure without modifying the meter.
    pub const fn status<E>(&self) -> Result<(), Fault<E>> {
        if let Some(stop) = self.stopped {
            Err(stop.fault())
        } else {
            Ok(())
        }
    }

    /// Fail closed when cleanup in a destructor detects inconsistent
    /// state and cannot return an error. Preserve any earlier failure.
    pub fn invalidate(&mut self) {
        self.stopped.get_or_insert(Stop::InvalidState);
    }

    /// Latch cancellation and repeat the first terminal failure.
    pub fn check<H>(&mut self, host: &H) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        self.poll(host).map_err(Stop::fault)
    }

    /// Poll before selecting a synchronous grant. A denial is the first
    /// failure. On success, poll again before publishing guest state.
    /// The caller supplies the capability-specific predicate.
    pub fn check_grant(
        &mut self,
        cancellation: &impl Cancellation,
        capability: Capability,
        granted: impl FnOnce() -> bool,
    ) -> Result<(), Fault<Infallible>> {
        self.poll(cancellation).map_err(Stop::fault)?;
        if !granted() {
            return Err(Fault::MissingCapability(capability));
        }
        self.poll(cancellation).map_err(Stop::fault)
    }

    /// Charge before doing work or reserving storage. A failed charge is atomic.
    pub fn charge<H>(
        &mut self,
        host: &H,
        resource: Resource,
        amount: usize,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        self.spend(host, resource, amount).map_err(Stop::fault)
    }

    /// Charge synchronous work without carrying storage or service errors
    /// through the caller's stack. Even a zero charge polls cancellation.
    pub fn spend<H>(&mut self, host: &H, resource: Resource, amount: usize) -> Result<(), Stop>
    where
        H: Cancellation,
    {
        let next = self.projected(host, resource, amount)?;
        self.used.set(resource, next);
        Ok(())
    }

    /// Check a required charge before preparing its inputs. Returns the
    /// projected usage and latches failure. Success reserves no resources.
    pub fn check_charge<H>(
        &mut self,
        host: &H,
        resource: Resource,
        amount: usize,
    ) -> Result<usize, Fault<H::Error>>
    where
        H: Host,
    {
        self.projected(host, resource, amount).map_err(Stop::fault)
    }

    /// Plan replacement of a buffer whose current storage is already charged.
    /// Try doubling capacity. If peak memory is tight, halve the spare
    /// capacity until it fits to avoid copying the buffer on every append.
    /// Representation limits still fall back to the exact requirement.
    /// Call [`Self::storage`] to reserve the bytes before using the size.
    pub fn growth<T, E>(
        &mut self,
        current: usize,
        required: usize,
        bound: usize,
    ) -> Result<usize, Fault<E>> {
        self.status()?;
        if required > bound || current > bound {
            return Err(self.stop(Stop::Overflow));
        }
        if required <= current {
            return Ok(current);
        }
        let check = |slots| self.after_charge(Resource::MemoryBytes, storage_bytes::<T>(slots)?);
        if let Some(mut capacity) = current.checked_mul(2)
            && capacity <= bound
        {
            while capacity > required {
                match check(capacity) {
                    Ok(_) => return Ok(capacity),
                    Err(Stop::Exhausted(Resource::MemoryBytes)) => {
                        capacity = required.midpoint(capacity);
                    }
                    Err(Stop::Overflow) => break,
                    Err(stop) => return Err(self.stop(stop)),
                }
            }
        }
        // Storage will wait for the minimum replacement to fit.
        if let Err(stop) = check(required)
            && !(self.executing && stop == Stop::Exhausted(Resource::MemoryBytes))
        {
            return Err(self.stop(stop));
        }
        Ok(required)
    }

    /// Count live resources until the guard drops, including while a future
    /// is suspended. Commit with [`Reservation::keep`] when ownership moves.
    pub fn reserve<H>(
        &mut self,
        host: &H,
        resource: Resource,
        amount: usize,
    ) -> Result<Reservation<'_>, Fault<H::Error>>
    where
        H: Host,
    {
        self.reserve_live(host, resource, amount)
            .map_err(Stop::fault)
    }

    /// Reserve live units with a compact terminal cause. Admission only
    /// polls cancellation. It cannot return a storage or service error.
    pub fn reserve_live<H>(
        &mut self,
        host: &H,
        resource: Resource,
        amount: usize,
    ) -> Result<Reservation<'_>, Stop>
    where
        H: Cancellation,
    {
        if !resource.is_live() {
            return Err(self.latch(Stop::InvalidState));
        }
        let previous = self.reserved.get(resource);
        let mut guard = Reservation {
            budget: self,
            resource,
            amount: 0,
            previous,
        };
        guard.grow_live(host, amount)?;
        Ok(guard)
    }

    /// Return a live charge. Cleanup remains possible even after termination.
    pub fn release<E>(&mut self, resource: Resource, amount: usize) -> Result<(), Fault<E>> {
        if !resource.is_live() {
            return Err(self.stop(Stop::InvalidState));
        }
        let Some(next) = self.used(resource).checked_sub(amount) else {
            return Err(self.stop(Stop::InvalidState));
        };
        if next < self.reserved.get(resource) {
            return Err(self.stop(Stop::InvalidState));
        }
        self.used.set(resource, next);
        Ok(())
    }

    /// The host service owns admission and concurrency. Poll cancellation
    /// on both sides of each host poll, including polls which return pending.
    pub async fn host_call<H, F, T, E>(
        &mut self,
        host: &H,
        start: impl FnOnce() -> F + Send,
    ) -> Result<T, Fault<E>>
    where
        H: Cancellation,
        E: Error + Send + 'static,
        F: Future<Output = Result<T, E>> + Send,
    {
        pin!(self.admit_fuel(host, 0)).await.map_err(Stop::fault)?;
        let result = pin!(poll_request(host, start)).await;
        self.finish_request(host, result)
    }

    /// The request may borrow this budget to allocate interpreter results.
    /// Complete both ordinary and metered calls after dropping the request.
    pub fn finish_request<H, T, E>(
        &mut self,
        host: &H,
        result: Result<T, Fault<E>>,
    ) -> Result<T, Fault<E>>
    where
        H: Cancellation,
    {
        if matches!(result, Err(Fault::Cancelled)) {
            return Err(self.stop(Stop::Cancelled));
        }
        // Latch cancellation from the request's destructor even after a
        // refusal. An error accepted before cleanup remains the first cause.
        let cleanup = self.poll(host);
        if result.is_ok() {
            cleanup.map_err(Stop::fault)?;
        }
        result
    }

    /// Meter a purpose-specific service supplied by the caller. The host must
    /// expose the same stable, initialized slice through both views. Contents
    /// are unspecified. The caller must initialize guest data before use.
    ///
    /// Keep the reservation alive as long as the buffer, or transfer and
    /// later release its charge. On growth, count both buffers until the old
    /// buffer has been freed.
    pub async fn storage<H, F, T, B, E>(
        &mut self,
        host: &H,
        slots: usize,
        start: impl FnOnce() -> F + Send,
    ) -> Result<(B, Reservation<'_>), Fault<E>>
    where
        H: Cancellation,
        E: Error + Send + 'static,
        F: Future<Output = Result<B, E>> + Send,
        B: AsRef<[T]> + AsMut<[T]>,
    {
        let bytes = storage_bytes::<T>(slots).map_err(|stop| self.stop(stop))?;
        pin!(self.memory(host, bytes)).await.map_err(Stop::fault)?;
        let mut guard = self
            .reserve_live(host, Resource::MemoryBytes, bytes)
            .map_err(Stop::fault)?;
        let mut buffer = pin!(guard.host_call(host, start)).await?;
        let read = buffer.as_ref();
        guard.poll(host).map_err(Stop::fault)?;
        if read.len() != slots {
            return Err(Fault::Capacity);
        }
        let ptr = read.as_ptr();
        let write = buffer.as_mut();
        guard.poll(host).map_err(Stop::fault)?;
        if write.len() != slots || (slots != 0 && write.as_ptr() != ptr) {
            return Err(Fault::Capacity);
        }
        Ok((buffer, guard))
    }

    /// Check cancellation without charging work. After a terminal failure,
    /// repeat its original cause without calling the host again.
    pub fn poll<H>(&mut self, host: &H) -> Result<(), Stop>
    where
        H: Cancellation,
    {
        if let Some(stop) = self.stopped {
            return Err(stop);
        }
        if host.is_cancelled() {
            self.stopped = Some(Stop::Cancelled);
            return Err(Stop::Cancelled);
        }
        Ok(())
    }

    /// Return the usage a charge would require without reserving anything.
    /// Like spending, this polls cancellation and latches a terminal failure.
    pub fn projected<H>(
        &mut self,
        host: &H,
        resource: Resource,
        amount: usize,
    ) -> Result<usize, Stop>
    where
        H: Cancellation,
    {
        self.poll(host)?;
        // Synchronous helpers run to the next resumable boundary. Preserve
        // their full cost there, even if one indivisible step crossed it.
        if self.executing && resource == Resource::Fuel {
            return self
                .used(resource)
                .checked_add(amount)
                .ok_or_else(|| self.latch(Stop::Overflow));
        }
        self.after_charge(resource, amount)
            .map_err(|stop| self.latch(stop))
    }

    fn after_charge(&self, resource: Resource, amount: usize) -> Result<usize, Stop> {
        let next = self
            .used(resource)
            .checked_add(amount)
            .ok_or(Stop::Overflow)?;
        if let Limit::Finite(limit) = self.policy.limit(resource)
            && next > limit
        {
            return Err(Stop::Exhausted(resource));
        }
        Ok(next)
    }

    fn latch(&mut self, stop: Stop) -> Stop {
        *self.stopped.get_or_insert(stop)
    }

    fn stop<E>(&mut self, stop: Stop) -> Fault<E> {
        self.latch(stop).fault()
    }
}

/// Restore the guest CPU allowance even when an allocation future is dropped.
#[must_use]
pub struct HostSetup<'a> {
    budget: &'a mut Budget,
    limit: Limit,
    spent: usize,
}

impl HostSetup<'_> {
    pub const fn budget(&mut self) -> &mut Budget {
        self.budget
    }
}

impl Drop for HostSetup<'_> {
    fn drop(&mut self) {
        self.budget.policy.set(Resource::Fuel, self.limit);
        self.budget.used.set(Resource::Fuel, self.spent);
    }
}

/// A reservation can only be refunded through its guard. Nested guards
/// release in reverse order and do not roll back charges for work performed.
#[derive(Debug)]
#[must_use]
pub struct Reservation<'a> {
    budget: &'a mut Budget,
    resource: Resource,
    amount: usize,
    previous: usize,
}

impl Reservation<'_> {
    /// Live bytes managed by this guard, excluding enclosing reservations.
    pub const fn storage_bytes(&self) -> Option<usize> {
        if matches!(self.resource, Resource::MemoryBytes) {
            Some(self.amount)
        } else {
            None
        }
    }

    /// Add a purpose-specific buffer to this memory reservation. On failure
    /// or cancellation only the new request is rolled back.
    pub async fn extend_storage<H, F, T, B, E>(
        &mut self,
        host: &H,
        slots: usize,
        start: impl FnOnce() -> F + Send,
    ) -> Result<B, Fault<E>>
    where
        H: Cancellation,
        E: Error + Send + 'static,
        F: Future<Output = Result<B, E>> + Send,
        B: AsRef<[T]> + AsMut<[T]>,
    {
        if self.resource != Resource::MemoryBytes {
            return Err(self.budget.stop(Stop::InvalidState));
        }
        let (buffer, mut inner) = pin!(self.budget.storage(host, slots, start)).await?;
        let Some(total) = self.amount.checked_add(inner.amount) else {
            return Err(inner.stop(Stop::Overflow));
        };
        // Transfer protection from the inner guard without refunding any bytes.
        let protected = inner.reserved.get(self.resource);
        inner.keep();
        self.budget.reserved.set(self.resource, protected);
        self.amount = total;
        Ok(buffer)
    }

    /// Take responsibility for a nested operation's already charged storage.
    /// Claim exactly the bytes that operation transferred with `keep`.
    /// The live count and all work charges are unchanged.
    pub fn reclaim_storage<E>(&mut self, bytes: usize) -> Result<(), Fault<E>> {
        if self.resource != Resource::MemoryBytes {
            return Err(self.stop(Stop::InvalidState));
        }
        let Some(amount) = self.amount.checked_add(bytes) else {
            return Err(self.stop(Stop::Overflow));
        };
        let Some(reserved) = self.previous.checked_add(amount) else {
            return Err(self.stop(Stop::Overflow));
        };
        if reserved > self.budget.used(Resource::MemoryBytes) {
            return Err(self.stop(Stop::InvalidState));
        }
        self.budget.reserved.set(Resource::MemoryBytes, reserved);
        self.amount = amount;
        Ok(())
    }

    /// Add units to this guard before requesting additional storage.
    pub fn grow<H>(&mut self, host: &H, amount: usize) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        self.grow_live(host, amount).map_err(Stop::fault)
    }

    fn grow_live<H>(&mut self, host: &H, amount: usize) -> Result<(), Stop>
    where
        H: Cancellation,
    {
        let Some(next) = self.amount.checked_add(amount) else {
            return Err(self.budget.latch(Stop::Overflow));
        };
        let Some(reserved) = self.previous.checked_add(next) else {
            return Err(self.budget.latch(Stop::Overflow));
        };
        self.budget.spend(host, self.resource, amount)?;
        self.budget.reserved.set(self.resource, reserved);
        self.amount = next;
        Ok(())
    }

    /// Return units after storage is freed. Works even on a stopped budget.
    pub fn shrink<E>(&mut self, amount: usize) -> Result<(), Fault<E>> {
        self.refund(amount).map_err(|stop| self.budget.stop(stop))
    }

    /// Transfer the charge to the caller. Release it when storage is freed.
    pub fn keep(mut self) {
        self.amount = 0;
    }

    fn refund(&mut self, amount: usize) -> Result<(), Stop> {
        let next = self.amount.checked_sub(amount).ok_or(Stop::InvalidState)?;
        let reserved = self.previous.checked_add(next).ok_or(Stop::InvalidState)?;
        let used = self
            .budget
            .used(self.resource)
            .checked_sub(amount)
            .ok_or(Stop::InvalidState)?;
        if used < reserved {
            return Err(Stop::InvalidState);
        }
        self.budget.reserved.set(self.resource, reserved);
        self.budget.used.set(self.resource, used);
        self.amount = next;
        Ok(())
    }
}

impl Deref for Reservation<'_> {
    type Target = Budget;

    fn deref(&self) -> &Budget {
        self.budget
    }
}

impl DerefMut for Reservation<'_> {
    fn deref_mut(&mut self) -> &mut Budget {
        self.budget
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        // A protected reservation cannot be released through Budget. If
        // a caller replaced the entire meter, fail closed on underflow.
        if let Err(stop) = self.refund(self.amount) {
            self.budget.stopped.get_or_insert(stop);
        }
    }
}

/// Terminal budget failures. No host operation can produce a payload here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stop {
    Cancelled,
    Exhausted(Resource),
    Overflow,
    InvalidState,
}

impl Stop {
    /// Preserve the exact terminal cause at a host-facing boundary.
    pub const fn fault<E>(self) -> Fault<E> {
        match self {
            Self::Cancelled => Fault::Cancelled,
            Self::Exhausted(resource) => Fault::Exhausted(resource),
            Self::Overflow => Fault::Overflow,
            Self::InvalidState => Fault::InvalidState,
        }
    }
}

impl Display for Stop {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.fault::<Infallible>(), f)
    }
}

impl Error for Stop {}

/// Interpreter failures bypass guest exception handling.
#[derive(Debug, Eq, PartialEq)]
pub enum Fault<E> {
    Host(E),
    Bytecode(BytecodeError),
    SharedBinding(BindingError),
    MissingCapability(Capability),
    Cancelled,
    Exhausted(Resource),
    Capacity,
    Overflow,
    InvalidState,
    Unsupported,
}

impl<E> Fault<E> {
    /// Convert a provider's own error at a composition boundary. Interpreter
    /// failures pass through without calling the host conversion.
    pub fn map_host<F>(self, map: impl FnOnce(E) -> F) -> Fault<F> {
        map_host!(self, error => Fault::Host(map(error)))
    }
}

impl Fault<Infallible> {
    /// Forward a synchronous failure at a boundary that also admits host
    /// errors. Pure inner operations need no space for the host's payload.
    pub const fn widen<E>(self) -> Fault<E> {
        map_host!(self, never => match never {})
    }
}

impl<E> Display for Fault<E> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Host(_) => f.write_str("host failure"),
            Self::Bytecode(error) => error.fmt(f),
            Self::SharedBinding(error) => error.fmt(f),
            Self::MissingCapability(capability) => {
                write!(f, "missing host capability: {capability:?}")
            }
            Self::Cancelled => f.write_str("cancelled"),
            Self::Exhausted(resource) => write!(f, "resource exhausted: {resource:?}"),
            Self::Capacity => f.write_str("invalid host storage capacity"),
            Self::Overflow => f.write_str("representation bound exceeded"),
            Self::InvalidState => f.write_str("invalid interpreter state"),
            Self::Unsupported => f.write_str("unsupported operation"),
        }
    }
}

impl<E: Error + 'static> Error for Fault<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Host(error) => Some(error),
            Self::Bytecode(error) => Some(error),
            Self::SharedBinding(error) => Some(error),
            Self::MissingCapability(_)
            | Self::Cancelled
            | Self::Exhausted(_)
            | Self::Capacity
            | Self::Overflow
            | Self::InvalidState
            | Self::Unsupported => None,
        }
    }
}

/// Names a required service in a denial. The name conveys no authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capability {
    Clock,
    ModuleLoader,
    Random,
    Extension,
    StringCompilation,
    SecondaryRealms,
    SharedMemory,
    AtomicWait,
}

fn storage_bytes<T>(slots: usize) -> Result<usize, Stop> {
    let bytes = slots.checked_mul(size_of::<T>()).ok_or(Stop::Overflow)?;
    isize::try_from(bytes).map_err(|_| Stop::Overflow)?;
    Ok(bytes)
}

/// Keep checking cancellation while the host has exclusive access to a meter.
pub async fn poll_request<H, F, T, E>(
    host: &H,
    start: impl FnOnce() -> F + Send,
) -> Result<T, Fault<E>>
where
    H: Cancellation,
    F: Future<Output = Result<T, E>> + Send,
{
    let mut request = pin!(start());
    poll_fn(|cx| {
        checked_poll(
            || {
                if host.is_cancelled() {
                    Err(Fault::Cancelled)
                } else {
                    Ok(())
                }
            },
            || request.as_mut().poll(cx).map_err(Fault::Host),
        )
    })
    .await
}
