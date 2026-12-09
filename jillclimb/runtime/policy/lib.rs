//! Resource accounting shared by compilation, verification and execution.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt::{self, Display, Formatter};
use core::future::{Future, poll_fn, ready};
use core::ops::{Deref, DerefMut};
use core::pin::pin;

use jillclimb_errors::BytecodeError;
use jillclimb_shared_binding::BindingError;

// Keep the inventory, finite defaults and exhaustive field access in sync.
// New resources automatically participate in both presets and boundary tests.
macro_rules! resources {
    ($( $(#[doc = $doc:literal])+ $name:ident, $field:ident, $bounded:expr; )+) => {
        /// Independently configurable quotas, identified by their units and scope.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Resource {
            $( $(#[doc = $doc])+ $name, )+
        }

        impl Resource {
            pub const ALL: &[Self] = &[$(Self::$name,)+];

            /// Name for host configuration and reports.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$name => stringify!($field),)+
                }
            }

            /// Units and lifetime of the quota, for host interfaces.
            pub const fn description(self) -> &'static str {
                match self {
                    $(Self::$name => concat!($($doc),+).trim_ascii_start(),)+
                }
            }
        }

        #[derive(Clone, Debug, Eq, PartialEq)]
        struct Entries<T> {
            $($field: T,)+
        }

        impl<T: Copy> Entries<T> {
            const fn uniform(value: T) -> Self {
                Self { $($field: value,)+ }
            }

            const fn get(&self, resource: Resource) -> T {
                match resource {
                    $(Resource::$name => self.$field,)+
                }
            }

            const fn set(&mut self, resource: Resource, value: T) {
                match resource {
                    $(Resource::$name => self.$field = value,)+
                }
            }
        }

        impl Policy {
            /// Finite host policy for untrusted inputs. Each quota is independent.
            pub fn bounded() -> Self {
                Self { limits: Entries { $($field: Limit::Finite($bounded),)+ } }
            }
        }
    };
}

/// Services shared by all host interfaces.
pub trait Host: Sync {
    type Error: Error + Send + 'static;

    /// Polled even when every quota is unlimited. Wake suspended tasks when
    /// requesting cancellation so the interpreter can observe it.
    fn cancelled(&self) -> bool;

    /// Opt into guest-initiated string compilation in the executing realm.
    /// This authority is independent of resource limits and never serialized.
    fn allow_string_compilation(&self) -> bool {
        false
    }

    /// Permit creation or restore of additional ECMAScript realms
    /// sharing this instance's services, budget, heap and job queue.
    /// Use separate running instances for security isolation. Revocation
    /// affects future creation and restore, never existing object aliases.
    fn allow_secondary_realms(&self) -> bool {
        false
    }

    /// Allow guest import calls to enqueue load requests. Each load still
    /// requires an explicit loader, including after snapshot restore.
    fn allow_dynamic_import(&self) -> bool {
        false
    }

    /// Opt into a clock by returning UTC milliseconds since the Unix epoch.
    /// `None` denies the request. Only the executing realm may ask.
    fn utc_millis(&self) -> impl Future<Output = Result<Option<i64>, Self::Error>> + Send {
        ready(Ok(None))
    }

    /// Opt into `Math.random` by providing uniform bits for the current
    /// realm. `None` denies the request. The host owns the random source.
    fn random_bits(&self) -> impl Future<Output = Result<Option<u64>, Self::Error>> + Send {
        ready(Ok(None))
    }
}

/// Resource limits supplied by the embedder. The default is [`Self::bounded`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Policy {
    limits: Entries<Limit>,
}

impl Policy {
    /// Trusted code only. Execution may never finish or may exhaust process resources.
    pub const fn permissive() -> Self {
        Self {
            limits: Entries::uniform(Limit::Unlimited),
        }
    }

    pub const fn set(&mut self, resource: Resource, limit: Limit) {
        self.limits.set(resource, limit);
    }

    pub const fn limit(&self, resource: Resource) -> Limit {
        self.limits.get(resource)
    }
}

impl Default for Policy {
    fn default() -> Self {
        Self::bounded()
    }
}

/// Ordered from most restrictive to least restrictive.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Limit {
    /// Inclusive maximum. A limit of zero permits no usage.
    Finite(usize),
    /// Representation bounds, cancellation and capability checks still apply.
    Unlimited,
}

resources! {
    /// UTF-8 source bytes per compilation or cache import. Guest-initiated
    /// compilations share a cumulative allowance over the realm lifetime.
    // Source offsets are u32. Parsing and retaining source also consume work and storage.
    SourceBytes, source_bytes, usize::try_from(u32::MAX).unwrap_or(usize::MAX);
    /// Scanner and parser work units per compilation or over all guest-initiated
    /// compilations in a realm.
    ParseWork, parse_work, 8_388_608;
    /// Lowering and emission work units per compilation or over all guest-initiated
    /// compilations in a realm.
    CompileWork, compile_work, 8_388_608;
    /// Program storage bytes per compilation or cache import. Guest-initiated
    /// compilations share a cumulative allowance over the realm lifetime.
    BytecodeBytes, bytecode_bytes, 16_777_216;
    /// Input bytes per cache import or packed bytes per snapshot code image.
    ImportBytes, import_bytes, 16_777_216;
    /// Structural verification work units per compilation or import. Guest-initiated
    /// compilations share a cumulative allowance over the realm lifetime.
    VerifyWork, verify_work, 16_777_216;
    /// Dispatched instructions and metered builtin work units over the realm lifetime.
    Fuel, fuel, 10_000_000;
    /// Simultaneously reserved guest and scratch bytes per compilation, import or realm.
    MemoryBytes, memory_bytes, 67_108_864;
    /// Live guest stack frames per realm.
    Frames, frames, 1024;
    /// Retained modules per realm.
    Modules, modules, 1024;
    /// Ready jobs, async generator requests and pending atomic timeouts per realm.
    Jobs, jobs, 4096;
    /// Simultaneously outstanding host operations per compilation, import or realm.
    HostOperations, host_operations, 64;
    /// Snapshot bytes per export or restore.
    SnapshotBytes, snapshot_bytes, 67_108_864;
    /// Snapshot traversal and validation work units per export or restore.
    SnapshotWork, snapshot_work, 16_777_216;
}

impl Resource {
    /// Live resources may be released. Cumulative work is never refunded.
    pub const fn is_live(self) -> bool {
        matches!(
            self,
            Self::MemoryBytes | Self::Frames | Self::Modules | Self::Jobs | Self::HostOperations
        )
    }
}

/// One meter for the lifetime of an operation or realm, retained across suspension.
#[derive(Debug)]
pub struct Budget {
    policy: Policy,
    used: Entries<usize>,
    reserved: Entries<usize>,
    stopped: Option<Stop>,
}

impl Budget {
    pub fn new(policy: &Policy) -> Self {
        Self {
            policy: policy.clone(),
            used: Entries::uniform(0),
            reserved: Entries::uniform(0),
            stopped: None,
        }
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
        H: Host,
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
        check(required).map_err(|stop| self.stop(stop))?;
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
        H: Host,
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

    /// Admit an operation before invoking its host service. Poll cancellation
    /// on both sides of each host poll, including polls which return pending.
    pub async fn host_call<H, F, T>(
        &mut self,
        host: &H,
        start: impl FnOnce() -> F + Send,
    ) -> Result<T, Fault<H::Error>>
    where
        H: Host,
        F: Future<Output = Result<T, H::Error>> + Send,
    {
        let mut guard = self.reserve(host, Resource::HostOperations, 1)?;
        let result = {
            let mut request = pin!(start());
            poll_fn(|cx| {
                guard.check(host)?;
                let result = request.as_mut().poll(cx);
                guard.check(host)?;
                result.map_err(Fault::Host)
            })
            .await
        };
        // The completed request's destructor is also host code.
        guard.check(host)?;
        result
    }

    /// Meter a purpose-specific service supplied by the caller. The host must
    /// expose the same stable, initialized slice through both views. Contents
    /// are unspecified. The caller must initialize guest data before use.
    ///
    /// Keep the reservation alive as long as the buffer, or transfer and
    /// later release its charge. On growth, count both buffers until the old
    /// buffer has been freed.
    pub async fn storage<H, F, T, B>(
        &mut self,
        host: &H,
        slots: usize,
        start: impl FnOnce() -> F + Send,
    ) -> Result<(B, Reservation<'_>), Fault<H::Error>>
    where
        H: Host,
        F: Future<Output = Result<B, H::Error>> + Send,
        B: AsRef<[T]> + AsMut<[T]>,
    {
        let bytes = storage_bytes::<T>(slots).map_err(|stop| self.stop(stop))?;
        let mut guard = self.reserve(host, Resource::MemoryBytes, bytes)?;
        let mut buffer = pin!(guard.host_call(host, start)).await?;
        let read = buffer.as_ref();
        guard.check(host)?;
        if read.len() != slots {
            return Err(Fault::Capacity);
        }
        let ptr = read.as_ptr();
        let write = buffer.as_mut();
        guard.check(host)?;
        if write.len() != slots || (slots != 0 && write.as_ptr() != ptr) {
            return Err(Fault::Capacity);
        }
        Ok((buffer, guard))
    }

    /// Check cancellation without charging work. After a terminal failure,
    /// repeat its original cause without calling the host again.
    pub fn poll<H>(&mut self, host: &H) -> Result<(), Stop>
    where
        H: Host,
    {
        if let Some(stop) = self.stopped {
            return Err(stop);
        }
        if host.cancelled() {
            self.stopped = Some(Stop::Cancelled);
            return Err(Stop::Cancelled);
        }
        Ok(())
    }

    fn projected<H>(&mut self, host: &H, resource: Resource, amount: usize) -> Result<usize, Stop>
    where
        H: Host,
    {
        self.poll(host)?;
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
    pub async fn extend_storage<H, F, T, B>(
        &mut self,
        host: &H,
        slots: usize,
        start: impl FnOnce() -> F + Send,
    ) -> Result<B, Fault<H::Error>>
    where
        H: Host,
        F: Future<Output = Result<B, H::Error>> + Send,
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
        H: Host,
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

impl Fault<Infallible> {
    /// Forward a synchronous failure at a boundary that also admits host
    /// errors. Pure inner operations need no space for the host's payload.
    pub const fn widen<E>(self) -> Fault<E> {
        match self {
            Self::Host(never) => match never {},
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

/// Admission and lazy resolution require live consent even after a
/// suspension. The caller must still supply a loader for each request.
pub fn require_dynamic_import<H>(host: &H) -> Result<(), Fault<H::Error>>
where
    H: Host,
{
    if !host.allow_dynamic_import() {
        return Err(Fault::MissingCapability(Capability::ModuleLoader));
    }
    Ok(())
}

fn storage_bytes<T>(slots: usize) -> Result<usize, Stop> {
    let bytes = slots.checked_mul(size_of::<T>()).ok_or(Stop::Overflow)?;
    isize::try_from(bytes).map_err(|_| Stop::Overflow)?;
    Ok(bytes)
}
