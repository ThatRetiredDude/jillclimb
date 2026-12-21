//! Resource accounting shared by compilation, verification and execution.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt::{self, Display, Formatter};
use core::future::{Future, pending, poll_fn};
use core::marker::PhantomData;
use core::num::{NonZeroU64, NonZeroUsize};
use core::ops::{Deref, DerefMut};
use core::pin::pin;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use climb_credit::{Entries, checked_poll};
use jillclimb_errors::BytecodeError;
use jillclimb_shared_binding::BindingError;

pub use climb_credit::{
    ExcessGrant, Limit, Policy, PumpError, Refillable, Request, Resource, live,
};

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
pub struct Budget<T: ?Sized = [()]> {
    policy: Policy,
    used: Entries<usize>,
    reserved: Entries<usize>,
    stopped: Option<Stop>,
    executing: bool,
    account: Option<Account>,
    // An unsized borrow cannot replace an account behind its live guards.
    _tail: T,
}

/// Backing storage for a budget. The zero-length array unsizes to a
/// slice when borrowed, without allocation or extra stored bytes.
pub type OwnedBudget = Budget<[(); 0]>;

impl OwnedBudget {
    pub fn new(policy: &Policy) -> Self {
        Self {
            policy: policy.clone(),
            used: Entries::uniform(0),
            reserved: Entries::uniform(0),
            stopped: None,
            executing: false,
            account: None,
            _tail: [],
        }
    }

    /// The realm owns its continuation. Standalone codecs and synchronous
    /// checked primitives have no task to suspend.
    pub const fn start_execution(&mut self) {
        self.executing = true;
    }

    /// Isolate the CPU cost of primary realm setup without detaching live
    /// storage charges or cancellation. Never run guest code in this scope.
    /// A forgotten setup capability must never uncap its originating budget.
    pub fn host_setup(&mut self) -> HostSetup<'_> {
        Budget::setup(self)
    }

    /// Keep setup authority with the caller while guards borrow the account.
    pub fn authorize_setup(&mut self) -> (&mut Budget, SetupAuthority<'_>) {
        let authority = SetupAuthority {
            address: core::ptr::from_ref(self).addr(),
            owner: PhantomData,
        };
        (self, authority)
    }
}

impl Deref for OwnedBudget {
    type Target = Budget;

    fn deref(&self) -> &Self::Target {
        self
    }
}

impl DerefMut for OwnedBudget {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self
    }
}

impl Budget {
    /// Identify this meter for live charges that outlast their borrow.
    /// Only the meter can choose the serial associated with its balances.
    pub fn account(&mut self) -> Option<Account> {
        // One private issuer for all meters, independent of the embedding
        // host type. This counter publishes no data. Never wrap on exhaustion.
        static NEXT: AtomicU64 = AtomicU64::new(u64::MAX);
        if self.account.is_none() {
            let serial = NEXT
                .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
                .ok()?;
            self.account = Some(Account(NonZeroU64::new(serial)?));
        }
        self.account
    }

    fn setup(&mut self) -> HostSetup<'_> {
        let mut setup = OwnedBudget {
            policy: self.policy.clone(),
            used: self.used.clone(),
            reserved: self.reserved.clone(),
            stopped: self.stopped,
            executing: self.executing,
            account: self.account.take(),
            _tail: [],
        };
        setup.policy.set(Resource::Fuel, Limit::Unlimited);
        setup.used.set(Resource::Fuel, 0);
        // Failure to return the working balances makes execution invalid.
        self.stopped.get_or_insert(Stop::InvalidState);
        HostSetup {
            budget: self,
            setup,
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
        if self.needs(Refillable::Fuel, amount) {
            pin!(self.wait(host, Refillable::Fuel, amount)).await?;
        }
        self.poll(host)
    }

    /// Charge one transition of a resumable synchronous algorithm. If it
    /// needs a grant, preserve its cursor and await `enter` before retrying.
    pub fn try_fuel<H>(&mut self, host: &H) -> Result<bool, Stop>
    where
        H: Cancellation,
    {
        if self.needs(Refillable::Fuel, 1) {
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
        if self.needs(Refillable::Fuel, amount) {
            pin!(self.wait(host, Refillable::Fuel, amount)).await?;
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
        if self.needs(Refillable::Fuel, 0) {
            pin!(self.wait(host, Refillable::Fuel, 0)).await?;
        }
        if self.needs(Refillable::MemoryBytes, amount) {
            pin!(self.wait(host, Refillable::MemoryBytes, amount)).await?;
        }
        Ok(())
    }

    const fn needs(&self, kind: Refillable, amount: usize) -> bool {
        let resource = kind.resource();
        self.executing
            && matches!(self.policy.limit(resource), Limit::Finite(limit)
                if self.used(resource).saturating_add(amount) > limit)
    }

    async fn wait<H>(&mut self, host: &H, kind: Refillable, amount: usize) -> Result<(), Stop>
    where
        H: Cancellation,
    {
        let resource = kind.resource();
        let target = self
            .used(resource)
            .checked_add(amount)
            .ok_or_else(|| self.latch(Stop::Overflow))?;
        while let Limit::Finite(limit) = self.policy.limit(resource) {
            let Some(request) = Request::shortfall(kind, limit, target) else {
                break;
            };
            self.poll(host)?;
            let grant = {
                let mut cleanup = RequestScope::new(self, host);
                let mut future = pin!(host.credit(request));
                poll_fn(|cx| checked_poll(|| cleanup.check(), || future.as_mut().poll(cx).map(Ok)))
                    .await?
            };
            if let Some(stop) = self.stopped {
                return Err(stop);
            }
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
    pub fn reserve<H, U>(
        &mut self,
        host: &H,
        unit: U,
        amount: usize,
    ) -> Result<Reservation<'_, U>, Fault<H::Error>>
    where
        H: Host,
        U: live::Unit,
    {
        self.reserve_live(host, unit, amount).map_err(Stop::fault)
    }

    /// Reserve live units with a compact terminal cause. Admission only
    /// polls cancellation. It cannot return a storage or service error.
    pub fn reserve_live<H, U>(
        &mut self,
        host: &H,
        unit: U,
        amount: usize,
    ) -> Result<Reservation<'_, U>, Stop>
    where
        H: Cancellation,
        U: live::Unit,
    {
        let mut guard = Reservation {
            budget: self,
            unit,
            amount: 0,
        };
        guard.grow_live(host, amount)?;
        Ok(guard)
    }

    /// Return a live charge. Cleanup remains possible even after termination.
    pub fn release<E>(&mut self, unit: impl live::Unit, amount: usize) -> Result<(), Fault<E>> {
        let resource = unit.resource();
        let Some(next) = self.after_release(resource, amount) else {
            return Err(self.stop(Stop::InvalidState));
        };
        self.used.set(resource, next);
        Ok(())
    }

    /// Prepare a storage refund where host storage must retire before a
    /// transfer commits. Dropping the receipt leaves the balance unchanged.
    pub fn memory_refund(&mut self, bytes: usize) -> Result<MemoryRefund<'_>, Fault<Infallible>> {
        let Some(remaining) = self.after_release(Resource::MemoryBytes, bytes) else {
            return Err(self.stop(Stop::InvalidState));
        };
        Ok(MemoryRefund {
            budget: self,
            remaining,
        })
    }

    /// Monitor delivery must leave pending job reservations untouched.
    pub fn has_committed_job(&self) -> bool {
        self.after_release(Resource::Jobs, 1).is_some()
    }

    fn after_release(&self, resource: Resource, amount: usize) -> Option<usize> {
        let next = self.used(resource).checked_sub(amount)?;
        (next >= self.reserved.get(resource)).then_some(next)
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
        if self.needs(Refillable::Fuel, 0) {
            pin!(self.wait(host, Refillable::Fuel, 0))
                .await
                .map_err(Stop::fault)?;
        }
        self.poll(host).map_err(Stop::fault)?;
        // Own the result before the request and its final cancellation poll
        // drop. A block result can leak if either destructor unwinds.
        let result;
        {
            let mut cleanup = RequestScope::new(self, host);
            let mut request = pin!(start());
            result = poll_fn(|cx| {
                checked_poll(
                    || cleanup.check().map_err(Stop::fault),
                    || request.as_mut().poll(cx).map_err(Fault::Host),
                )
            })
            .await;
        }
        // Latch cancellation from the request's destructor even after a
        // refusal. An error accepted before cleanup remains the first cause.
        if result.is_ok() {
            self.status()?;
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
            .reserve_live(host, live::MemoryBytes, bytes)
            .map_err(Stop::fault)?;
        let mut buffer = pin!(guard.host_call(host, start)).await?;
        let read = buffer.as_ref();
        guard.poll(host).map_err(Stop::fault)?;
        if read.len() == slots {
            let ptr = read.as_ptr();
            let write = buffer.as_mut();
            guard.poll(host).map_err(Stop::fault)?;
            if write.len() == slots && (slots == 0 || write.as_ptr() == ptr) {
                return Ok((buffer, guard));
            }
        }
        drop(buffer);
        let _latched = guard.poll(host);
        Err(Fault::Capacity)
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
            return Err(self.cancel());
        }
        Ok(())
    }

    /// Record an observation made while the meter was borrowed. Preserve
    /// the first failure even if the host has already cleared its signal.
    pub fn cancel(&mut self) -> Stop {
        self.latch(Stop::Cancelled)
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

/// Create this scope before pinning a provider future. On abandonment as
/// well as completion the future drops first and may publish cancellation.
pub struct RequestScope<'a, H: Cancellation> {
    budget: &'a mut Budget,
    host: Option<&'a H>,
    stopped: bool,
}

impl<'a, H: Cancellation> RequestScope<'a, H> {
    pub const fn new(budget: &'a mut Budget, host: &'a H) -> Self {
        Self {
            budget,
            host: Some(host),
            stopped: false,
        }
    }

    /// The host can use the meter while polling, but cannot separate
    /// either loan from the guard that records cancellation on drop.
    pub const fn split(&mut self) -> (&mut Budget, RequestSignal<'_, 'a, H>) {
        (
            self.budget,
            RequestSignal {
                host: &mut self.host,
                stopped: &mut self.stopped,
            },
        )
    }

    /// Finish after the provider future releases the meter. Preserve
    /// a refusal accepted before cancellation during provider cleanup.
    pub fn finish<T, E>(mut self, result: Result<T, Fault<E>>) -> Result<T, Fault<E>> {
        let last = self.check();
        self.host = None;
        if result.is_ok() || self.stopped {
            last.map_err(Stop::fault)?;
        }
        result
    }

    fn check(&mut self) -> Result<(), Stop> {
        // Disarm the final check while invoking the cancellation signal.
        // Drop must not reenter a host callback that just unwound.
        let host = self.host.take().ok_or(Stop::InvalidState)?;
        let result = if self.stopped {
            Err(self.budget.latch(Stop::Cancelled))
        } else {
            self.budget.poll(host)
        };
        self.host = Some(host);
        result
    }
}

impl<H: Cancellation> Drop for RequestScope<'_, H> {
    fn drop(&mut self) {
        let _latched = self.check();
    }
}

/// Poll one request while it borrows the other half of its scope.
pub struct RequestSignal<'s, 'a, H> {
    host: &'s mut Option<&'a H>,
    stopped: &'s mut bool,
}

impl<H: Cancellation> RequestSignal<'_, '_, H> {
    pub async fn poll_request<F, T, E>(
        self,
        start: impl FnOnce() -> F + Send,
    ) -> Result<T, Fault<E>>
    where
        F: Future<Output = Result<T, E>> + Send,
    {
        // The result must already have an owner when the request drops.
        let result;
        {
            let mut request = pin!(start());
            result = poll_fn(|cx| {
                checked_poll(
                    || {
                        let host = self.host.take().ok_or(Fault::InvalidState)?;
                        *self.stopped |= host.is_cancelled();
                        *self.host = Some(host);
                        if *self.stopped {
                            Err(Fault::Cancelled)
                        } else {
                            Ok(())
                        }
                    },
                    || request.as_mut().poll(cx).map_err(Fault::Host),
                )
            })
            .await;
        }
        result
    }
}

/// Lazy heap initialization may need setup inside nested reservations. The
/// owner stays borrowed and cannot move. Two overlapping borrows may share a
/// lifetime, so check the account's address before opening a setup scope.
pub struct SetupAuthority<'a> {
    address: usize,
    owner: PhantomData<&'a OwnedBudget>,
}

impl SetupAuthority<'_> {
    pub fn begin<'a, E>(&self, budget: &'a mut Budget) -> Result<HostSetup<'a>, Fault<E>> {
        if core::ptr::from_ref(budget).addr() != self.address {
            return Err(Fault::InvalidState);
        }
        Ok(budget.setup())
    }
}

/// Return setup charges and cancellation even if an allocation future drops.
/// The originating budget always retains its guest fuel allowance.
#[must_use]
pub struct HostSetup<'a> {
    budget: &'a mut Budget,
    setup: OwnedBudget,
}

impl HostSetup<'_> {
    pub const fn budget(&mut self) -> &mut Budget {
        &mut self.setup
    }
}

impl Drop for HostSetup<'_> {
    fn drop(&mut self) {
        let OwnedBudget {
            policy,
            used,
            reserved,
            stopped,
            executing,
            account,
            _tail: _,
        } = &mut self.setup;
        policy.set(Resource::Fuel, self.budget.policy.limit(Resource::Fuel));
        used.set(Resource::Fuel, self.budget.used(Resource::Fuel));
        core::mem::swap(policy, &mut self.budget.policy);
        core::mem::swap(used, &mut self.budget.used);
        core::mem::swap(reserved, &mut self.budget.reserved);
        self.budget.account = account.take();
        self.budget.executing = *executing;
        self.budget.stopped = *stopped;
    }
}

/// A process-local payer. Observing it grants no authority to rebind a meter.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Account(NonZeroU64);

impl Account {
    pub fn check<E>(self, budget: &Budget) -> Result<(), Fault<E>> {
        if budget.account.is_some_and(|payer| payer.0 == self.0) {
            Ok(())
        } else {
            Err(Fault::InvalidState)
        }
    }
}

impl fmt::Debug for Account {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("Account")
    }
}

/// No further accounting operation can intervene between the checked
/// refund and commit. Neither the budget nor its future balance escapes.
#[must_use]
pub struct MemoryRefund<'a> {
    budget: &'a mut Budget,
    remaining: usize,
}

impl<'a> MemoryRefund<'a> {
    /// Discarding a parked image must return both charges or neither.
    pub fn discard_frame(self) -> Result<RetiredFrame<'a>, Fault<Infallible>> {
        self.budget.release(live::Frames, 1)?;
        self.budget.used.set(Resource::MemoryBytes, self.remaining);
        Ok(RetiredFrame(self.budget))
    }

    pub const fn commit(self) {
        self.budget.used.set(Resource::MemoryBytes, self.remaining);
    }
}

/// Both refunds have committed. Complete the owning generator before polling
/// for cancellation from the retired storage's destructor.
#[must_use]
pub struct RetiredFrame<'a>(&'a mut Budget);

impl RetiredFrame<'_> {
    pub fn finish<E>(self, host: &impl Cancellation) -> Result<(), Fault<E>> {
        self.0.poll(host).map_err(Stop::fault)
    }
}

/// A stack entry needs either one new charge or a committed charge
/// beyond the active stack. Pending reservations cannot back a resume.
#[must_use]
pub struct FrameAdmission<'a>(Reservation<'a, live::Frames>);

impl<'a> FrameAdmission<'a> {
    pub fn push(budget: &'a mut Budget, host: &impl Cancellation) -> Result<Self, Stop> {
        budget.reserve_live(host, live::Frames, 1).map(Self)
    }

    pub fn resume(
        budget: &'a mut Budget,
        host: &impl Cancellation,
        depth: usize,
    ) -> Result<Self, Stop> {
        let next = depth.checked_add(1).ok_or(Stop::Overflow)?;
        if budget.after_release(Resource::Frames, next).is_none() {
            return Err(Stop::InvalidState);
        }
        budget.reserve_live(host, live::Frames, 0).map(Self)
    }

    pub fn budget(&mut self) -> &mut Budget {
        &mut self.0
    }

    pub fn keep(self) {
        self.0.keep();
    }
}

/// Only this guard can refund its share of the protected balance.
/// Never restore an earlier total: a forgotten child may still own units.
#[derive(Debug)]
#[must_use]
pub struct Reservation<'a, U: live::Unit = live::MemoryBytes> {
    budget: &'a mut Budget,
    unit: U,
    amount: usize,
}

impl<'a> Reservation<'a> {
    /// Live bytes managed by this guard, excluding enclosing reservations.
    pub const fn storage_bytes(&self) -> usize {
        self.amount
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
        let (buffer, mut inner) = pin!(self.budget.storage(host, slots, start)).await?;
        let Some(total) = self.amount.checked_add(inner.amount) else {
            return Err(inner.stop(Stop::Overflow));
        };
        // Transfer protection from the inner guard without refunding any bytes.
        inner.amount = 0;
        self.amount = total;
        Ok(buffer)
    }

    /// Publish a replacement funded by this reservation. Transfer the
    /// reservation to the retiring storage before calling its destructor,
    /// so even an unwind refunds only that storage.
    pub fn replace_storage<T, E>(
        self,
        destination: &mut T,
        replacement: T,
        retiring: usize,
    ) -> Result<(), Fault<E>> {
        self.replace_storage_if(destination, replacement, retiring, |_| Ok(true))
            .map(|_| ())
    }

    /// Protect both charges from the dependent write. A refusal, error or
    /// unwind before the swap must leave the old allocation funded.
    pub fn replace_storage_if<T, E>(
        self,
        destination: &mut T,
        replacement: T,
        retiring: usize,
        publish: impl FnOnce(&mut Budget) -> Result<bool, Fault<E>>,
    ) -> Result<bool, Fault<E>> {
        let mut charge = self.prepare_replacement(retiring)?;
        if !publish(&mut charge.memory)? {
            return Ok(false);
        }
        charge.install(destination, replacement);
        Ok(true)
    }

    /// Complete charge admission before moving non-copyable owners between
    /// borrowed slices. Abandonment keeps the old allocation funded.
    pub fn prepare_replacement<E>(
        mut self,
        retiring: usize,
    ) -> Result<ReplacementCharge<'a>, Fault<E>> {
        let incoming = self.amount;
        self.reclaim_storage(retiring)?;
        Ok(ReplacementCharge {
            memory: self,
            incoming,
            retained: retiring,
        })
    }

    /// Take responsibility for a nested operation's already charged storage.
    /// Claim exactly the bytes that operation transferred with `keep`.
    /// The live count and all work charges are unchanged.
    pub fn reclaim_storage<E>(&mut self, bytes: usize) -> Result<(), Fault<E>> {
        let Some(amount) = self.amount.checked_add(bytes) else {
            return Err(self.stop(Stop::Overflow));
        };
        let Some(reserved) = self
            .budget
            .reserved
            .get(Resource::MemoryBytes)
            .checked_add(bytes)
        else {
            return Err(self.stop(Stop::Overflow));
        };
        if reserved > self.budget.used(Resource::MemoryBytes) {
            return Err(self.stop(Stop::InvalidState));
        }
        self.budget.reserved.set(Resource::MemoryBytes, reserved);
        self.amount = amount;
        Ok(())
    }
}

impl<U: live::Unit> Reservation<'_, U> {
    /// Units held by this guard, excluding other reservations.
    pub const fn amount(&self) -> usize {
        self.amount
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
        let Some(reserved) = self
            .budget
            .reserved
            .get(self.unit.resource())
            .checked_add(amount)
        else {
            return Err(self.budget.latch(Stop::Overflow));
        };
        self.budget.spend(host, self.unit.resource(), amount)?;
        self.budget.reserved.set(self.unit.resource(), reserved);
        self.amount = next;
        Ok(())
    }

    /// Return units after storage is freed. Works even on a stopped budget.
    pub fn shrink<E>(&mut self, amount: usize) -> Result<(), Fault<E>> {
        self.refund(amount).map_err(|stop| self.budget.stop(stop))
    }

    /// Transfer the charge to the caller. Release it when storage is freed.
    pub fn keep(mut self) {
        if let Err(stop) = self.unprotect(self.amount) {
            self.budget.stopped.get_or_insert(stop);
        }
    }

    fn refund(&mut self, amount: usize) -> Result<(), Stop> {
        let resource = self.unit.resource();
        let used = self
            .budget
            .used(resource)
            .checked_sub(amount)
            .ok_or(Stop::InvalidState)?;
        self.unprotect(amount)?;
        self.budget.used.set(resource, used);
        Ok(())
    }

    fn unprotect(&mut self, amount: usize) -> Result<(), Stop> {
        let resource = self.unit.resource();
        let next = self.amount.checked_sub(amount).ok_or(Stop::InvalidState)?;
        let reserved = self.budget.reserved.get(resource);
        if reserved > self.budget.used(resource) {
            return Err(Stop::InvalidState);
        }
        let remaining = reserved.checked_sub(amount).ok_or(Stop::InvalidState)?;
        self.budget.reserved.set(resource, remaining);
        self.amount = next;
        Ok(())
    }
}

impl<U: live::Unit> Deref for Reservation<'_, U> {
    type Target = Budget;

    fn deref(&self) -> &Budget {
        self.budget
    }
}

impl<U: live::Unit> DerefMut for Reservation<'_, U> {
    fn deref_mut(&mut self) -> &mut Budget {
        self.budget
    }
}

impl<U: live::Unit> Drop for Reservation<'_, U> {
    fn drop(&mut self) {
        // A protected reservation cannot be released through Budget.
        // Preserve the first stop even if internal accounting fails.
        if let Err(stop) = self.refund(self.amount) {
            self.budget.stopped.get_or_insert(stop);
        }
    }
}

// Both allocations stay protected while host code can run. Unprotect the
// one still installed, then the inner reservation refunds the other.
#[must_use]
pub struct ReplacementCharge<'a> {
    memory: Reservation<'a>,
    incoming: usize,
    retained: usize,
}

impl ReplacementCharge<'_> {
    /// No further host call or accounting check can fail before publication.
    pub fn install<T>(mut self, destination: &mut T, replacement: T) {
        let old = core::mem::replace(destination, replacement);
        self.retained = self.incoming;
        drop(old);
    }
}

impl Drop for ReplacementCharge<'_> {
    fn drop(&mut self) {
        if let Err(stop) = self.memory.unprotect(self.retained) {
            self.memory.budget.stopped.get_or_insert(stop);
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
