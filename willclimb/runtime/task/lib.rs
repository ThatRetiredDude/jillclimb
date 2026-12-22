//! A running store retains its credit across invocations and suspension.
#![no_std]
#![forbid(unsafe_code)]

// Operand operations may inspect the list but can acquire a writable
// window only by presenting the payer. Only growth can replace the list.
#[expect(
    clippy::inline_modules,
    reason = "only growth can replace the paid operand list"
)]
mod operands {
    use super::{
        ControlRows, Error, Host, List, OperandGrowth, OperandReplacement, OperandSlot, Operands,
        PaidCapacity, Task,
    };

    pub struct Slots<H: Host>(List<H, OperandSlot>);

    impl<H: Host> Slots<H> {
        pub(super) fn new(host: &H) -> Self {
            Self(List::new(host))
        }

        pub(super) const fn rows(&self) -> &List<H, OperandSlot> {
            &self.0
        }

        pub(super) fn write(&mut self, task: &Task<'_, H>) -> Result<&mut [OperandSlot], Error> {
            self.0.check_owner(task)?;
            self.0.write_checked(task)
        }
    }

    impl<H: Host, M: ?Sized + Send + Sync> Operands<H, M> {
        pub(super) async fn reserve_at(
            &mut self,
            task: &mut Task<'_, H>,
            depth: usize,
            capacity: usize,
            before: impl FnOnce() -> Result<(), Error>,
        ) -> Result<(), Error> {
            let replacement = OperandGrowth {
                slots: &mut self.slots.0,
                issued: &mut self.issued,
                published: &self.depth,
            }
            .reserve(task, depth, capacity)
            .await?;
            before()?;
            let retired = replacement.map(OperandReplacement::commit);
            // Publish only the surviving operands, never provisional locals,
            // before the previous allocation can call back into the host.
            self.depth = self.depth.min(depth);
            drop(retired);
            Ok(())
        }
    }

    impl<H: Host> Operands<H> {
        /// A control allocation can precede the first operand and survive a
        /// failed append. Inherit its payer, never its capacity or charge.
        pub const fn bind_empty<T>(&mut self, controls: &ControlRows<H, T>)
        where
            T: Copy + Send + Sync,
        {
            if self.slots.0.paid.is_none()
                && let Some(paid) = &controls.rows.0.rows.paid
            {
                self.slots.0.paid = Some(PaidCapacity {
                    owner: paid.owner,
                    extent: 0,
                });
            }
        }
    }
}

use core::cell::Cell;
use core::future::{Future, pending, poll_fn};
use core::marker::PhantomData;
use core::mem::size_of;
use core::num::NonZeroUsize;
use core::ops::Range;
use core::pin::pin;
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use climb_credit::{Limit, Policy, PumpError, Refillable, Request, Resource, checked_poll};
use climb_identity::{Identity, Issuer, Stamp};
use climb_mirror::MirrorPayer;
use willclimb_storage::{Allocation, AppendError, Buffer, Storage, VacantSuffix};
use willclimb_types::HeapType;
use willclimb_value::{EqRef, ExceptionId, FuncAddr, I31, Reference, Trap, Value, WrappedId};

// The discriminant has room for both the payload kind and the high
// position byte. No slice of 24-byte slots exceeds isize::MAX bytes.
macro_rules! slots {
    ($($hi:literal => $vec:ident, $scalar:ident, $required:ident, $nullable:ident);+ $(;)?) => {
        #[repr(u8)]
        enum Slot {
            Vacant,
            $($vec([u8; POSITION_BYTES], [u8; VECTOR_BYTES]),
              $scalar([u8; POSITION_BYTES], Scalar),
              $required([u8; POSITION_BYTES], NonNullRef),
              $nullable([u8; POSITION_BYTES], NullableRef),)+
        }

        impl Slot {
            #[inline]
            fn issue(&mut self, index: usize, cell: RecordCell) -> Result<(), Error> {
                let mutable = !matches!(cell, RecordCell::Immutable(_));
                let index = u64::try_from(index).map_err(|_| Error::Exhaustion)?;
                let bits = index.checked_mul(2).ok_or(Error::Exhaustion)? | u64::from(mutable);
                let [lo @ .., hi] = bits.to_le_bytes();
                let scalar = match cell {
                    RecordCell::NullOnly => Scalar::NullOnly,
                    RecordCell::Byte(x) => Scalar::Byte(x),
                    RecordCell::Half(x) => Scalar::Half(x),
                    RecordCell::Nullable(x) => return match hi {
                        $($hi => { *self = Self::$nullable(lo, x); Ok(()) },)+
                        _ => Err(Error::Exhaustion),
                    },
                    RecordCell::Required(x) => return match hi {
                        $($hi => { *self = Self::$required(lo, x); Ok(()) },)+
                        _ => Err(Error::Exhaustion),
                    },
                    RecordCell::Immutable(Value::I32(x))
                    | RecordCell::Mutable(Value::I32(x)) => Scalar::I32(x),
                    RecordCell::Immutable(Value::I64(x))
                    | RecordCell::Mutable(Value::I64(x)) => Scalar::I64(x),
                    RecordCell::Immutable(Value::F32(x))
                    | RecordCell::Mutable(Value::F32(x)) => Scalar::F32(x),
                    RecordCell::Immutable(Value::F64(x))
                    | RecordCell::Mutable(Value::F64(x)) => Scalar::F64(x),
                    RecordCell::Immutable(Value::Ref(x)) => Scalar::Ref(x),
                    RecordCell::Immutable(Value::V128(x))
                    | RecordCell::Mutable(Value::V128(x)) => return match hi {
                        $($hi => { *self = Self::$vec(lo, x); Ok(()) },)+
                        _ => Err(Error::Exhaustion),
                    },
                };
                match hi {
                    $($hi => { *self = Self::$scalar(lo, scalar); Ok(()) },)+
                    _ => Err(Error::Exhaustion),
                }
            }

            #[inline]
            fn position(&self) -> Option<(usize, bool)> {
                let (hi, &[b, c, d, e, f, g, h]) = match self {
                    Self::Vacant => return None,
                    $(Self::$vec(low, _) | Self::$scalar(low, _) | Self::$required(low, _) | Self::$nullable(low, _) => ($hi, low),)+
                };
                let bits = u64::from_le_bytes([b, c, d, e, f, g, h, hi]);
                Some((usize::try_from(bits >> 1).ok()?, bits & 1 != 0))
            }

            #[inline]
            const fn shape(&self) -> Option<CellShape> {
                match self {
                    Self::Vacant => None,
                    $(Self::$vec(_, _))|+ => Some(CellShape::Vector),
                    $(Self::$scalar(_, x))|+ => Some(CellShape::Scalar(core::mem::discriminant(x))),
                    $(Self::$nullable(_, x))|+ => Some(CellShape::Nullable(x.heap())),
                    $(Self::$required(_, x))|+ => Some(CellShape::Required(x.heap())),
                }
            }

            const fn half(&self) -> Option<u16> {
                match self {
                    $(Self::$scalar(_, Scalar::Half(x)))|+ => Some(*x),
                    _ => None,
                }
            }

            // Probe a private payload without mutating either borrowed cell.
            #[cold]
            fn admit_other(&self, source: &Self) -> Result<(), Error> {
                let value = source.value().ok_or(Error::InvalidState)?;
                match self {
                    Self::Vacant | $(Self::$vec(_, _))|+ => Err(Error::InvalidState),
                    $(Self::$scalar(_, x))|+ => {
                        let mut trial = *x;
                        trial.replace(value)
                    }
                    $(Self::$nullable(_, x))|+ => {
                        let mut trial = *x;
                        trial.replace(value)
                    }
                    $(Self::$required(_, x))|+ => {
                        let mut trial = *x;
                        trial.replace(value)
                    }
                }
            }

            // A write changes only the payload. The original ordinal,
            // permission and scalar kind remain attached to the cell.
            fn replace(&mut self, value: Value) -> Result<(), Error> {
                match self {
                    Self::Vacant => Err(Error::InvalidState),
                    $(Self::$vec(_, x))|+ => {
                        let Value::V128(v) = value else {
                            return Err(Error::InvalidState);
                        };
                        *x = v;
                        Ok(())
                    }
                    $(Self::$scalar(_, x))|+ => x.replace(value),
                    $(Self::$nullable(_, x))|+ => x.replace(value),
                    $(Self::$required(_, x))|+ => x.replace(value),
                }
            }

            #[inline]
            fn value(&self) -> Option<Value> {
                match self {
                    Self::Vacant => None,
                    $(Self::$vec(_, x) => Some(Value::V128(*x)),
                      Self::$scalar(_, x) => Some(x.value()),
                      Self::$nullable(_, x) => Some(Value::Ref(x.reference())),
                      Self::$required(_, x) => Some(Value::Ref(x.reference())),)+
                }
            }
        }
    }
}

// Snapshot capacity and admission charge must agree with the old value slots.
const KIND_I31: usize = 1;
const KIND_STRUCT: usize = 2;
const KIND_ARRAY: usize = 3;
const KIND_BITS: usize = 2;
const STRIDE: usize = 1 << KIND_BITS;
const KIND_MASK: usize = STRIDE - 1;

const POSITION_BYTES: usize = size_of::<u64>() - 1;
const VECTOR_BYTES: usize = willclimb_types::V128_BYTES;
const ELEMENT_RESERVED: usize = size_of::<Value>() - size_of::<(Reference, usize)>();
const _: [(); size_of::<Value>()] = [(); size_of::<ElementCell>()];
const _: [(); size_of::<Value>()] = [(); size_of::<Slot>()];

static ACCOUNTS: Issuer = Issuer::new();
static IMPORTS: Issuer = Issuer::new();
static WRAPPER_WRITES: Issuer = Issuer::new();

/// Live immutable rows carry the slot they were issued to.
trait Positioned: Send + Sync {
    fn position(&self) -> usize;
}

/// Reconstruct a read-only header. Callers supply metadata but never
/// the position or payload range stored in the host buffer.
pub trait RecordHeader {
    type Metadata: Copy + Send + Sync;
    type Cell: Into<RecordCell>;

    fn from_parts(metadata: Self::Metadata, cells: willclimb_types::Span) -> Self;
}

/// Headers for objects whose payload can change after publication.
/// Exception payloads must keep the values checked against their tag.
pub trait MutableCells: RecordHeader {}

/// A structured label, addressable by relative Wasm branch depth.
pub trait BranchLabel: Copy + Send + Sync {}

/// Only the operation can authenticate its cancellation ticket.
pub trait Interruptible: Sized {
    type Request;
    type Ticket;
    fn prepare(index: usize, request: Self::Request) -> Result<(Self, Self::Ticket), Error>;
    fn matches(&self, index: usize, ticket: &Self::Ticket) -> bool;
}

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
    fn call<'r>(
        &self,
        _key: u32,
        _arguments: Values<'_>,
        _results: Results<'r>,
    ) -> impl Future<Output = Result<DirectReply<'r>, HostError>> + Send {
        poll_fn(|_| core::task::Poll::Ready(Err(HostError::Denied)))
    }
}

/// A host can copy references across calls, but only the issuing store can
/// resolve a local address. Null, host identities and i31 carry no address.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct HostRef<T = Reference> {
    owner: Option<Identity>,
    raw: T,
}

impl HostRef {
    pub const NULL: Self = Self::portable(Reference::Null);

    pub const fn external(id: u32) -> Self {
        Self::portable(Reference::Extern(id))
    }

    pub const fn host(id: u32) -> Self {
        Self::portable(Reference::Host(id))
    }

    const fn portable(raw: Reference) -> Self {
        Self { owner: None, raw }
    }

    pub const fn as_exception(self) -> Option<HostException> {
        let (Some(store), Reference::Exn(id)) = (self.owner, self.raw) else {
            return None;
        };
        Some(HostException { store, id })
    }

    pub const fn as_eq(self) -> Option<HostRef<EqRef>> {
        let Reference::Eq(raw) = self.raw else {
            return None;
        };
        Some(HostRef {
            owner: self.owner,
            raw,
        })
    }

    pub const fn as_wrapped(self) -> Option<HostRef<WrappedId>> {
        let Reference::InternalExtern(raw) = self.raw else {
            return None;
        };
        Some(HostRef {
            owner: self.owner,
            raw,
        })
    }
}

impl HostRef<EqRef> {
    pub const fn i31(value: I31) -> Self {
        Self {
            owner: None,
            raw: EqRef::I31(value),
        }
    }

    pub const fn reference(self) -> HostRef {
        HostRef {
            owner: self.owner,
            raw: Reference::Eq(self.raw),
        }
    }
}

impl HostRef<WrappedId> {
    pub const fn reference(self) -> HostRef {
        HostRef {
            owner: self.owner,
            raw: Reference::InternalExtern(self.raw),
        }
    }
}

impl<T: Copy> HostRef<T> {
    /// Inspect the stored representation, without authority to use its index.
    pub const fn raw(self) -> T {
        self.raw
    }

    fn resolve(self, store: Identity) -> Result<T, Error> {
        if self.owner.is_some_and(|owner| owner != store) {
            return Err(Error::Argument);
        }
        Ok(self.raw)
    }
}

impl<T: core::fmt::Debug> core::fmt::Debug for HostRef<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.raw.fmt(f)
    }
}

pub type HostValue = Value<HostRef>;

/// Borrow a store's stack or exception payload with its original issuer.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Values<'a> {
    store: Identity,
    raw: RawValues<'a>,
}

impl<'a> Values<'a> {
    pub const fn raw(self) -> RawValues<'a> {
        self.raw
    }

    pub fn get(self, index: usize) -> Option<HostValue> {
        self.raw.get(index).map(|v| expose(self.store, v))
    }

    pub fn iter(self) -> impl ExactSizeIterator<Item = HostValue> + 'a {
        self.raw.iter().map(move |v| expose(self.store, v))
    }
}

impl core::fmt::Debug for Values<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.raw.fmt(f)
    }
}

/// An immutable view of raw guest values. Stack views contain only slots
/// that were issued at their current positions.
#[derive(Clone, Copy)]
pub struct RawValues<'a>(Rows<'a>);

impl<'a> RawValues<'a> {
    pub const fn plain(values: &'a [Value]) -> Self {
        Self(Rows::Plain(values))
    }

    fn stack(slots: &'a [OperandSlot], start: usize) -> Result<Self, Error> {
        for (offset, slot) in slots.iter().enumerate() {
            slot.at(add(start, offset)?)?;
        }
        Ok(Self(Rows::Stack(slots)))
    }

    fn record(slots: &'a [Slot], start: usize) -> Result<Self, Error> {
        for (offset, slot) in willclimb_types::indexed(slots) {
            slot.check(add(start, offset)?)?;
        }
        Ok(Self(Rows::Record(slots)))
    }

    pub const fn len(&self) -> usize {
        match self.0 {
            Rows::Plain(rows) => rows.len(),
            Rows::Record(rows) => rows.len(),
            Rows::Stack(rows) => rows.len(),
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn slice(self, span: willclimb_types::Span) -> Result<Self, Error> {
        Ok(Self(match self.0 {
            Rows::Plain(rows) => Rows::Plain(span.slice(rows)?),
            Rows::Record(rows) => Rows::Record(span.slice(rows)?),
            Rows::Stack(rows) => Rows::Stack(span.slice(rows)?),
        }))
    }

    pub fn get(&self, index: usize) -> Option<Value> {
        match self.0 {
            Rows::Plain(rows) => rows.get(index).copied(),
            Rows::Record(rows) => rows.get(index)?.value(),
            Rows::Stack(rows) => rows.get(index).map(|row| row.value),
        }
    }

    pub fn iter(self) -> impl ExactSizeIterator<Item = Value> {
        self.0
    }
}

impl PartialEq for RawValues<'_> {
    fn eq(&self, rhs: &Self) -> bool {
        self.iter().eq(rhs.iter())
    }
}

impl Eq for RawValues<'_> {}

impl<const N: usize> PartialEq<[Value; N]> for RawValues<'_> {
    fn eq(&self, rhs: &[Value; N]) -> bool {
        self.iter().eq(rhs.iter().copied())
    }
}

impl core::fmt::Debug for RawValues<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("RawValues(..)")
    }
}

#[derive(Clone, Copy)]
enum Rows<'a> {
    Plain(&'a [Value]),
    Stack(&'a [OperandSlot]),
    Record(&'a [Slot]),
}

impl Iterator for Rows<'_> {
    type Item = Value;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Plain(rows) => rows.split_off_first().copied(),
            Self::Record(rows) => rows.split_off_first()?.value(),
            Self::Stack(rows) => rows.split_off_first().map(|row| row.value),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = RawValues(*self).len();
        (len, Some(len))
    }
}

impl ExactSizeIterator for Rows<'_> {}

/// Destination for one direct import's results. The host cannot read or
/// return prefilled slots, or reuse the destination after submitting a reply.
pub struct Results<'r> {
    running: &'r (dyn Fn() -> bool + Sync),
    store: Identity,
    slots: &'r mut [OperandSlot],
}

impl<'r> Results<'r> {
    fn new(
        args: Values<'_>,
        slots: &'r mut [OperandSlot],
        start: usize,
        running: &'r (dyn Fn() -> bool + Sync),
    ) -> Result<Self, Error> {
        for (offset, slot) in slots.iter().enumerate() {
            slot.at(add(start, offset)?)?;
        }
        Ok(Self {
            running,
            store: args.store,
            slots,
        })
    }

    pub const fn arity(&self) -> usize {
        self.slots.len()
    }

    /// Stream results directly into the reserved stack window. Inspect at
    /// most one extra value, even if the host supplies an unbounded iterator.
    pub fn write(self, values: impl IntoIterator<Item = HostValue>) -> DirectReply<'r> {
        let running = self.running;
        let complete = self.submit(values);
        // Iterator teardown may publish another stop before the host resumes.
        DirectReply {
            complete: running() && complete,
            window: PhantomData,
        }
    }

    fn submit(self, values: impl IntoIterator<Item = HostValue>) -> bool {
        if !(self.running)() {
            return false;
        }
        let mut values = values.into_iter();
        if !(self.running)() {
            return false;
        }
        for slot in self.slots {
            let value = values.next();
            if !(self.running)() {
                return false;
            }
            let Some(value) = value else {
                return false;
            };
            let Ok(value) = resolve(self.store, value) else {
                return false;
            };
            slot.value = value;
        }
        let extra = values.next();
        (self.running)() && extra.is_none()
    }
}

/// Outcome of submitting results for this destination. The store checks
/// dynamic arity and Wasm types before exposing any values to the guest.
pub struct DirectReply<'r> {
    complete: bool,
    window: PhantomData<&'r mut [OperandSlot]>,
}

/// An exception retained by the store that issued it. Keep this handle
/// across callbacks. Only the store-relative index enters guest storage.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct HostException {
    store: Identity,
    id: ExceptionId,
}

impl HostException {
    pub fn value(self) -> HostValue {
        expose(self.store, Value::Ref(Reference::Exn(self.id)))
    }

    pub const fn id(self) -> ExceptionId {
        self.id
    }
}

impl core::fmt::Debug for HostException {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("HostException { .. }")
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
    Exception(HostException),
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
impl From<AppendError> for Error {
    fn from(error: AppendError) -> Self {
        match error {
            AppendError::Extent => Self::InvalidState,
            AppendError::Allocation => Self::Allocation,
        }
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

/// The verification ledger admitted with a snapshot stream.
pub struct RestoreAccount(Stamp);

impl RestoreAccount {
    pub fn check<H>(&self, task: &Task<'_, H>) -> Result<(), Error> {
        if !matches!(task.phase, Phase::Verifying { .. })
            || !task.account.is_some_and(|id| id.matches(&ACCOUNTS, self.0))
        {
            return Err(Error::InvalidState);
        }
        Ok(())
    }
}

pub struct Task<'h, H> {
    account: Option<Identity>,
    host: &'h H,
    policy: Policy,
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
            account: None,
            memory: 0,
        }
    }
    /// During restore, bound verification work and live bytes independently
    /// of the execution balance. Only a completed restore publishes the task.
    pub fn restoring(
        host: &'h H,
        policy: Policy,
        fuel: usize,
        memory: usize,
    ) -> Result<Self, Error> {
        let mut task = Self::new(host, policy);
        task.bound(Resource::Fuel, fuel)?;
        task.bound(Resource::MemoryBytes, memory)?;
        task.phase = Phase::Verifying { fuel, memory };
        Ok(task)
    }

    /// Admit a scalar after its host read and before issuing a reference.
    pub fn expose(&self, store: Identity, value: Value) -> Result<HostValue, Error> {
        self.check()?;
        Ok(expose(store, value))
    }

    fn offer<'v>(&'v self, store: Identity, raw: RawValues<'v>) -> Result<Values<'v>, Error> {
        self.check()?;
        Ok(values(store, raw))
    }

    /// Keep service authority and cancellation tied to the original credit ledger.
    pub const fn host(&self) -> &'h H {
        self.host
    }
    pub const fn policy(&self) -> &Policy {
        &self.policy
    }
    pub const fn exceeded_saved_extent(&self) -> bool {
        matches!(self.phase, Phase::ExceededSavedExtent)
    }
    pub fn restore_account(&mut self) -> Result<RestoreAccount, Error> {
        if !matches!(self.phase, Phase::Verifying { .. }) {
            return Err(Error::InvalidState);
        }
        Ok(RestoreAccount(self.account()?.stamp()))
    }

    /// Synchronous snapshot readers must admit verification without
    /// spending guest fuel or requesting a refill.
    pub fn charge_restore(&mut self, work: usize) -> Result<(), Error> {
        if !matches!(self.phase, Phase::Verifying { .. }) {
            return Err(Error::InvalidState);
        }
        let total = add(self.fuel, work)?;
        self.bound(Resource::VerifyWork, total)?;
        self.check()?;
        self.fuel = total;
        Ok(())
    }

    /// Include saved sections that have yet to be read in the verification peak.
    pub fn bound_restore_scratch(&self, peak: usize) -> Result<(), Error> {
        let Phase::Verifying { memory, .. } = self.phase else {
            return Err(Error::InvalidState);
        };
        self.bound(Resource::MemoryBytes, add(memory, peak)?)
    }
    /// Do not switch back to execution unless every saved byte is accounted for.
    pub const fn end_restore(&mut self) -> Option<()> {
        let Phase::Verifying { fuel, memory } = self.phase else {
            return None;
        };
        if memory != self.memory {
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
        if matches!(self.phase, Phase::DamagedStorage) {
            return Err(Error::InvalidState);
        }
        if self.host.cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Synchronously publish a row after initializing its complete payload.
    /// The reader cannot alter either list or replace the paying task.
    /// A rollback is recoverable only if both published prefixes survive.
    pub fn record<R, E>(
        &mut self,
        records: &mut Records<H, R>,
        len: usize,
        mut read: impl FnMut(&Self, usize) -> Result<R::Cell, E>,
        metadata: R::Metadata,
    ) -> Result<(usize, R), E>
    where
        R: RecordHeader,
        E: From<Error>,
    {
        records.check_owner(self)?;
        self.check()?;
        // A transient short view must never move the rollback point into
        // the previous record. Refuse before writing any new cells.
        let start = Header::end(records.rows.0.read()?)?;
        self.check()?;
        records.prefix(start)?;
        let end = add(start, len)?;
        let Records { cells, rows } = records;
        cells.appending(self, Some(Unpublished::repair), |pending| {
            let mut staged = Unpublished(&mut []);
            if len != 0 {
                // Keep append placeholders distinct from issued cells even
                // when a host append moves a published value to the suffix.
                pending.task.check()?;
                let first = read(pending.task, 0)?.into();
                // A failed append or cancellation can leave a displaced
                // live field inside a partially initialized suffix. Restore
                // it before rollback gives any vacancies back to the host.
                (start..end).try_for_each(|_| pending.stage(Slot::Vacant))?;
                let Append {
                    list: cells,
                    task,
                    recovery,
                    ..
                } = pending;
                let view = cells.write_checked(task)?;
                let (prefix, payload) = view
                    .split_at_mut_checked(start)
                    .ok_or(Error::InvalidState)?;
                recovery.restore(prefix, payload)?;
                staged = Unpublished(payload);
                if staged.0.len() != len {
                    return Err(Error::InvalidState.into());
                }
                for (i, cell) in staged.0.iter_mut().enumerate() {
                    task.check()?;
                    let value = if i == 0 { first } else { read(task, i)?.into() };
                    cell.issue(add(start, i)?, value)?;
                }
            }
            let task = &mut *pending.task;
            // Decoder teardown may clear the last reader signal or publish its own.
            task.check()?;
            drop(read);
            task.check()?;
            let span = willclimb_types::Span { start, len };
            let row = R::from_parts(metadata, span);
            let id = rows.publish(task, metadata, end)?;
            staged.commit();
            Ok((id, row))
        })
    }

    /// Outside an active invocation there is no entry guard to retire
    /// the store if the host failed to preserve the published prefix.
    fn rollback<T, B>(
        &mut self,
        buffer: &mut B,
        start: usize,
        acknowledged: usize,
        repair: impl FnOnce(&mut B, usize) -> Result<(), Error>,
    ) -> Result<(), Error>
    where
        B: Buffer<T>,
    {
        let prefix = PendingPrefix::new(&mut self.phase, buffer, start);
        // A writer can stop before acknowledging a suffix. Conversely, a
        // shorter view cannot undo an already acknowledged append.
        let extent = if acknowledged > start {
            acknowledged
        } else {
            prefix.buffer.as_ref().len()
        };
        if extent > start {
            repair(prefix.buffer, extent)?;
            prefix.buffer.truncate(start);
        }
        prefix.finish()
    }

    async fn call(
        &self,
        key: u32,
        args: Values<'_>,
        slots: &mut [OperandSlot],
        start: usize,
    ) -> Result<(), Error> {
        self.check()?;
        // The host may clear cancellation or return Pending after writing.
        // Keep the stop outside its future and lend only the check. The
        // destination is Send, but this flag publishes no other data.
        let stopped = AtomicBool::new(false);
        let running = || {
            if stopped.load(Relaxed) {
                return false;
            }
            if self.host.cancelled() {
                stopped.store(true, Relaxed);
                return false;
            }
            true
        };
        let check = || running().then_some(()).ok_or(Error::Cancelled);
        let results = Results::new(args, slots, start, &running)?;
        let result = {
            let mut future = pin!(self.host.call(key, args, results));
            poll_fn(|cx| checked_poll(check, || future.as_mut().poll(cx).map_err(Error::Host)))
                .await
        };
        // Destructors can publish cancellation too.
        check()?;
        if result?.complete {
            Ok(())
        } else {
            Err(Error::Argument)
        }
    }
    fn admit<P>(
        &mut self,
        kind: Refillable,
        total: usize,
        peer: P,
    ) -> impl Future<Output = Result<P, Error>>
    where
        P: MirrorPayer,
    {
        Admission { task: self, peer }.admit(kind, total)
    }

    pub fn charge(&mut self, amount: usize) -> impl Future<Output = Result<(), Error>> + Send {
        self.charge_paired(amount, ())
    }

    pub async fn charge_paired(
        &mut self,
        amount: usize,
        mut peer: impl MirrorPayer,
    ) -> Result<(), Error> {
        let total = add(self.fuel, amount)?;
        if !matches!(self.phase, Phase::Executing) {
            self.bound(Resource::VerifyWork, total)?;
        } else if self.policy.limit(Resource::Fuel) < Limit::Finite(total) {
            peer = self.admit(Refillable::Fuel, total, peer).await?;
        }
        self.check_pair(&mut peer)?;
        self.fuel = total;
        Ok(())
    }
    /// Exclusive scratch users track their own live bytes. Check the full
    /// peak, including replacement buffers, without retaining it on return.
    pub async fn charge_scratch(&mut self, work: usize, peak: usize) -> Result<(), Error> {
        self.charge(work).await?;
        if peak != 0 {
            match self.phase {
                Phase::Executing => {
                    self.admit(Refillable::MemoryBytes, add(self.memory, peak)?, ())
                        .await?
                }
                Phase::Verifying { memory, .. } => {
                    self.bound(Resource::MemoryBytes, add(memory, peak)?)?
                }
                Phase::ExceededSavedExtent | Phase::DamagedStorage => {
                    return Err(Error::InvalidState);
                }
            }
        }
        Ok(())
    }
    pub fn block_owner(&self) -> Result<BlockOwner, Error> {
        self.account.map(BlockOwner).ok_or(Error::InvalidState)
    }

    fn account(&mut self) -> Result<Identity, Error> {
        if let Some(account) = self.account {
            return Ok(account);
        }
        let account = ACCOUNTS.issue().ok_or(Error::InvalidState)?;
        self.account = Some(account);
        Ok(account)
    }

    fn growth(&mut self, current: usize, next: usize) -> Result<usize, Error> {
        // Restore reserves each saved extent explicitly. Geometric
        // growth here could repair a truncated capacity record and
        // still match the checkpoint's aggregate live-byte charge.
        if !matches!(self.phase, Phase::Executing) {
            if matches!(self.phase, Phase::Verifying { .. }) {
                self.phase = Phase::ExceededSavedExtent;
            }
            return Err(Error::InvalidState);
        }
        Ok(next.max(current.saturating_mul(2)))
    }

    fn check_pair(&self, peer: &mut impl MirrorPayer) -> Result<(), Error> {
        let local = self.check();
        let stopped = peer.stopped();
        local?;
        if stopped {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Observe both payers even when the host refuses a view.
    pub fn inspect<T, P>(
        &self,
        mut peer: P,
        view: impl FnOnce() -> Result<T, Error>,
    ) -> Result<T, Error>
    where
        P: MirrorPayer,
    {
        self.check_pair(&mut peer)?;
        let result = view();
        self.check_pair(&mut peer)?;
        result
    }

    /// Read and write are separate host calls. A stop on the shared
    /// view must prevent a second call even when both views would match.
    fn write_extent<'a, T>(
        &self,
        buffer: &'a mut H::Buffer<T>,
        len: usize,
        peer: impl MirrorPayer,
    ) -> Result<&'a mut [T], Error>
    where
        T: Send + Sync,
    {
        let lend = self.inspect(peer, || {
            willclimb_storage::prepare_write(buffer, len..=len).ok_or(Error::InvalidState)
        })?;
        lend().ok_or(Error::InvalidState)
    }

    pub const fn blocks(&mut self) -> BlockAccess<'_, 'h, H> {
        BlockAccess(self)
    }

    pub async fn admit_memory(&mut self, bytes: usize) -> Result<Reservation<'_>, Error> {
        let (memory, ..) = self.admit_storage(bytes).await?;
        Ok(memory)
    }

    async fn admit_storage(
        &mut self,
        bytes: usize,
    ) -> Result<(Reservation<'_>, &mut Phase, &'h H), Error> {
        let total = add(self.memory, bytes)?;
        match self.phase {
            Phase::Executing => self.admit(Refillable::MemoryBytes, total, ()).await?,
            Phase::DamagedStorage => return Err(Error::InvalidState),
            Phase::Verifying { memory, .. } if total <= memory => self.check()?,
            Phase::Verifying { .. } | Phase::ExceededSavedExtent => {
                // The saved extent is not refillable. Keep this distinct from
                // a host limit on temporary storage when reporting the failure.
                self.phase = Phase::ExceededSavedExtent;
                return Err(Error::InvalidState);
            }
        }
        let memory = Reservation {
            memory: &mut self.memory,
            total,
        };
        Ok((memory, &mut self.phase, self.host))
    }
}

/// Keep the paying task borrowed as long as any block view is writable.
/// Bulk operations check ranges on those exact views before charging.
/// Only fuel waits or a nested growth can mutate the task during the loan.
pub struct BlockAccess<'a, 'h, H>(&'a mut Task<'h, H>);

impl<'h, H: Host> BlockAccess<'_, 'h, H> {
    pub const fn payer(&self) -> &Task<'h, H> {
        self.0
    }

    pub fn charge(self, work: usize) -> impl Future<Output = Result<(), Error>> + Send {
        self.0.charge(work)
    }
}

// Own the peer during a refill. A single-engine task pays with () and
// carries no peer pointer through its suspended parser frames.
struct Admission<'a, 'h, H, P> {
    task: &'a mut Task<'h, H>,
    peer: P,
}

impl<H: Host, P: MirrorPayer> Admission<'_, '_, H, P> {
    fn check(&mut self) -> Result<(), Error> {
        self.task.check_pair(&mut self.peer)
    }

    async fn admit(mut self, kind: Refillable, total: usize) -> Result<P, Error> {
        self.check()?;
        let resource = kind.resource();
        while let Limit::Finite(n) = self.task.policy.limit(resource) {
            let Some(request) = Request::shortfall(kind, n, total) else {
                break;
            };
            let grant = {
                let mut future = pin!(self.task.host.refill(request));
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
            self.task
                .policy
                .set(resource, Limit::Finite(add(n, amount.get())?));
        }
        Ok(self.peer)
    }
}

/// Empty host buffers do not allocate. When opening a store on a live
/// task, retain any stop across these infallible constructors before the
/// reader, host authorizer or adapter receives control.
pub struct EmptyBuffers<'h, H: Host> {
    host: &'h H,
    stopped: Option<Cell<bool>>,
}

impl<'h, H: Host> EmptyBuffers<'h, H> {
    /// Construction outside of an operation has no active payer.
    pub const fn new(host: &'h H) -> Self {
        Self {
            host,
            stopped: None,
        }
    }

    pub fn open<T>(
        task: Task<'h, H>,
        build: impl FnOnce(Task<'h, H>, &Self) -> T,
    ) -> Result<T, Error> {
        task.check()?;
        let source = Self {
            host: task.host(),
            stopped: Some(Cell::new(false)),
        };
        let value = build(task, &source);
        if source.stopped.is_some_and(Cell::into_inner) {
            return Err(Error::Cancelled);
        }
        Ok(value)
    }

    /// Only single-buffer constructors use this loan. Composite storage
    /// shares the source so a later constructor cannot clear an earlier stop.
    pub fn make<T>(&self, create: impl FnOnce(&'h H) -> T) -> T {
        let value = create(self.host);
        if let Some(stop) = &self.stopped
            && self.host.cancelled()
        {
            stop.set(true);
        }
        value
    }
}

/// Admitted memory is live only after commit. Dropping the reservation
/// preserves the previous balance without requiring rollback.
#[must_use]
pub struct Reservation<'a> {
    memory: &'a mut usize,
    total: usize,
}

impl Reservation<'_> {
    pub const fn commit(self) {
        *self.memory = self.total;
    }
}

enum Phase {
    Executing,
    Verifying { fuel: usize, memory: usize },
    ExceededSavedExtent,
    DamagedStorage,
}

/// Retire the payer before a host touches published storage. Only a
/// view of that buffer with the expected extent can restore the phase.
#[must_use]
struct PendingPrefix<'a, B> {
    phase: &'a mut Phase,
    previous: Phase,
    buffer: &'a mut B,
    expected: usize,
}

impl<'a, B> PendingPrefix<'a, B> {
    const fn new(phase: &'a mut Phase, buffer: &'a mut B, expected: usize) -> Self {
        let previous = core::mem::replace(phase, Phase::DamagedStorage);
        Self {
            phase,
            previous,
            buffer,
            expected,
        }
    }

    fn finish<T>(self) -> Result<(), Error>
    where
        B: AsRef<[T]>,
    {
        if self.buffer.as_ref().len() != self.expected {
            return Err(Error::InvalidState);
        }
        *self.phase = self.previous;
        Ok(())
    }
}

/// The stored capacity is the extent charged to the guest. Reserving a
/// replacement accounts for the peak where both allocations are live.
pub struct List<H: Storage, T: Send + Sync> {
    buffer: H::Buffer<T>,
    paid: Option<PaidCapacity>,
    // The interpreter, not a transient host view, issues indices.
    len: usize,
}
impl<H: Host, T: Send + Sync> List<H, T> {
    pub fn new(host: &H) -> Self {
        Self {
            buffer: host.buffer(),
            paid: None,
            len: 0,
        }
    }
    pub fn read(&self) -> Result<&[T], Error> {
        self.prefix().map_err(Error::from)
    }
    fn prefix(&self) -> Result<&[T], Trap> {
        let rows = self.buffer.as_ref();
        if rows.len() != self.len {
            return Err(Trap::InvalidState);
        }
        Ok(rows)
    }
    fn write_checked(&mut self, task: &Task<'_, H>) -> Result<&mut [T], Error> {
        self.write_extent(task, ())
    }

    fn write_extent(
        &mut self,
        task: &Task<'_, H>,
        peer: impl MirrorPayer,
    ) -> Result<&mut [T], Error> {
        if self.len > self.capacity() {
            return Err(Error::InvalidState);
        }
        task.write_extent(&mut self.buffer, self.len, peer)
    }

    pub const fn capacity(&self) -> usize {
        match &self.paid {
            Some(paid) => paid.extent,
            None => 0,
        }
    }

    fn check_owner(&self, task: &Task<'_, H>) -> Result<(), Error> {
        if let Some(paid) = &self.paid {
            paid.check_owner(task.account)?;
        }
        Ok(())
    }
    pub const fn count(&self) -> usize {
        self.len
    }
    pub fn at(&self, i: usize) -> Result<&T, Error> {
        self.read()?.get(i).ok_or(Error::InvalidState)
    }
    /// Admit the loan against the task backing this directory. A later
    /// operation on a nested allocation still needs its own paid access.
    pub fn write<'b>(&'b mut self, task: &'b Task<'_, H>) -> Result<&'b mut [T], Error> {
        self.lend(task, ())
    }

    /// Keep the payer borrowed while nested blocks grow or wait for fuel.
    pub fn blocks<'b>(&'b mut self, task: &BlockAccess<'b, '_, H>) -> Result<&'b mut [T], Error> {
        self.paired_rows(task, ())
    }

    pub fn paired_rows<'b>(
        &'b mut self,
        task: &BlockAccess<'b, '_, H>,
        peer: impl MirrorPayer,
    ) -> Result<&'b mut [T], Error> {
        self.lend(task.payer(), peer)
    }

    fn lend(&mut self, task: &Task<'_, H>, mut peer: impl MirrorPayer) -> Result<&mut [T], Error> {
        self.check_owner(task)?;
        let result = self.write_extent(task, &mut peer);
        task.check_pair(&mut peer)?;
        result
    }

    pub fn edit<'b>(&'b mut self, task: &'b Task<'_, H>, i: usize) -> Result<&'b mut T, Error> {
        self.write(task)?.get_mut(i).ok_or(Error::InvalidState)
    }
    /// The payer authorizes retiring this suffix, including rejected links.
    /// Keep stops from both reads and reconcile any irreversible cut.
    pub fn truncate(&mut self, task: &Task<'_, H>, len: usize) -> Result<(), Error> {
        self.check_owner(task)?;
        task.check()?;
        let old = self.read()?.len();
        task.check()?;
        if len > old {
            return Err(Error::InvalidState);
        }
        if len == old {
            return Ok(());
        }
        self.trim(task, len)
    }

    // After revocation another readable loan could stop the task and
    // strand counted vacancies. Commit the cut under the original payer.
    fn revoke_suffix(
        &mut self,
        task: &Task<'_, H>,
        len: usize,
        issued: impl Fn(usize, &T) -> bool,
        vacant: impl Fn() -> T,
    ) -> Result<(), Error> {
        if len >= self.len {
            return self.truncate(task, len);
        }
        let ids = len..self.len;
        let suffix = self
            .write(task)?
            .get_mut(len..)
            .ok_or(Error::InvalidState)?;
        for (id, row) in ids.zip(suffix.iter()) {
            if !issued(id, row) {
                return Err(Error::InvalidState);
            }
        }
        task.check()?;
        for row in suffix {
            *row = vacant();
        }
        self.trim(task, len)
    }

    // Once any change is irreversible, reconcile the length even if the
    // host stopped. Its next loan can clear the signal.
    fn trim(&mut self, task: &Task<'_, H>, len: usize) -> Result<(), Error> {
        self.buffer.truncate(len);
        let stop = task.check();
        self.retained(len)?;
        stop?;
        task.check()
    }

    fn retained(&mut self, len: usize) -> Result<(), Trap> {
        if self.buffer.as_ref().len() != len {
            return Err(Trap::InvalidState);
        }
        self.len = len;
        Ok(())
    }

    /// Append only into paid capacity, rolling back refusal or cancellation.
    pub fn insert_reserved(&mut self, task: &mut Task<'_, H>, item: T) -> Result<usize, Error> {
        self.check_owner(task)?;
        let index = self.count();
        self.appending(task, None, |pending| {
            pending.stage(item)?;
            Ok(index)
        })
    }

    // The caller cannot expose a partial suffix between the first host
    // write and publication, even if a writer or decoder unwinds.
    fn appending<'h, R, E>(
        &mut self,
        task: &mut Task<'h, H>,
        repair: Option<Repair<T>>,
        append: impl FnOnce(&mut Append<'_, 'h, H, T>) -> Result<R, E>,
    ) -> Result<R, E>
    where
        E: From<Error>,
    {
        let start = self.len;
        let mut pending = Append {
            list: self,
            task,
            start: Some(start),
            recovery: Recovery(repair),
        };
        let result = append(&mut pending);
        pending.start = None;
        if result.is_err() {
            pending.rollback(start)?;
        }
        result
    }

    pub async fn reserve(&mut self, task: &mut Task<'_, H>, capacity: usize) -> Result<(), Error> {
        self.check_owner(task)?;
        task.check()?;
        if self.capacity() >= capacity {
            return Ok(());
        }
        // The host may copy every initialized element during growth.
        let initialized = self.read()?.len();
        let change = self.replacement(task, capacity, initialized).await?;
        change.reserve()
    }

    async fn replacement<'a>(
        &'a mut self,
        task: &'a mut Task<'_, H>,
        extent: usize,
        copied: usize,
    ) -> Result<Replacement<'a, H, T>, Error> {
        self.check_owner(task)?;
        let bytes = mul(extent, size_of::<T>())?;
        let owner = task.account()?.stamp();
        task.charge(copied).await?;
        let (mut memory, phase, host) = task.admit_storage(bytes).await?;
        memory.total = sub(memory.total, mul(self.capacity(), size_of::<T>())?)?;
        Ok(Replacement {
            live: self,
            host,
            phase,
            memory,
            paid: PaidCapacity { owner, extent },
        })
    }

    pub async fn room(&mut self, task: &mut Task<'_, H>, n: usize) -> Result<(), Error> {
        self.check_owner(task)?;
        task.check()?;
        let next = add(self.read()?.len(), n)?;
        task.check()?;
        if next > self.capacity() {
            let target = task.growth(self.capacity(), next)?;
            self.reserve(task, target).await?;
        }
        Ok(())
    }
    pub async fn push(&mut self, task: &mut Task<'_, H>, item: T) -> Result<(), Error> {
        self.room(task, 1).await?;
        self.insert_reserved(task, item).map(|_| ())
    }
}

impl<H: Host, T: Send + Sync> List<H, Option<T>> {
    /// Verify the entire provisional suffix before invalidating its grants.
    pub fn revoke(
        &mut self,
        task: &Task<'_, H>,
        len: usize,
        issued: impl Fn(usize, &T) -> bool,
    ) -> Result<(), Error> {
        self.revoke_suffix(
            task,
            len,
            |id, row| row.as_ref().is_some_and(|v| issued(id, v)),
            || None,
        )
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
        let after = add(self.read()?.len(), count)?;
        task.check()?;
        self.appending(task, None, |pending| {
            pending.list.buffer.fill(count, value)?;
            pending.acknowledge(after, Ok(()))
        })
    }
}

type Repair<T> = fn(&mut [T], &mut T) -> Result<(), Error>;

/// Holds the original extent and its payer across synchronous host calls.
/// An interrupted append may already have rotated a live row into a vacancy.
struct Append<'a, 'h, H: Host, T: Send + Sync> {
    list: &'a mut List<H, T>,
    task: &'a mut Task<'h, H>,
    start: Option<usize>,
    recovery: Recovery<T>,
}

impl<H: Host, T: Send + Sync> Append<'_, '_, H, T> {
    /// Only the pending append may stage vacancies. A refused writer or
    /// unexpected extent can still displace issued rows into the suffix.
    /// Leave that suffix with its repair obligation until rollback.
    fn stage(&mut self, item: T) -> Result<(), Error> {
        self.task.check()?;
        let list = &mut *self.list;
        let next = add(list.len, 1)?;
        if list.buffer.as_ref().len() != list.len || next > list.capacity() {
            return Err(Error::InvalidState);
        }
        self.task.check()?;
        let result = match list.buffer.vacant() {
            Ok(write) => {
                self.task.check()?;
                write(item);
                Ok(())
            }
            Err(error) => Err(error),
        };
        self.acknowledge(next, result)
    }

    fn acknowledge(&mut self, next: usize, result: Result<(), Allocation>) -> Result<(), Error> {
        let list = &mut *self.list;
        willclimb_storage::AppendReceipt::inspect(&list.buffer, result, self.task.check())
            .acknowledge(&mut list.len, next, || self.task.check())
    }

    fn rollback(&mut self, start: usize) -> Result<(), Error> {
        let capacity = self.list.capacity();
        let recovery = &mut self.recovery;
        self.task.rollback(
            &mut self.list.buffer,
            start,
            self.list.len,
            |buffer, extent| {
                if recovery.0.is_some() {
                    let view = writable(buffer, extent..=capacity)?;
                    let (prefix, suffix) = view
                        .split_at_mut_checked(start)
                        .ok_or(Error::InvalidState)?;
                    recovery.restore(prefix, suffix)?;
                }
                Ok(())
            },
        )?;
        self.list.len = start;
        Ok(())
    }
}

impl<H: Host, T: Send + Sync> Drop for Append<'_, '_, H, T> {
    fn drop(&mut self) {
        if let Some(start) = self.start.take() {
            let _status = self.rollback(start);
        }
    }
}

/// A successful repair discharges this obligation on the current writable
/// loan. Borrowing again during rollback can displace the same rows again.
struct Recovery<T>(Option<Repair<T>>);

impl<T> Recovery<T> {
    fn restore(&mut self, prefix: &mut [T], suffix: &mut [T]) -> Result<(), Error> {
        let repair = self.0.ok_or(Error::InvalidState)?;
        for slot in suffix {
            repair(prefix, slot)?;
        }
        self.0 = None;
        Ok(())
    }
}

/// An immutable payload issued in place only after a successful append.
pub struct Published<T>(Option<T>);

impl<T> Published<T> {
    pub const fn value(&self) -> Option<&T> {
        self.0.as_ref()
    }
}

/// Only the account that paid for the old extent can retire that charge
/// on replacement. The receipt stays private and travels with the buffer.
struct PaidCapacity {
    owner: Stamp,
    extent: usize,
}

impl PaidCapacity {
    fn check_owner(&self, account: Option<Identity>) -> Result<(), Error> {
        if !account.is_some_and(|id| id.matches(&ACCOUNTS, self.owner)) {
            return Err(Error::InvalidState);
        }
        Ok(())
    }
}

/// Admit the replacement peak before touching storage. Keep both the
/// old list and its payer borrowed until they exchange the same charge.
#[must_use]
struct Replacement<'a, H: Storage, T: Send + Sync> {
    live: &'a mut List<H, T>,
    host: &'a H,
    phase: &'a mut Phase,
    memory: Reservation<'a>,
    paid: PaidCapacity,
}

impl<H: Storage, T: Send + Sync> Replacement<'_, H, T> {
    fn reserve(self) -> Result<(), Error> {
        let prefix = PendingPrefix::new(self.phase, &mut self.live.buffer, self.live.len);
        let result = prefix.buffer.reserve(self.paid.extent);
        if result.is_ok() {
            // Account for an accepted capacity even if the next view fails.
            self.live.paid = Some(self.paid);
            self.memory.commit();
        }
        // The integrity probe can clear a reservation stop. Damage still
        // takes precedence and leaves the payer closed to further use.
        let stopped = self.host.cancelled();
        prefix.finish()?;
        if stopped || self.host.cancelled() {
            return Err(Error::Cancelled);
        }
        result.map_err(Error::from)
    }

    const fn commit(self) {
        self.live.paid = Some(self.paid);
        self.memory.commit();
    }
}

/// Append-only rows whose index is an immutable guest identity. A refused
/// append is recoverable only while all previous indices still exist.
pub struct Registry<H: Host, T: Send + Sync> {
    rows: List<H, T>,
}

impl<H: Host, T: Send + Sync> Registry<H, T> {
    pub fn new(host: &H) -> Self {
        Self {
            rows: List::new(host),
        }
    }

    pub const fn capacity(&self) -> usize {
        self.rows.capacity()
    }

    pub const fn count(&self) -> usize {
        self.rows.count()
    }

    pub fn read(&self) -> Result<&[T], Error> {
        self.rows.read()
    }

    // A successful host read can stop the payer. Check before the next
    // loan can clear that signal.
    fn paid_rows(&self, task: &Task<'_, H>) -> Result<&[T], Error> {
        self.rows.check_owner(task)?;
        task.check()?;
        let rows = self.read();
        task.check()?;
        rows
    }

    pub fn reserve(
        &mut self,
        task: &mut Task<'_, H>,
        capacity: usize,
    ) -> impl Future<Output = Result<(), Error>> {
        self.rows.reserve(task, capacity)
    }

    pub fn room_for_one(
        &mut self,
        task: &mut Task<'_, H>,
    ) -> impl Future<Output = Result<(), Error>> {
        self.rows.room(task, 1)
    }

    fn publish(&mut self, task: &mut Task<'_, H>, item: T) -> Result<usize, Error> {
        self.rows.insert_reserved(task, item)
    }
}

// Segment rows are move-only. Their constructors above the host boundary
// bind the position at publication, so raw reinsertion must stay unavailable.
impl<H: Host, T: Copy + Send + Sync> Registry<H, T> {
    pub fn get(&self, index: usize) -> Result<T, Error> {
        self.read()?.get(index).copied().ok_or(Error::InvalidState)
    }

    pub async fn insert(&mut self, task: &mut Task<'_, H>, item: T) -> Result<usize, Error> {
        self.room_for_one(task).await?;
        self.insert_reserved(task, item)
    }

    /// Restore uses only recorded capacity. On success the storage adapter
    /// already verifies that the initialized extent increased by one.
    pub fn insert_reserved(&mut self, task: &mut Task<'_, H>, item: T) -> Result<usize, Error> {
        self.publish(task, item)
    }
}

// Keep the payload private until an acknowledged append lends the new
// cell. Even a retained row from a failed attempt then carries no grant.
impl<H: Host, T: Send + Sync> Registry<H, Published<T>> {
    fn initialize_reserved(&mut self, task: &mut Task<'_, H>, item: T) -> Result<usize, Error>
    where
        T: Positioned,
    {
        if item.position() != self.count() {
            return Err(Error::InvalidState);
        }
        self.rows.check_owner(task)?;
        let index = self.count();
        let repair: Repair<Published<T>> = |prefix, slot| {
            recover_displaced(prefix, slot, |row| row.value().map(Positioned::position))
        };
        self.rows.appending(task, Some(repair), |pending| {
            pending.stage(Published(None))?;
            let Append {
                list,
                task,
                recovery,
                ..
            } = pending;
            let rows = list.write_checked(task)?;
            let (slot, prefix) = rows.split_last_mut().ok_or(Error::InvalidState)?;
            recovery.restore(prefix, core::slice::from_mut(slot))?;
            task.check()?;
            slot.0 = Some(item);
            Ok(index)
        })
    }
}

/// Collected grants must not enter a host buffer until a slot is acknowledged.
/// A failed append and its retry share both the batch and the ordinal.
pub type ImportRows<H, T> = Registry<H, Published<ImportRow<T>>>;

pub struct ImportBatch(Identity);

pub struct ImportRow<T> {
    batch: Stamp,
    ordinal: usize,
    source: T,
}

impl<T: Send + Sync> Positioned for ImportRow<T> {
    fn position(&self) -> usize {
        self.ordinal
    }
}

impl<H: Host, T: Copy + Send + Sync> ImportRows<H, T> {
    pub async fn begin(
        &mut self,
        task: &mut Task<'_, H>,
        count: usize,
    ) -> Result<ImportBatch, Error> {
        self.rows.truncate(task, 0)?;
        self.rows.room(task, count).await?;
        Ok(ImportBatch(IMPORTS.issue().ok_or(Error::Exhaustion)?))
    }

    pub fn collect(
        &mut self,
        task: &mut Task<'_, H>,
        batch: &ImportBatch,
        source: T,
    ) -> Result<(), Error> {
        let row = ImportRow {
            batch: batch.0.stamp(),
            ordinal: self.count(),
            source,
        };
        self.initialize_reserved(task, row).map(|_| ())
    }

    pub fn source(
        &self,
        task: &Task<'_, H>,
        batch: &ImportBatch,
        ordinal: usize,
    ) -> Result<T, Error> {
        let row = self
            .paid_rows(task)?
            .get(ordinal)
            .and_then(Published::value)
            .ok_or(Error::InvalidState)?;
        if row.ordinal != ordinal || !batch.0.matches(&IMPORTS, row.batch) {
            return Err(Error::InvalidState);
        }
        Ok(row.source)
    }
}

/// Authority to undo the insertion of one provisional wrapper. Existing
/// addresses and raw ordinals cannot supply this permission.
#[must_use]
pub struct WrapperIssue {
    write: Identity,
    id: WrappedId,
    reference: EqRef,
}

impl WrapperIssue {
    pub const fn id(&self) -> WrappedId {
        self.id
    }

    fn claim(self, current: Option<Stamp>) -> Result<(usize, EqRef), Error> {
        if current.is_some_and(|stamp| self.write.matches(&WRAPPER_WRITES, stamp)) {
            Ok((self.id.0, self.reference))
        } else {
            Err(Error::InvalidState)
        }
    }
}

/// Published wrapper addresses form a bijection with the interned references.
pub struct Wrappers<H: Host> {
    entries: Registry<H, Published<WrapperRow>>,
    // The same payer can fund other lists and a revoked address can be
    // reused for exactly the same value. Only this insertion may undo it.
    provisional: Option<Stamp>,
}

impl<H: Host> Wrappers<H> {
    pub fn new(host: &H) -> Self {
        Self {
            entries: Registry::new(host),
            provisional: None,
        }
    }

    pub const fn count(&self) -> usize {
        self.entries.count()
    }

    pub const fn capacity(&self) -> usize {
        self.entries.capacity()
    }

    pub fn reserve(
        &mut self,
        task: &mut Task<'_, H>,
        capacity: usize,
    ) -> impl Future<Output = Result<(), Error>> {
        self.entries.reserve(task, capacity)
    }

    pub fn room_for_one(
        &mut self,
        task: &mut Task<'_, H>,
    ) -> impl Future<Output = Result<(), Error>> {
        self.entries.room_for_one(task)
    }

    /// Lookup, interning and restore use the same admitted view. A matching
    /// cached slot cannot authorize a reference if the loan stopped its payer.
    pub fn read<'v>(&'v self, task: &'v Task<'_, H>) -> Result<&'v [Published<WrapperRow>], Error> {
        self.entries.rows.check_owner(task)?;
        task.check()?;
        let rows = self.entries.read()?;
        task.check()?;
        Ok(rows)
    }

    /// Revoke provisional wrappers before another link can reuse their addresses.
    pub fn reject_imports(&mut self, task: &Task<'_, H>, count: usize) -> Result<(), Error> {
        self.entries.rows.revoke_suffix(
            task,
            count,
            |id, row| WrapperRow::at(row.value(), id).is_ok(),
            || Published(None),
        )
    }

    pub fn issue_wrapper(
        &mut self,
        task: &mut Task<'_, H>,
        reference: EqRef,
    ) -> Result<WrapperIssue, Error> {
        let write = WRAPPER_WRITES.issue().ok_or(Error::Exhaustion)?;
        let id = self.insert_wrapper(task, reference)?;
        self.provisional = Some(write.stamp());
        Ok(WrapperIssue {
            write,
            id,
            reference,
        })
    }

    /// Undo one unpublished wrapper even if its writer stopped. An
    /// unacknowledged rollback retires the task, as for failed appends.
    pub fn abort_wrapper(
        &mut self,
        task: &mut Task<'_, H>,
        issue: WrapperIssue,
    ) -> Result<(), Error> {
        let rows = &mut self.entries.rows;
        rows.check_owner(task)?;
        let (first, reference) = issue.claim(self.provisional)?;
        if rows.len.checked_sub(1) != Some(first) {
            return Err(Error::InvalidState);
        }
        let capacity = rows.capacity();
        task.rollback(&mut rows.buffer, first, rows.len, |buffer, extent| {
            let row = writable(buffer, extent..=capacity)?
                .get_mut(first)
                .ok_or(Error::InvalidState)?;
            if WrapperRow::at(row.value(), first)? != reference {
                return Err(Error::InvalidState);
            }
            *row = Published(None);
            Ok(())
        })?;
        rows.len = first;
        self.provisional = None;
        Ok(())
    }

    pub fn insert_wrapper(
        &mut self,
        task: &mut Task<'_, H>,
        value: EqRef,
    ) -> Result<WrappedId, Error> {
        let row = WrapperRow::new(self.count(), value)?;
        let id = self.entries.initialize_reserved(task, row)?;
        self.provisional = None;
        Ok(WrappedId(id))
    }

    /// Verify the suffix on the exact writable view used for comparison.
    /// No caller can borrow or permute issued addresses, including while
    /// the prefix is temporarily ordered by reference instead of position.
    pub fn distinct_prefix(
        &mut self,
        task: &Task<'_, H>,
        prefix: usize,
        mut inspect: impl FnMut(WrappedId, EqRef) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        self.entries.rows.check_owner(task)?;
        task.check()?;
        if prefix > self.entries.rows.count() {
            return Err(Error::InvalidState);
        }
        let rows = self.entries.rows.write_checked(task)?;
        for (id, row) in rows.iter().enumerate() {
            task.check()?;
            inspect(WrappedId(id), WrapperRow::at(row.value(), id)?)?;
        }
        let rows = rows.get_mut(..prefix).ok_or(Error::InvalidState)?;
        task.check()?;
        WrapperRow::distinct(rows)
    }
}

// Each paid slot costs at least four bytes, so its ordinal leaves
// two bits for the reference kind. Keep the full object index.
pub struct WrapperRow {
    address: NonZeroUsize,
    payload: usize,
}

const _: [(); size_of::<EqRef>()] = [(); size_of::<Published<WrapperRow>>()];

impl WrapperRow {
    fn new(id: usize, value: EqRef) -> Result<Self, Error> {
        let (tag, payload) = match value {
            EqRef::I31(n) => (
                KIND_I31,
                usize::try_from(n.unsigned()).map_err(|_| Error::Overflow)?,
            ),
            EqRef::Struct(i) => (KIND_STRUCT, i),
            EqRef::Array(i) => (KIND_ARRAY, i),
        };
        let address = id.checked_mul(STRIDE).ok_or(Error::Overflow)? | tag;
        let address = NonZeroUsize::new(address).ok_or(Error::InvalidState)?;
        Ok(Self { address, payload })
    }

    pub fn at(slot: Option<&Self>, id: usize) -> Result<EqRef, Error> {
        let row = slot.ok_or(Error::InvalidState)?;
        if row.position() != id {
            return Err(Error::InvalidState);
        }
        match row.address.get() & KIND_MASK {
            KIND_I31 => u32::try_from(row.payload)
                .ok()
                .and_then(I31::new)
                .map(EqRef::I31)
                .ok_or(Error::InvalidState),
            KIND_STRUCT => Ok(EqRef::Struct(row.payload)),
            KIND_ARRAY => Ok(EqRef::Array(row.payload)),
            _ => Err(Error::InvalidState),
        }
    }

    fn distinct(rows: &mut [Published<Self>]) -> Result<bool, Error> {
        let distinct = Self::check_keys(rows);
        // WrapperRow::at proved a permutation of the ordinals on this exclusive
        // slice. Each swap fixes a new destination permanently, since its
        // ordinal occurs just once. Once all others are fixed, so is zero.
        for id in 1..rows.len() {
            loop {
                let row = rows
                    .get(id)
                    .and_then(Published::value)
                    .ok_or(Error::InvalidState)?;
                let target = row.position();
                if target == id {
                    break;
                }
                Self::exchange(rows, id, target)?;
            }
        }
        distinct
    }

    // Keep the prepaid O(n log n) bound without recursion, another
    // allocation or the standard sort's panicking comparison guard.
    fn check_keys(rows: &mut [Published<Self>]) -> Result<bool, Error> {
        for root in (0..(rows.len() >> 1)).rev() {
            Self::sift(rows, root)?;
        }
        for end in (1..rows.len()).rev() {
            Self::exchange(rows, 0, end)?;
            Self::sift(rows.get_mut(..end).ok_or(Error::InvalidState)?, 0)?;
            if Self::key(rows, 0)? == Self::key(rows, end)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn sift(rows: &mut [Published<Self>], mut root: usize) -> Result<(), Error> {
        while root < rows.len() >> 1 {
            let left = add(mul(root, 2)?, 1)?;
            let right = add(left, 1)?;
            let larger = if right < rows.len() && Self::key(rows, left)? < Self::key(rows, right)? {
                right
            } else {
                left
            };
            if Self::key(rows, root)? >= Self::key(rows, larger)? {
                break;
            }
            Self::exchange(rows, root, larger)?;
            root = larger;
        }
        Ok(())
    }

    fn key(rows: &[Published<Self>], i: usize) -> Result<(usize, usize), Error> {
        let row = rows
            .get(i)
            .and_then(Published::value)
            .ok_or(Error::InvalidState)?;
        Ok((row.address.get() & KIND_MASK, row.payload))
    }

    fn exchange(rows: &mut [Published<Self>], a: usize, b: usize) -> Result<(), Error> {
        let [from, to] = rows
            .get_disjoint_mut([a, b])
            .map_err(|_| Error::InvalidState)?;
        core::mem::swap(from, to);
        Ok(())
    }
}

impl Positioned for WrapperRow {
    fn position(&self) -> usize {
        self.address.get() >> KIND_BITS
    }
}

/// An immutable segment contains only references. Keep each reference's
/// absolute position even when the host returns a full but permuted slice.
pub struct ElementCell {
    position: usize,
    _reserved: [u8; ELEMENT_RESERVED],
    reference: Reference,
}

impl<H: Host> Registry<H, ElementCell> {
    pub fn publish_reference(
        &mut self,
        task: &mut Task<'_, H>,
        reference: Reference,
    ) -> Result<(), Error> {
        let position = self.count();
        self.publish(
            task,
            ElementCell {
                position,
                reference,
                _reserved: [0; ELEMENT_RESERVED],
            },
        )?;
        Ok(())
    }

    pub fn segment(
        &self,
        task: &Task<'_, H>,
        span: willclimb_types::Span,
    ) -> Result<ElementItems<'_>, Error> {
        Ok(ElementItems {
            start: span.start,
            cells: span.slice(self.paid_rows(task)?)?,
        })
    }
}

#[derive(Clone, Copy, Default)]
pub struct ElementItems<'a> {
    start: usize,
    cells: &'a [ElementCell],
}

impl<'a> ElementItems<'a> {
    pub const fn len(self) -> usize {
        self.cells.len()
    }

    pub const fn is_empty(self) -> bool {
        self.cells.is_empty()
    }

    pub fn slice(self, range: Range<usize>) -> Result<Self, Error> {
        Ok(Self {
            start: add(self.start, range.start)?,
            cells: self.cells.get(range).ok_or(Error::InvalidState)?,
        })
    }

    pub fn at(self, i: usize) -> Result<Value, Error> {
        let cell = self.cells.get(i).ok_or(Error::InvalidState)?;
        if cell.position != add(self.start, i)? {
            return Err(Error::InvalidState);
        }
        Ok(Value::Ref(cell.reference))
    }

    /// Check the entire funded range before any write to a published object.
    pub fn check(self) -> Result<(), Error> {
        for i in 0..self.len() {
            self.at(i)?;
        }
        Ok(())
    }

    pub fn values(self) -> Result<impl ExactSizeIterator<Item = Value> + 'a, Error> {
        self.check()?;
        Ok(self.cells.iter().map(|cell| Value::Ref(cell.reference)))
    }
}

/// Data offsets and lengths belong to the immutable module. Only availability
/// can change, and a host must keep it at the position that was issued.
pub struct DataSegment {
    position: usize,
    dropped: bool,
}

impl DataSegment {
    const fn check(&self, index: usize) -> Result<(), Error> {
        if self.position != index {
            return Err(Error::InvalidState);
        }
        Ok(())
    }
}

impl<H: Host> Registry<H, DataSegment> {
    pub fn publish_data(&mut self, task: &mut Task<'_, H>, dropped: bool) -> Result<(), Error> {
        let segment = DataSegment {
            position: self.count(),
            dropped,
        };
        self.publish(task, segment)?;
        Ok(())
    }

    pub fn dropped(&self, task: &Task<'_, H>, index: usize) -> Result<bool, Error> {
        let segment = self
            .paid_rows(task)?
            .get(index)
            .ok_or(Error::InvalidState)?;
        segment.check(index)?;
        Ok(segment.dropped)
    }

    pub fn drop_data(&mut self, task: &Task<'_, H>, index: usize) -> Result<(), Error> {
        self.rows.check_owner(task)?;
        let segment = self
            .rows
            .write_checked(task)?
            .get_mut(index)
            .ok_or(Error::InvalidState)?;
        segment.check(index)?;
        task.check()?;
        segment.dropped = true;
        Ok(())
    }
}

/// Keep the evaluated items even after drop so a checkpoint can retain
/// all their references. The module supplies the only possible live length.
pub struct ElementSegment {
    position: usize,
    start: usize,
}

impl ElementSegment {
    // A charged slice of two-word records cannot have this many positions.
    // Tag the position so the live storage charge stays equal to a span.
    const DROPPED: usize = isize::MIN.unsigned_abs();

    const fn check(&self, index: usize) -> Result<(), Error> {
        if self.position & !Self::DROPPED != index {
            return Err(Error::InvalidState);
        }
        Ok(())
    }
}

impl<H: Host> Registry<H, ElementSegment> {
    pub fn publish_element(
        &mut self,
        task: &mut Task<'_, H>,
        start: usize,
        dropped: bool,
    ) -> Result<(), Error> {
        let index = self.count();
        if index >= ElementSegment::DROPPED {
            return Err(Error::InvalidState);
        }
        let position = if dropped {
            index | ElementSegment::DROPPED
        } else {
            index
        };
        self.publish(task, ElementSegment { position, start })?;
        Ok(())
    }

    pub fn element(
        &self,
        task: &Task<'_, H>,
        index: usize,
        declaration: &willclimb_types::Element,
    ) -> Result<willclimb_types::Span, Error> {
        let segment = self
            .paid_rows(task)?
            .get(index)
            .ok_or(Error::InvalidState)?;
        segment.check(index)?;
        let len = if segment.position & ElementSegment::DROPPED == 0 {
            declaration.items.len
        } else {
            0
        };
        Ok(willclimb_types::Span {
            start: segment.start,
            len,
        })
    }

    pub fn drop_segment(&mut self, task: &Task<'_, H>, index: usize) -> Result<(), Error> {
        self.rows.check_owner(task)?;
        let segment = self
            .rows
            .write_checked(task)?
            .get_mut(index)
            .ok_or(Error::InvalidState)?;
        segment.check(index)?;
        task.check()?;
        segment.position |= ElementSegment::DROPPED;
        Ok(())
    }
}

/// Only the latest pending operation can resume. The depth is an engine
/// decision, never a fresh estimate from the host's view of its storage.
pub type PendingStack<H, T> = StackRows<H, T, false>;

/// Removal of even the last callback must revoke its host-visible ticket.
pub type PendingCallbacks<H, T> = ControlRows<H, Issued<T>, true>;

pub struct StackRows<H: Host, T: Copy + Send + Sync, const REVOKE: bool>(Registry<H, T>);

impl<H: Host, T: Copy + Send + Sync, const REVOKE: bool> StackRows<H, T, REVOKE> {
    pub fn new(host: &H) -> Self {
        Self(Registry::new(host))
    }

    pub const fn capacity(&self) -> usize {
        self.0.capacity()
    }

    pub const fn count(&self) -> usize {
        self.0.count()
    }

    pub fn reserve(
        &mut self,
        task: &mut Task<'_, H>,
        capacity: usize,
    ) -> impl Future<Output = Result<(), Error>> {
        self.0.reserve(task, capacity)
    }

    pub fn last(&self) -> Result<Option<T>, Error> {
        Ok(self.0.read()?.last().copied())
    }
}
impl<H: Host, T: Copy + Send + Sync> PendingStack<H, T> {
    pub fn push(
        &mut self,
        task: &mut Task<'_, H>,
        item: T,
    ) -> impl Future<Output = Result<usize, Error>> {
        self.0.insert(task, item)
    }

    pub fn truncate(&mut self, task: &Task<'_, H>, depth: usize) -> Result<(), Error> {
        if depth > self.count() {
            return Err(Error::Argument);
        }
        self.0.rows.truncate(task, depth)
    }
}

impl<H: Host, T: Copy + Send + Sync> StackRows<H, Control<T>, true> {
    async fn append(&mut self, task: &mut Task<'_, H>, value: T) -> Result<usize, Error>
    where
        T: ControlTarget,
    {
        self.0.room_for_one(task).await?;
        self.issue(task, value)
    }

    /// A host can retain a rejected append and return it at the next
    /// accepted position. Only the acknowledged slot receives a payload.
    fn issue(&mut self, task: &mut Task<'_, H>, value: T) -> Result<usize, Error>
    where
        T: ControlTarget,
    {
        self.issue_after(task, value, |_| Ok(()))
    }

    // Keep the admitted slot vacant until the paired control transition
    // commits. Neither an error nor a host unwind can leave a live label.
    fn issue_after(
        &mut self,
        task: &mut Task<'_, H>,
        value: T,
        before: impl FnOnce(&mut Task<'_, H>) -> Result<(), Error>,
    ) -> Result<usize, Error>
    where
        T: ControlTarget,
    {
        let rows = &mut self.0.rows;
        rows.check_owner(task)?;
        let index = rows.count();
        let repair: Repair<Control<T>> = |prefix, slot| {
            if matches!(slot, Control::Empty(_)) {
                return Ok(());
            }
            recover_displaced(prefix, slot, |entry| match entry {
                Control::Live(target) => target.position(),
                Control::Empty(_) => None,
            })?;
            // An unpositioned frame cannot be given a guessed address.
            if !matches!(slot, Control::Empty(Vacancy::New)) {
                return Err(Error::InvalidState);
            }
            Ok(())
        };
        rows.appending(task, Some(repair), |pending| {
            pending.stage(Control::Empty(Vacancy::New))?;
            let Append {
                list: rows,
                task,
                recovery,
                ..
            } = pending;
            let (slot, prefix) = rows
                .write_checked(task)?
                .split_last_mut()
                .ok_or(Error::InvalidState)?;
            let displaced = matches!(slot, Control::Live(_));
            // A cancelled writer may have rotated issued labels into the suffix.
            if recovery
                .restore(prefix, core::slice::from_mut(slot))
                .is_err()
            {
                task.phase = Phase::DamagedStorage;
                return Err(Error::InvalidState);
            }
            if displaced {
                task.check()?;
                return Err(Error::InvalidState);
            }
            if !matches!(slot, Control::Empty(Vacancy::New)) {
                return Err(Error::InvalidState);
            }
            task.check()?;
            before(task)?;
            *slot = Control::Live(value);
            Ok(index)
        })
    }

    fn retire_with<'s>(
        &mut self,
        payer: Option<&Task<'_, H>>,
        depth: usize,
        matches: impl Fn(usize, &T) -> bool,
        before: impl FnOnce() -> Result<Option<Retirement<'s, H>>, Error>,
    ) -> Result<(), Error>
    where
        H: 's,
    {
        // The host can retain truncated rows outside its visible prefix.
        // Revoke targets before their stack positions become reusable.
        if depth < self.count() {
            // Unwinding must revoke discarded positions even when the
            // caller stops. A normal pop must instead preserve the stack.
            let rows = match payer {
                Some(task) => self.0.rows.write_checked(task)?,
                None => {
                    let list = &mut self.0.rows;
                    if list.len > list.capacity() {
                        return Err(Error::InvalidState);
                    }
                    writable(&mut list.buffer, list.len..=list.len)?
                }
            };
            let positions = depth..rows.len();
            let discarded = rows.get_mut(depth..).ok_or(Error::InvalidState)?;
            // A host may substitute an earlier tombstone on this very borrow
            // and retain the live row for replay. Reject before revoking any
            // of the suffix so a transient mismatch does not strand holes.
            for (index, row) in positions.zip(discarded.iter()) {
                if !matches!(row, Control::Live(value) if matches(index, value)) {
                    return Err(Error::InvalidState);
                }
            }
            let retirement = before()?;
            discarded.fill(Control::Empty(Vacancy::Retired));
            // write checked the full extent. Reading it again could fail
            // after revocation and leave tombstones in the live prefix.
            let list = &mut self.0.rows;
            list.buffer.truncate(depth);
            if let Some(retirement) = retirement {
                retirement.observe();
            }
            return list.retained(depth).map_err(Error::from);
        }
        if depth > self.count() {
            return Err(Error::Argument);
        }
        self.0.read()?;
        before().map(|_| ())
    }
}

/// Carries the initiating payer and late stop through irreversible control cuts.
struct Retirement<'s, H: Host> {
    host: &'s H,
    completion: &'s mut Result<(), Error>,
}

impl<H: Host> Retirement<'_, H> {
    fn observe(self) {
        // Reading the retained prefix is necessary even on cancellation,
        // but the read itself can clear the host signal.
        if self.completion.is_ok() && self.host.cancelled() {
            *self.completion = Err(Error::Cancelled);
        }
    }
}

trait ControlTarget {
    fn position(&self) -> Option<usize>;
}

// The empty variant carries its own tag inside the spare space of a
// non-live row. A retired target is never an append vacancy.
#[derive(Clone, Copy)]
enum Control<T> {
    Live(T),
    Empty(Vacancy),
}

#[derive(Clone, Copy)]
enum Vacancy {
    New,
    Retired,
}

const _: [(); size_of::<Frame>()] = [(); size_of::<Control<Frame>>()];

/// Structured branches and exception handlers can only select a label at
/// the position where the engine entered its control construct.
pub type Labels<H, T> = ControlRows<H, Issued<T>>;

/// Only a live activation supplies an instruction position.
pub type Frames<H> = ControlRows<H, Frame>;

/// A control target may only be issued in its live state.
pub struct ControlRows<H: Host, T: Copy + Send + Sync, const CALLBACK: bool = false> {
    rows: StackRows<H, Control<T>, true>,
}

impl<H: Host, T: Copy + Send + Sync, const CALLBACK: bool> ControlRows<H, T, CALLBACK> {
    pub fn new(host: &H) -> Self {
        Self {
            rows: StackRows::new(host),
        }
    }

    pub fn check_owner(&self, task: &Task<'_, H>) -> Result<(), Error> {
        self.rows.0.rows.check_owner(task)
    }

    pub const fn capacity(&self) -> usize {
        self.rows.capacity()
    }

    pub const fn count(&self) -> usize {
        self.rows.count()
    }

    pub fn reserve(
        &mut self,
        task: &mut Task<'_, H>,
        capacity: usize,
    ) -> impl Future<Output = Result<(), Error>> {
        self.rows.reserve(task, capacity)
    }
}

impl<H: Host, T: Copy + Send + Sync, const CALLBACK: bool> ControlRows<H, Issued<T>, CALLBACK> {
    /// A cancellation error here precedes the cut. Record a later stop
    /// separately, before reading back the host's retained prefix.
    fn retire_suffix(
        &mut self,
        task: &Task<'_, H>,
        depth: usize,
        completion: &mut Result<(), Error>,
    ) -> Result<(), Error> {
        self.check_owner(task)?;
        self.rows.retire_with(
            Some(task),
            depth,
            |i, row| row.index == i,
            || {
                task.check()?;
                Ok(Some(Retirement {
                    host: task.host(),
                    completion,
                }))
            },
        )
    }
}

/// Only cancellation before revocation leaves a ticket safe to retry.
/// The host may stop or damage storage after losing the issued row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RevocationError {
    Retry,
    Stopped(Error),
}

impl<H: Host, T: Interruptible + Copy + Send + Sync> PendingCallbacks<H, T> {
    /// Return the ticket for the row installed by the checked writable loan.
    /// A fallible read after issuance could strand it without a caller.
    pub async fn issue(
        &mut self,
        task: &mut Task<'_, H>,
        request: T::Request,
    ) -> Result<T::Ticket, Error> {
        let index = self.count();
        let (value, ticket) = T::prepare(index, request)?;
        self.rows.append(task, Issued { index, value }).await?;
        Ok(ticket)
    }

    pub fn retire(&mut self, task: &Task<'_, H>, depth: usize) -> Result<(), RevocationError> {
        let mut completion = Ok(());
        if let Err(error) = self.retire_suffix(task, depth, &mut completion) {
            return Err(if matches!(error, Error::Cancelled) {
                RevocationError::Retry
            } else {
                RevocationError::Stopped(error)
            });
        }
        completion
            .and_then(|()| task.check())
            .map_err(RevocationError::Stopped)
    }

    /// Authenticate an earlier entry without exposing its pending operation.
    pub fn matches(
        &self,
        task: &Task<'_, H>,
        index: usize,
        ticket: &T::Ticket,
    ) -> Result<bool, Error> {
        Ok(matches!(self.rows.0.paid_rows(task)?.get(index),
            Some(Control::Live(p)) if p.index == index && p.value.matches(index, ticket)))
    }

    pub fn last(&self, task: &Task<'_, H>) -> Result<Option<T>, Error> {
        let Some(row) = self.rows.0.paid_rows(task)?.last() else {
            return Ok(None);
        };
        let Control::Live(row) = row else {
            return Err(Error::InvalidState);
        };
        if row.index != sub(self.count(), 1)? {
            return Err(Error::InvalidState);
        }
        Ok(Some(row.value))
    }
}

impl<H: Host, T: Copy + Send + Sync> Labels<H, T> {
    pub fn push(
        &mut self,
        task: &mut Task<'_, H>,
        value: T,
    ) -> impl Future<Output = Result<usize, Error>> {
        let index = self.count();
        self.rows.append(task, Issued { index, value })
    }
}

impl<H: Host, T: BranchLabel> Labels<H, T> {
    pub fn retire(&mut self, task: &Task<'_, H>, depth: usize) -> Result<(), Error> {
        let mut completion = Ok(());
        self.retire_suffix(task, depth, &mut completion)?;
        completion
    }

    /// Hold the checked writable suffix until the caller's operation succeeds.
    /// Borrowing again after that operation could expose a different host view.
    fn truncate_after(
        &mut self,
        depth: usize,
        before: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.rows.retire_with(
            None,
            depth,
            |i, row| row.index == i,
            || before().map(|()| None),
        )
    }

    /// Retire a branch's labels with the same payer that committed the frame.
    fn retire_after<'s>(
        &mut self,
        task: &Task<'_, H>,
        depth: usize,
        before: impl FnOnce() -> Result<Retirement<'s, H>, Error>,
    ) -> Result<(), Error>
    where
        H: 's,
    {
        self.rows.retire_with(
            Some(task),
            depth,
            |i, row| row.index == i,
            || {
                task.check()?;
                before().map(Some)
            },
        )
    }

    /// A host resize can move complete rows without changing the extent.
    pub fn target(&self, depth: usize) -> Result<(usize, T), Error> {
        let index = sub(sub(self.count(), 1)?, depth)?;
        Ok((index, self.at(index)?))
    }

    pub fn at(&self, index: usize) -> Result<T, Error> {
        let Control::Live(row) = self.rows.0.get(index)? else {
            return Err(Error::InvalidState);
        };
        if row.index != index {
            return Err(Error::InvalidState);
        }
        Ok(row.value)
    }

    pub fn pop(&mut self, task: &Task<'_, H>) -> Result<T, Error> {
        self.check_owner(task)?;
        task.check()?;
        let (index, label) = self.target(0)?;
        self.retire(task, index)?;
        Ok(label)
    }

    /// Enter a block or replace a popped handler without a suspension.
    pub fn put_label(&mut self, task: &mut Task<'_, H>, label: T) -> Result<(), Error> {
        self.put_after(task, label, |_| Ok(()))
    }

    fn put_after(
        &mut self,
        task: &mut Task<'_, H>,
        label: T,
        before: impl FnOnce(&mut Task<'_, H>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let index = self.count();
        self.rows.issue_after(
            task,
            Issued {
                index,
                value: label,
            },
            before,
        )?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub struct Issued<T> {
    index: usize,
    value: T,
}

impl<T> Issued<T> {
    pub const BYTES: usize = size_of::<Control<Self>>();
}

impl<T> ControlTarget for Issued<T> {
    fn position(&self) -> Option<usize> {
        Some(self.index)
    }
}

impl<H: Host> Frames<H> {
    /// Discard a suffix only with the task that issued its activations.
    pub fn rewind(&mut self, task: &Task<'_, H>, depth: usize, labels: usize) -> Result<(), Error> {
        let mut completion = Ok(());
        self.rewind_frames(task, depth, labels, &mut completion)?;
        completion
    }

    fn rewind_frames<'s>(
        &mut self,
        task: &'s Task<'_, H>,
        depth: usize,
        labels: usize,
        completion: &'s mut Result<(), Error>,
    ) -> Result<Retirement<'s, H>, Error> {
        self.check_owner(task)?;
        self.check_boundary(depth, labels, || task.check())?;
        self.retire_matching(task, depth, |frame| frame.labels >= labels, completion)
    }

    fn check_boundary(
        &self,
        depth: usize,
        labels: usize,
        check: impl Fn() -> Result<(), Error>,
    ) -> Result<(), Error> {
        if depth > self.count() {
            return Err(Error::Argument);
        }
        check()?;
        // A saved depth may be in range again after entering a new block.
        // Retained and retired frames must straddle the label cut.
        if let Some(index) = depth.checked_sub(1) {
            let Control::Live(frame) = self.rows.0.get(index)? else {
                return Err(Error::InvalidState);
            };
            check()?;
            if frame.labels >= labels {
                return Err(Error::InvalidState);
            }
        }
        Ok(())
    }

    fn rewind_reply(&mut self, depth: usize, labels: usize, host: &H) -> Result<(), Error> {
        let check = || {
            if host.cancelled() {
                Err(Error::Cancelled)
            } else {
                Ok(())
            }
        };
        self.check_boundary(depth, labels, check)?;
        self.rows.retire_with(
            None,
            depth,
            |_, frame| frame.labels >= labels,
            || check().map(|()| None),
        )
    }

    /// A normal return or tail call retires exactly the decoded activation.
    pub fn pop(&mut self, task: &Task<'_, H>, expected: Frame) -> Result<(), Error> {
        let mut completion = Ok(());
        self.retire_frame(task, expected, &mut completion)?;
        completion
    }

    /// A committed unwind must retire the paired operands and labels
    /// before reporting a late stop. The caller cannot replace its payer.
    pub fn unwind<T>(
        &mut self,
        task: &Task<'_, H>,
        frame: Frame,
        labels: &mut Labels<H, T>,
        values: &mut Operands<H>,
    ) -> Result<(), Error>
    where
        T: BranchLabel,
    {
        labels.check_owner(task)?;
        values.check_owner(task)?;
        if frame.labels != sub(labels.count(), 1)? {
            return Err(Error::InvalidState);
        }
        let truncate = values.prepare_truncate(task, frame.base)?;
        let mut completion = Ok(());
        labels.retire_after(task, frame.labels, || {
            self.retire_frame(task, frame, &mut completion)
        })?;
        truncate();
        completion?;
        task.check()
    }

    fn retire_frame<'s>(
        &mut self,
        task: &'s Task<'_, H>,
        expected: Frame,
        completion: &'s mut Result<(), Error>,
    ) -> Result<Retirement<'s, H>, Error> {
        self.check_owner(task)?;
        let index = sub(self.count(), 1)?;
        self.retire_matching(task, index, |row| *row == expected, completion)
    }

    fn retire_matching<'s>(
        &mut self,
        task: &'s Task<'_, H>,
        index: usize,
        matches: impl Fn(&Frame) -> bool,
        completion: &'s mut Result<(), Error>,
    ) -> Result<Retirement<'s, H>, Error> {
        self.rows.retire_with(
            Some(task),
            index,
            |_, row| matches(row),
            || {
                task.check()?;
                Ok(Some(Retirement {
                    host: task.host(),
                    completion: &mut *completion,
                }))
            },
        )?;
        if completion.is_ok() {
            *completion = task.check();
        }
        Ok(Retirement {
            host: task.host(),
            completion,
        })
    }

    pub fn current(&self) -> Result<Frame, Error> {
        let Some(Control::Live(frame)) = self.rows.last()? else {
            return Err(Error::InvalidState);
        };
        Ok(frame)
    }

    pub fn push(
        &mut self,
        task: &mut Task<'_, H>,
        frame: Frame,
    ) -> impl Future<Output = Result<usize, Error>> {
        self.rows.append(task, frame)
    }

    /// Borrow the active payer before charging for a decoded instruction.
    pub fn cursor<'s, 'h>(
        &'s mut self,
        task: &'s mut Task<'h, H>,
        expected: Frame,
    ) -> Result<FrameCursor<'s, 'h, H>, Error> {
        self.check_owner(task)?;
        Ok(FrameCursor {
            frames: self,
            task,
            expected,
        })
    }
}

/// Fuel waits and the final position update operate on the same activation.
pub struct FrameCursor<'s, 'h, H: Host> {
    frames: &'s mut Frames<H>,
    task: &'s mut Task<'h, H>,
    expected: Frame,
}

impl<H: Host> FrameCursor<'_, '_, H> {
    pub fn charge(&mut self, work: usize) -> impl Future<Output = Result<(), Error>> {
        self.task.charge(work)
    }

    /// Grow the label stack before consuming an if-condition or advancing
    /// past its opener. Publish both control positions without another wait.
    pub async fn open<T>(
        self,
        labels: &mut Labels<H, T>,
        label: T,
        mut next: usize,
        alternate: Option<(&mut Operands<H>, usize)>,
    ) -> Result<(), Error>
    where
        T: BranchLabel,
    {
        labels.check_owner(self.task)?;
        let mut pop = None;
        if let Some((values, other)) = alternate {
            values.check_owner(self.task)?;
            let index = sub(values.depth, 1)?;
            if values.get(self.task, index)?.i32()? == 0 {
                next = other;
            }
            pop = Some((values, index));
        }
        let count = labels.count();
        if count == labels.capacity() {
            labels.rows.0.room_for_one(self.task).await?;
        }
        labels.put_after(self.task, label, |task| {
            FrameCursor {
                frames: self.frames,
                task,
                expected: self.expected,
            }
            .jump(next)
        })?;
        if let Some((values, depth)) = pop {
            values.depth = depth;
        }
        Ok(())
    }

    pub fn close<T>(self, labels: &mut Labels<H, T>, depth: usize, pc: usize) -> Result<(), Error>
    where
        T: BranchLabel,
    {
        labels.check_owner(self.task)?;
        let host = self.task.host();
        let mut completion = Ok(());
        labels.retire_after(self.task, depth, || {
            Self::advance(self.frames, self.task, self.expected, pc)?;
            Ok(Retirement {
                host,
                completion: &mut completion,
            })
        })?;
        completion
    }

    /// A host can move the activation or cancel when lending the writable view.
    pub fn jump(self, pc: usize) -> Result<(), Error> {
        Self::advance(self.frames, self.task, self.expected, pc)
    }

    fn advance(
        frames: &mut Frames<H>,
        task: &Task<'_, H>,
        expected: Frame,
        pc: usize,
    ) -> Result<(), Error> {
        let frames = frames.rows.0.rows.write_checked(task)?;
        task.check()?;
        let Some(Control::Live(frame)) = frames.last_mut() else {
            return Err(Error::InvalidState);
        };
        if *frame != expected {
            return Err(Error::InvalidState);
        }
        frame.pc = NonZeroUsize::new(pc).ok_or(Error::InvalidState)?;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    /// Instructions follow the binary preamble. The unused zero offset
    /// also lets a retired row occupy exactly the same charged space.
    pub pc: NonZeroUsize,
    pub base: usize,
    pub labels: usize,
    pub owner: usize,
}

impl ControlTarget for Frame {
    // The return label holds the frame depth. The raw activation alone
    // cannot authenticate a destination for a displaced frame.
    fn position(&self) -> Option<usize> {
        None
    }
}

/// Locals and operands share a stack. Only this stack admits arbitrary edits.
pub struct Operands<H: Host, M: ?Sized = [(); 0]> {
    slots: operands::Slots<H>,
    depth: usize,
    issued: usize,
    _marker: M,
}

/// An unsized operand stack allows edits without giving away the allocation
/// or its payer. The trailing empty array coerces to a slice without storage.
pub type OperandView<H> = Operands<H, [()]>;

impl<H: Host> Operands<H> {
    /// Discard a suffix after a guest error or ticket revocation. Once
    /// frames are revoked, finish the paired cut even on cancellation.
    pub fn rewind<T>(
        &mut self,
        task: &Task<'_, H>,
        depth: usize,
        (frames, frame_count): (&mut Frames<H>, usize),
        (labels, label_count): (&mut Labels<H, T>, usize),
    ) -> Result<(), Error>
    where
        T: BranchLabel,
    {
        frames.check_owner(task)?;
        labels.check_owner(task)?;
        let truncate = self.prepare_truncate(task, depth)?;
        let mut completion = Ok(());
        labels.retire_after(task, label_count, || {
            frames.rewind_frames(task, frame_count, label_count, &mut completion)
        })?;
        truncate();
        completion?;
        task.check()
    }

    pub const SLOT_BYTES: usize = size_of::<OperandSlot>();

    pub fn new(host: &H) -> Self {
        Self {
            slots: operands::Slots::new(host),
            depth: 0,
            issued: 0,
            _marker: [],
        }
    }

    /// Retire the paired controls only once all operand waits and host
    /// views have succeeded. Failure drops the provisional replacement.
    pub async fn replace_arguments<T>(
        &mut self,
        task: &mut Task<'_, H>,
        depth: usize,
        n: usize,
        (frames, frame_count): (&mut Frames<H>, usize),
        (labels, label_count): (&mut Labels<H, T>, usize),
    ) -> Result<(), Error>
    where
        T: BranchLabel,
    {
        frames.check_owner(task)?;
        labels.check_owner(task)?;
        if depth > self.depth || frame_count > frames.count() || label_count > labels.count() {
            return Err(Error::InvalidState);
        }
        task.check()?;
        let host = task.host();
        self.room_at(task, depth, n, || {
            labels.truncate_after(label_count, || {
                frames.rewind_reply(frame_count, label_count, host)
            })
        })
        .await
    }

    /// Inspect a branch selector without publishing the pop.
    pub fn selector<'s, 'h>(
        &'s mut self,
        task: &'s mut Task<'h, H>,
    ) -> Result<Selector<'s, 'h, H>, Error> {
        self.check_owner(task)?;
        let depth = sub(self.depth, 1)?;
        let index = self.get(task, depth)?.i32()?.cast_unsigned();
        Ok(Selector {
            values: self,
            task,
            depth,
            condition: index,
        })
    }

    /// Null is consumed on either path. A non-null reference remains
    /// an operand, including when it is itself the last branch result.
    pub fn reference_selector<'s, 'h>(
        &'s mut self,
        task: &'s mut Task<'h, H>,
    ) -> Result<Selector<'s, 'h, H, bool>, Error> {
        self.check_owner(task)?;
        let top = sub(self.depth, 1)?;
        let null = self.get(task, top)?.reference()? == Reference::Null;
        let depth = if null { top } else { self.depth };
        Ok(Selector {
            values: self,
            task,
            depth,
            condition: null,
        })
    }
}

impl<H: Host, M: ?Sized + Send + Sync> Operands<H, M> {
    pub fn check_owner(&self, task: &Task<'_, H>) -> Result<(), Error> {
        self.slots.rows().check_owner(task)
    }

    pub const fn capacity(&self) -> usize {
        self.slots.rows().capacity()
    }

    pub const fn count(&self) -> usize {
        self.depth
    }

    /// Selecting a suspended callback and reading its arguments are separate
    /// host loans. Never cross a stop before issuing an individual reference.
    pub fn host_value(
        &self,
        task: &Task<'_, H>,
        store: Identity,
        index: usize,
    ) -> Result<HostValue, Error> {
        task.expose(store, self.get(task, index)?)
    }

    /// A range exposed to the embedder retains its original payer.
    pub fn host_range<'v>(
        &'v self,
        task: &'v Task<'_, H>,
        store: Identity,
        range: Range<usize>,
    ) -> Result<Values<'v>, Error> {
        task.offer(store, self.read_range(task, range)?)
    }

    /// Lend operand inputs while the same task funds aggregate or exception storage.
    pub fn read_from(&self, task: &Task<'_, H>, start: usize) -> Result<RawValues<'_>, Error> {
        self.read_range(task, start..self.depth)
    }

    /// Nested results can follow an interrupted call's arguments.
    fn read_range(&self, task: &Task<'_, H>, range: Range<usize>) -> Result<RawValues<'_>, Error> {
        let start = range.start;
        let live = self
            .paid_prefix(task)?
            .get(range)
            .ok_or(Error::InvalidState)?;
        RawValues::stack(live, start)
    }

    fn prefix(&self) -> Result<&[OperandSlot], Trap> {
        self.prefix_at(self.depth)
    }

    fn prefix_at(&self, depth: usize) -> Result<&[OperandSlot], Trap> {
        self.slots
            .rows()
            .prefix()?
            .get(..depth)
            .ok_or(Trap::InvalidState)
    }

    /// Host storage can stop the payer while lending an intact prefix.
    fn paid_prefix(&self, task: &Task<'_, H>) -> Result<&[OperandSlot], Error> {
        self.check_owner(task)?;
        task.check()?;
        let rows = self.prefix();
        task.check()?;
        Ok(rows?)
    }

    pub fn get(&self, task: &Task<'_, H>, index: usize) -> Result<Value, Error> {
        let row = self
            .paid_prefix(task)?
            .get(index)
            .ok_or(Error::InvalidState)?;
        Ok(row.at(index)?)
    }

    pub fn set(&mut self, task: &Task<'_, H>, index: usize, value: Value) -> Result<(), Error> {
        let slot = self
            .slots
            .write(task)?
            .get_mut(..self.depth)
            .and_then(|live| live.get_mut(index))
            .ok_or(Error::InvalidState)?;
        slot.at(index)?;
        task.check()?;
        slot.value = value;
        Ok(())
    }

    /// Keep the top results or tail arguments at their new base.
    pub fn keep(
        &mut self,
        task: &mut Task<'_, H>,
        base: usize,
        n: usize,
    ) -> impl Future<Output = Result<(), Error>> {
        self.keep_after(task, base, n, |_| Ok(()))
    }

    /// Keep both checked windows borrowed until the transfer succeeds.
    /// No host view is reacquired after controls have been committed.
    pub fn keep_after(
        &mut self,
        task: &mut Task<'_, H>,
        base: usize,
        n: usize,
        transfer: impl FnOnce(Transfer<'_, '_, H>) -> Result<(), Error>,
    ) -> impl Future<Output = Result<(), Error>> {
        self.keep_at(task, self.depth, base, n, transfer)
    }

    async fn keep_at(
        &mut self,
        task: &mut Task<'_, H>,
        depth: usize,
        base: usize,
        n: usize,
        transfer: impl FnOnce(Transfer<'_, '_, H>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.check_owner(task)?;
        let start = sub(depth, n)?;
        if base > start {
            return Err(Error::InvalidState);
        }
        task.check()?;
        let mut completion = Ok(());
        if base == start {
            transfer(Transfer {
                task,
                completion: &mut completion,
            })?;
            self.depth = depth;
            completion?;
            return task.check();
        }
        task.charge(n).await?;
        let end = add(base, n)?;
        if n == 0 {
            self.prefix()?;
            task.check()?;
            transfer(Transfer {
                task,
                completion: &mut completion,
            })?;
        } else {
            let slots = self.slots.write(task)?;
            // Check both windows on this borrow before overwriting any source.
            let source = slots.get(start..depth).ok_or(Error::InvalidState)?;
            let target = slots.get(base..end).ok_or(Error::InvalidState)?;
            RawValues::stack(source, start)?;
            RawValues::stack(target, base)?;
            task.check()?;
            transfer(Transfer {
                task,
                completion: &mut completion,
            })?;
            // Move values forward without moving their slot identities.
            for (dst, src) in (base..end).zip(start..depth) {
                let value = slots.get(src).ok_or(Error::InvalidState)?.value;
                slots.get_mut(dst).ok_or(Error::InvalidState)?.value = value;
            }
        }
        self.depth = end;
        completion?;
        task.check()
    }

    /// Derive both sides of a direct import from the same writable view.
    /// Neither caller nor host can select a different destination.
    pub async fn call(
        &mut self,
        task: &Task<'_, H>,
        store: Identity,
        key: u32,
        params: usize,
        results: usize,
    ) -> Result<(), Error> {
        self.check_owner(task)?;
        let start = sub(sub(self.depth, results)?, params)?;
        let live = self
            .slots
            .write(task)?
            .get_mut(start..self.depth)
            .ok_or(Error::InvalidState)?;
        let (args, dst) = live
            .split_at_mut_checked(params)
            .ok_or(Error::InvalidState)?;
        let args = values(store, RawValues::stack(args, start)?);
        task.call(key, args, dst, add(start, params)?).await
    }

    /// Check the live view before retiring controls. Committing changes only
    /// the borrowed depth and cannot fail or consult another host view.
    fn prepare_truncate<'s>(
        &'s mut self,
        task: &'s Task<'_, H>,
        depth: usize,
    ) -> Result<impl FnOnce() + 's, Error> {
        if depth > self.paid_prefix(task)?.len() {
            return Err(Error::Argument);
        }
        Ok(move || self.depth = depth)
    }

    /// Only consume inputs on a live task after lending their extent.
    pub fn truncate(&mut self, task: &Task<'_, H>, depth: usize) -> Result<(), Error> {
        self.prepare_truncate(task, depth)?();
        Ok(())
    }

    /// A scalar decoder may pop several operands without a second host
    /// read. Keep its original payer and stack depth borrowed throughout.
    pub fn inputs<'s>(&'s mut self, task: &'s Task<'_, H>) -> Result<OperandInputs<'s>, Error> {
        self.check_owner(task)?;
        task.check()?;
        let slots = self.slots.rows().prefix();
        task.check()?;
        let rows = slots?.get(..self.depth).ok_or(Error::InvalidState)?;
        Ok(OperandInputs {
            rows,
            depth: &mut self.depth,
        })
    }

    pub fn pop(&mut self, task: &Task<'_, H>) -> Result<Value, Error> {
        self.inputs(task)?.take().map_err(Error::from)
    }

    /// Read the destination, source or fill value, and length from one
    /// checked view. A failed loan must not consume part of the operation.
    pub fn pop_bulk(&mut self, task: &Task<'_, H>) -> Result<[Value; 3], Error> {
        let inputs = self.inputs(task)?;
        let (prefix, [dst, source, length]) =
            inputs.rows.split_last_chunk().ok_or(Error::InvalidState)?;
        let start = prefix.len();
        let values = [
            dst.at(start)?,
            source.at(add(start, 1)?)?,
            length.at(sub(*inputs.depth, 1)?)?,
        ];
        *inputs.depth = start;
        Ok(values)
    }

    pub fn put(&mut self, task: &Task<'_, H>, value: Value) -> Result<(), Error> {
        let dst = self
            .slots
            .write(task)?
            .get_mut(self.depth)
            .ok_or(Error::InvalidState)?;
        task.check()?;
        self.depth = dst.put(&mut self.issued, self.depth, value)?;
        Ok(())
    }

    pub async fn push(&mut self, task: &mut Task<'_, H>, value: Value) -> Result<usize, Error> {
        self.room(task, 1).await?;
        let index = self.depth;
        self.put(task, value)?;
        Ok(index)
    }

    pub fn room(
        &mut self,
        task: &mut Task<'_, H>,
        n: usize,
    ) -> impl Future<Output = Result<(), Error>> {
        self.room_at(task, self.depth, n, || Ok(()))
    }

    /// Replace a live suffix only once the new extent passes all credit waits.
    /// Charge for the same retained prefix as a truncate followed by room.
    pub async fn truncate_with_room(
        &mut self,
        task: &mut Task<'_, H>,
        depth: usize,
        n: usize,
    ) -> Result<(), Error> {
        if depth > self.depth {
            return Err(Error::Argument);
        }
        self.room_at(task, depth, n, || Ok(())).await
    }

    async fn room_at(
        &mut self,
        task: &mut Task<'_, H>,
        depth: usize,
        n: usize,
        before: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.check_owner(task)?;
        // A result read can stop the payer before the operand probe.
        // The probe can likewise stop a transfer even with spare slots.
        task.check()?;
        let next = add(self.prefix_at(depth)?.len(), n)?;
        task.check()?;
        if next > self.slots.rows().count() {
            let target = if next > self.capacity() {
                task.growth(self.capacity(), next)?
            } else {
                next
            };
            return self.reserve_at(task, depth, target, before).await;
        }
        before()?;
        self.depth = self.depth.min(depth);
        Ok(())
    }

    /// Never lend issued positions to a host fill, even on an empty
    /// stack. The host could copy them into spare slots.
    pub fn reserve(
        &mut self,
        task: &mut Task<'_, H>,
        capacity: usize,
    ) -> impl Future<Output = Result<(), Error>> {
        self.reserve_at(task, self.depth, capacity, || Ok(()))
    }

    pub async fn fill(
        &mut self,
        task: &mut Task<'_, H>,
        n: usize,
        value: Value,
    ) -> Result<(), Error> {
        self.depth = self.fill_at(task, self.depth, n, value).await?;
        Ok(())
    }

    async fn fill_at(
        &mut self,
        task: &mut Task<'_, H>,
        depth: usize,
        n: usize,
        value: Value,
    ) -> Result<usize, Error> {
        self.room_at(task, depth, n, || Ok(())).await?;
        let end = add(depth, n)?;
        let suffix = self
            .slots
            .write(task)?
            .get_mut(depth..end)
            .ok_or(Error::InvalidState)?;
        for (index, dst) in (depth..end).zip(suffix) {
            task.check()?;
            dst.put(&mut self.issued, index, value)?;
        }
        Ok(end)
    }
}

/// Instruction inputs drawn only from the admitted live stack prefix.
pub struct OperandInputs<'s> {
    rows: &'s [OperandSlot],
    depth: &'s mut usize,
}

impl OperandInputs<'_> {
    pub fn take(&mut self) -> Result<Value, Trap> {
        let (row, prefix) = self.rows.split_last().ok_or(Trap::InvalidState)?;
        let value = row.at(prefix.len())?;
        self.rows = prefix;
        *self.depth = prefix.len();
        Ok(value)
    }
}

/// Growth can prepare storage but cannot retire the caller's operands.
struct OperandGrowth<'a, H: Host> {
    slots: &'a mut List<H, OperandSlot>,
    issued: &'a mut usize,
    published: &'a usize,
}

impl<'a, H: Host> OperandGrowth<'a, H> {
    async fn reserve(
        self,
        task: &'a mut Task<'_, H>,
        depth: usize,
        capacity: usize,
    ) -> Result<Option<OperandReplacement<'a, H>>, Error> {
        self.slots.check_owner(task)?;
        if capacity <= self.slots.count() {
            return Ok(None);
        }
        let count = sub(capacity, self.slots.count())?;
        if depth == 0 && matches!(task.phase, Phase::Verifying { .. }) {
            task.charge(count).await?;
        }
        // An empty retained prefix may still replace a live caller. Only
        // clear positions in place if the stack is already empty.
        if depth == 0 && *self.published == 0 {
            self.slots.reserve(task, capacity).await?;
            if *self.issued != 0 {
                let prefix = self
                    .slots
                    .write_checked(task)?
                    .get_mut(..*self.issued)
                    .ok_or(Error::InvalidState)?;
                for (index, slot) in (0..prefix.len()).zip(prefix.iter_mut()).rev() {
                    task.check()?;
                    slot.at(index)?;
                    *slot = OperandSlot::EMPTY;
                    *self.issued = index;
                }
            }
            self.slots.appending(
                task,
                None,
                |Append {
                     list: slots, task, ..
                 }| {
                    OperandSlot::append_empty(task.host(), &mut slots.buffer, count)?;
                    if slots.buffer.as_ref().len() != capacity {
                        return Err(Error::InvalidState);
                    }
                    task.check()?;
                    slots.len = capacity;
                    Ok(())
                },
            )?;
            return Ok(None);
        }

        // A refused vacancy can leave paid, uninitialized spare slots.
        // Preserve both the requested extent and the old growth charge
        // when retiring the whole stack, including a funded retry.
        let reserved = capacity.max(self.slots.capacity());
        let copied = if depth == 0 && capacity > self.slots.capacity() {
            self.slots.count()
        } else {
            depth
        };
        let capacity = if depth == 0 { capacity } else { reserved };
        let change = self.slots.replacement(task, reserved, copied).await?;
        let host = change.host;
        let mut buffer =
            Block::<H, OperandSlot>::fresh(host, reserved)?.ok_or(Error::Allocation)?;
        if !buffer.as_ref().is_empty() {
            return Err(Error::InvalidState);
        }
        OperandSlot::append_empty(host, &mut buffer, capacity)?;
        // Lending either view can stop the payer. Publish only if the
        // copied positions remain readable on the same allocation.
        Block::<H, OperandSlot>::write_staged(host, &mut buffer, capacity, |target| {
            let live = change
                .live
                .read()?
                .get(..depth)
                .ok_or(Error::InvalidState)?;
            for (index, (dst, slot)) in (0..target.len()).zip(target.iter_mut().zip(live)) {
                if host.cancelled() {
                    return Err(Error::Cancelled);
                }
                *dst = OperandSlot {
                    position: slot.position,
                    value: slot.at(index)?,
                };
            }
            Ok::<_, Error>(())
        })?;
        Ok(Some(OperandReplacement {
            change,
            buffer,
            issued: self.issued,
            depth,
            capacity,
        }))
    }
}

/// The old allocation and its payer stay borrowed until a single exchange.
struct OperandReplacement<'a, H: Host> {
    change: Replacement<'a, H, OperandSlot>,
    buffer: H::Buffer<OperandSlot>,
    issued: &'a mut usize,
    depth: usize,
    capacity: usize,
}

impl<H: Host> OperandReplacement<'_, H> {
    fn commit(self) -> H::Buffer<OperandSlot> {
        let retired = core::mem::replace(&mut self.change.live.buffer, self.buffer);
        self.change.live.len = self.capacity;
        self.change.commit();
        *self.issued = self.depth;
        retired
    }
}

/// The charged operand window permits one synchronous control transfer.
/// The callback cannot replace its payer or park a cursor beyond the move.
pub struct Transfer<'s, 'h, H: Host> {
    task: &'s mut Task<'h, H>,
    completion: &'s mut Result<(), Error>,
}

impl<H: Host> Transfer<'_, '_, H> {
    pub fn jump<T>(
        self,
        frames: &mut Frames<H>,
        frame: Frame,
        pc: usize,
        labels: &mut Labels<H, T>,
        depth: usize,
    ) -> Result<(), Error>
    where
        T: BranchLabel,
    {
        labels.check_owner(self.task)?;
        labels.retire_after(self.task, depth, || {
            frames.check_owner(self.task)?;
            FrameCursor::advance(frames, self.task, frame, pc)?;
            Ok(Retirement {
                host: self.task.host(),
                completion: self.completion,
            })
        })
    }

    pub fn leave<T>(
        self,
        frames: &mut Frames<H>,
        frame: Frame,
        labels: &mut Labels<H, T>,
    ) -> Result<(), Error>
    where
        T: BranchLabel,
    {
        labels.check_owner(self.task)?;
        labels.retire_after(self.task, frame.labels, || {
            frames.retire_frame(self.task, frame, self.completion)
        })
    }
}

/// A selector keeps the result window and the original payer borrowed
/// until the chosen control transfer succeeds.
pub struct Selector<'s, 'h, H: Host, T = u32> {
    values: &'s mut Operands<H>,
    task: &'s mut Task<'h, H>,
    depth: usize,
    condition: T,
}

impl<H: Host, T> Selector<'_, '_, H, T> {
    /// Publish the surviving operands only after the frame accepts the jump.
    pub fn fallthrough(
        self,
        frames: &mut Frames<H>,
        frame: Frame,
        next: usize,
    ) -> Result<(), Error> {
        frames.cursor(self.task, frame)?.jump(next)?;
        self.values.depth = self.depth;
        Ok(())
    }

    pub fn keep_after(
        self,
        base: usize,
        n: usize,
        transfer: impl FnOnce(Transfer<'_, '_, H>) -> Result<(), Error>,
    ) -> impl Future<Output = Result<(), Error>> {
        self.values
            .keep_at(self.task, self.depth, base, n, transfer)
    }
}

impl<H: Host> Selector<'_, '_, H> {
    pub const fn index(&self) -> u32 {
        self.condition
    }
}

impl<H: Host> Selector<'_, '_, H, bool> {
    pub const fn is_null(&self) -> bool {
        self.condition
    }
}

/// Unpublished locals. A dropped or forgotten entry leaves the previous
/// depth live, including through replacements that copy the staged suffix.
pub struct Activation<'s, 'h, H: Host, T: BranchLabel> {
    task: &'s mut Task<'h, H>,
    values: &'s mut Operands<H>,
    labels: &'s mut Labels<H, T>,
    frames: &'s mut Frames<H>,
    depth: usize,
}

impl<'s, 'h, H: Host, T: BranchLabel> Activation<'s, 'h, H, T> {
    pub fn new(
        task: &'s mut Task<'h, H>,
        values: &'s mut Operands<H>,
        labels: &'s mut Labels<H, T>,
        frames: &'s mut Frames<H>,
    ) -> Result<Self, Error> {
        frames.check_owner(task)?;
        labels.check_owner(task)?;
        values.check_owner(task)?;
        task.check()?;
        Ok(Self {
            depth: values.count(),
            task,
            values,
            labels,
            frames,
        })
    }

    pub async fn locals(&mut self, n: usize, value: Value) -> Result<(), Error> {
        self.task.charge(add(n, 1)?).await?;
        self.depth = self.values.fill_at(self.task, self.depth, n, value).await?;
        Ok(())
    }

    pub async fn enter(self, frame: Frame, label: T) -> Result<(), Error> {
        let index = self.labels.count();
        if frame.labels != index || frame.base > self.values.count() {
            return Err(Error::InvalidState);
        }
        let result = self.labels.rows.0.room_for_one(self.task).await;
        self.values.bind_empty(self.labels);
        result?;
        self.frames.rows.0.room_for_one(self.task).await?;
        self.labels.put_after(self.task, label, |task| {
            self.frames.rows.issue(task, frame).map(|_| ())
        })?;
        self.values.depth = self.depth;
        Ok(())
    }
}

/// Even a writable borrow of a fixed buffer can exchange two earlier rows.
/// Only the stack issues positions and only checked views expose the payload.
/// Keep slots move-only even during initialization. A host implementing
/// `Buffer::fill` could retain the copying function for later same-index replay.
struct OperandSlot {
    position: Option<NonZeroUsize>,
    value: Value,
}

impl OperandSlot {
    const EMPTY: Self = Self {
        position: None,
        value: Value::I32(0),
    };

    fn append_empty(
        host: &impl Storage,
        buffer: &mut impl Buffer<Self>,
        count: usize,
    ) -> Result<(), Error> {
        for _ in 0..count {
            if host.cancelled() {
                return Err(Error::Cancelled);
            }
            let write = buffer.vacant()?;
            if host.cancelled() {
                return Err(Error::Cancelled);
            }
            write(Self::EMPTY);
        }
        if host.cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    /// Keep the position even when popped. Issuing it twice could leave a
    /// displaced copy in spare capacity that passes the next read check.
    fn put(&mut self, issued: &mut usize, index: usize, value: Value) -> Result<usize, Error> {
        let next = add(index, 1)?;
        if index < *issued {
            self.at(index)?;
        } else {
            if index != *issued || self.position.is_some() {
                return Err(Error::InvalidState);
            }
            self.position = NonZeroUsize::new(next);
            // A cancelled fill can leave more issued slots than live values.
            *issued = next;
        }
        self.value = value;
        Ok(next)
    }

    fn at(&self, index: usize) -> Result<Value, Trap> {
        let position = self.position.ok_or(Trap::InvalidState)?;
        if Some(position.get()) != index.checked_add(1) {
            return Err(Trap::InvalidState);
        }
        Ok(self.value)
    }
}

/// Write authority follows the original field through moves and growth.
#[derive(Clone, Copy)]
pub enum RecordCell {
    Immutable(Value),
    /// Only numbers and vectors may omit the reference field contract.
    Mutable(Value<core::convert::Infallible>),
    Byte(u8),
    Half(u16),
    Required(NonNullRef),
    Nullable(NullableRef),
    NullOnly,
}

impl From<Value> for RecordCell {
    fn from(value: Value) -> Self {
        Self::Immutable(value)
    }
}

/// Required fields retain their declared abstract heap type.
/// The store still has to resolve addresses and check linked subtypes.
#[derive(Clone, Copy)]
pub enum NonNullRef {
    Func(FuncAddr),
    Exn(ExceptionId),
    Extern(u32),
    Wrapped(WrappedId),
    Host(u32),
    // An anyref currently holding an eq reference may also admit host values.
    Eq(EqRef),
    // Flatten the narrower eq payload to preserve the size of issued slots.
    EqStruct(usize),
    EqArray(usize),
    EqI31(I31),
    Struct(usize),
    Array(usize),
    I31(I31),
}

impl NonNullRef {
    pub const fn new(value: Value) -> Option<Self> {
        let Value::Ref(reference) = value else {
            return None;
        };
        match reference {
            Reference::Null => None,
            Reference::Func(id) => Some(Self::Func(id)),
            Reference::Exn(id) => Some(Self::Exn(id)),
            Reference::Extern(id) => Some(Self::Extern(id)),
            Reference::InternalExtern(id) => Some(Self::Wrapped(id)),
            Reference::Host(id) => Some(Self::Host(id)),
            Reference::Eq(id) => Some(Self::Eq(id)),
        }
    }

    fn admit(heap: HeapType, value: Value) -> Option<Self> {
        match (heap, Self::new(value)?) {
            (HeapType::Eq, Self::Eq(EqRef::Struct(x))) => Some(Self::EqStruct(x)),
            (HeapType::Eq, Self::Eq(EqRef::Array(x))) => Some(Self::EqArray(x)),
            (HeapType::Eq, Self::Eq(EqRef::I31(x))) => Some(Self::EqI31(x)),
            (HeapType::Struct, Self::Eq(EqRef::Struct(x))) => Some(Self::Struct(x)),
            (HeapType::Array, Self::Eq(EqRef::Array(x))) => Some(Self::Array(x)),
            (HeapType::I31, Self::Eq(EqRef::I31(x))) => Some(Self::I31(x)),
            (_, reference) => (reference.heap() == heap).then_some(reference),
        }
    }

    const fn reference(self) -> Reference {
        match self {
            Self::Func(id) => Reference::Func(id),
            Self::Exn(id) => Reference::Exn(id),
            Self::Extern(id) => Reference::Extern(id),
            Self::Wrapped(id) => Reference::InternalExtern(id),
            Self::Host(id) => Reference::Host(id),
            Self::Eq(id) => Reference::Eq(id),
            Self::Struct(id) | Self::EqStruct(id) => Reference::Eq(EqRef::Struct(id)),
            Self::Array(id) | Self::EqArray(id) => Reference::Eq(EqRef::Array(id)),
            Self::I31(value) | Self::EqI31(value) => Reference::Eq(EqRef::I31(value)),
        }
    }

    const fn heap(self) -> HeapType {
        match self {
            Self::Func(_) => HeapType::Func,
            Self::Exn(_) => HeapType::Exn,
            Self::Extern(_) | Self::Wrapped(_) => HeapType::Extern,
            Self::Host(_) | Self::Eq(_) => HeapType::Any,
            Self::EqStruct(_) | Self::EqArray(_) | Self::EqI31(_) => HeapType::Eq,
            Self::Struct(_) => HeapType::Struct,
            Self::Array(_) => HeapType::Array,
            Self::I31(_) => HeapType::I31,
        }
    }

    fn replace(&mut self, value: Value) -> Result<(), Error> {
        *self = Self::admit(self.heap(), value).ok_or(Error::InvalidState)?;
        Ok(())
    }
}

/// Null carries the declared abstract heap type even after a field is cleared.
#[derive(Clone, Copy)]
pub enum NullableRef {
    Present(NonNullRef),
    NullAny,
    NullEq,
    NullStruct,
    NullArray,
    NullI31,
    NullExtern,
    NullFunc,
    NullExn,
}

impl NullableRef {
    pub fn new(heap: HeapType, value: Value) -> Option<Self> {
        let Value::Ref(Reference::Null) = value else {
            return NonNullRef::admit(heap, value).map(Self::Present);
        };
        match heap {
            HeapType::Any => Some(Self::NullAny),
            HeapType::Extern => Some(Self::NullExtern),
            HeapType::Func => Some(Self::NullFunc),
            HeapType::Exn => Some(Self::NullExn),
            HeapType::Eq => Some(Self::NullEq),
            HeapType::Struct => Some(Self::NullStruct),
            HeapType::Array => Some(Self::NullArray),
            HeapType::I31 => Some(Self::NullI31),
            HeapType::Type(_)
            | HeapType::None
            | HeapType::NoExtern
            | HeapType::NoFunc
            | HeapType::NoExn => None,
        }
    }

    const fn heap(self) -> HeapType {
        match self {
            Self::Present(reference) => reference.heap(),
            Self::NullAny => HeapType::Any,
            Self::NullEq => HeapType::Eq,
            Self::NullStruct => HeapType::Struct,
            Self::NullArray => HeapType::Array,
            Self::NullI31 => HeapType::I31,
            Self::NullExtern => HeapType::Extern,
            Self::NullFunc => HeapType::Func,
            Self::NullExn => HeapType::Exn,
        }
    }

    const fn reference(self) -> Reference {
        match self {
            Self::Present(reference) => reference.reference(),
            Self::NullAny
            | Self::NullEq
            | Self::NullStruct
            | Self::NullArray
            | Self::NullI31
            | Self::NullExtern
            | Self::NullFunc
            | Self::NullExn => Reference::Null,
        }
    }

    fn replace(&mut self, value: Value) -> Result<(), Error> {
        *self = Self::new(self.heap(), value).ok_or(Error::InvalidState)?;
        Ok(())
    }
}

/// Issued headers and their contiguous payloads share a publication point.
/// The last header determines the exact readable and writable extent.
pub struct Records<H: Host, R: RecordHeader> {
    rows: RecordRows<H, R>,
    cells: List<H, Slot>,
}

#[derive(Clone, Copy)]
pub enum RecordExtent {
    Rows,
    Cells,
}

/// Payloads are appended contiguously. Store the issuing ordinal in
/// place of the redundant start, including for zero-length payloads.
struct Header<M> {
    ordinal: NonZeroUsize,
    end: usize,
    metadata: M,
}

impl<M> Header<M> {
    /// An adapter can move opaque headers during growth. Check both
    /// boundaries against their ordinals on the same borrowed view.
    fn resolve(rows: &[Published<Self>], slot: usize) -> Result<(&Self, usize), Error> {
        let (prefix, tail) = rows.split_at_checked(slot).ok_or(Error::InvalidState)?;
        let Some(Published(Some(row))) = tail.first() else {
            return Err(Error::InvalidState);
        };
        if row.ordinal.get().checked_sub(1) != Some(slot) {
            return Err(Error::InvalidState);
        }
        let start = Self::end(prefix)?;
        Ok((row, start))
    }

    fn check_range(
        rows: &[Published<Self>],
        slot: usize,
        range: &Range<usize>,
        end: usize,
    ) -> Result<(), Error> {
        let (row, start) = Self::resolve(rows, slot)?;
        if range.start < start || range.end > row.end || row.end > end || range.start > range.end {
            return Err(Error::InvalidState);
        }
        Ok(())
    }

    const fn end(prefix: &[Published<Self>]) -> Result<usize, Error> {
        match prefix.split_last() {
            None => Ok(0),
            Some((Published(Some(last)), _)) if last.ordinal.get() == prefix.len() => Ok(last.end),
            Some(_) => Err(Error::InvalidState),
        }
    }
}

impl<M: Send + Sync> Positioned for Header<M> {
    fn position(&self) -> usize {
        self.ordinal.get().saturating_sub(1)
    }
}

pub struct RecordRows<H: Host, R: RecordHeader>(Registry<H, Published<Header<R::Metadata>>>);

impl<H: Host, R: RecordHeader> RecordRows<H, R> {
    pub const fn count(&self) -> usize {
        self.0.count()
    }

    /// A refused append can reappear at this same ordinal on retry.
    /// Only vacancies cross that boundary. Issue the header once the
    /// host has lent us the accepted row, with no further host calls.
    fn publish(
        &mut self,
        task: &mut Task<'_, H>,
        metadata: R::Metadata,
        end: usize,
    ) -> Result<usize, Error> {
        let ordinal = NonZeroUsize::new(add(self.count(), 1)?).ok_or(Error::InvalidState)?;
        self.0.initialize_reserved(
            task,
            Header {
                ordinal,
                end,
                metadata,
            },
        )
    }

    fn resolve(
        rows: &[Published<Header<R::Metadata>>],
        slot: usize,
    ) -> Result<(R, willclimb_types::Span), Error> {
        let (row, start) = Header::resolve(rows, slot)?;
        let len = row.end.checked_sub(start).ok_or(Error::InvalidState)?;
        let span = willclimb_types::Span { start, len };
        Ok((R::from_parts(row.metadata, span), span))
    }

    pub fn get(&self, task: &Task<'_, H>, slot: usize) -> Result<R, Error> {
        Ok(Self::resolve(self.0.paid_rows(task)?, slot)?.0)
    }
}

impl<H: Host, R: RecordHeader> Records<H, R> {
    pub fn new(host: &H) -> Self {
        Self::empty(&EmptyBuffers::new(host))
    }

    pub fn empty(source: &EmptyBuffers<'_, H>) -> Self {
        Self {
            rows: RecordRows(source.make(Registry::new)),
            cells: source.make(List::new),
        }
    }

    pub const fn rows(&self) -> &RecordRows<H, R> {
        &self.rows
    }

    fn check_owner(&self, task: &Task<'_, H>) -> Result<(), Error> {
        self.rows.0.rows.check_owner(task)?;
        self.cells.check_owner(task)
    }

    /// Local indices can select fields only on the task that funded the
    /// operands and records. Check both before popping even one operand.
    pub fn check_operands(&self, task: &Task<'_, H>, stack: &OperandView<H>) -> Result<(), Error> {
        self.check_owner(task)?;
        stack.check_owner(task)?;
        task.check()
    }

    pub const fn capacity(&self, extent: RecordExtent) -> usize {
        match extent {
            RecordExtent::Rows => self.rows.0.capacity(),
            RecordExtent::Cells => self.cells.capacity(),
        }
    }

    pub async fn reserve(
        &mut self,
        task: &mut Task<'_, H>,
        capacity: usize,
        extent: RecordExtent,
    ) -> Result<(), Error> {
        self.check_owner(task)?;
        match extent {
            RecordExtent::Rows => self.rows.0.reserve(task, capacity).await,
            RecordExtent::Cells => self.cells.reserve(task, capacity).await,
        }
    }

    pub async fn room_for_row(&mut self, task: &mut Task<'_, H>) -> Result<(), Error> {
        self.check_owner(task)?;
        self.rows.0.room_for_one(task).await
    }

    pub async fn room_for_cells(
        &mut self,
        task: &mut Task<'_, H>,
        len: usize,
    ) -> Result<(), Error> {
        self.check_owner(task)?;
        self.cells.room(task, len).await
    }

    fn slots<'v>(&'v self, task: &'v Task<'_, H>) -> Result<&'v [Slot], Error> {
        // The payload loan can resume a stop from the header. Admit each
        // against the original payer before lending either extent.
        self.cells.check_owner(task)?;
        let headers = self.rows.0.paid_rows(task)?;
        let cells = self.prefix(Header::end(headers)?);
        task.check()?;
        cells
    }

    fn prefix(&self, end: usize) -> Result<&[Slot], Error> {
        let cells = self.cells.read()?;
        if cells.len() != end {
            return Err(Error::InvalidState);
        }
        Ok(cells)
    }

    /// Both views must survive admission on the original task. Do not
    /// reborrow the directory to determine the extent of the payload.
    pub fn capture<'v>(
        &'v self,
        task: &'v Task<'_, H>,
        check_peer: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<
        impl ExactSizeIterator<Item = Result<CapturedRecord<'v, R>, Error>> + use<'v, H, R>,
        Error,
    > {
        self.check_owner(task)?;
        task.check()?;
        let rows = self.rows.0.read()?;
        task.check()?;
        check_peer()?;
        let cells = self.prefix(Header::end(rows)?)?;
        task.check()?;
        let fields = RawValues::record(cells, 0)?;
        Ok((0..rows.len()).map(move |slot| {
            let (header, span) = RecordRows::<H, R>::resolve(rows, slot)?;
            Ok(CapturedRecord {
                header,
                fields: fields.slice(span)?,
            })
        }))
    }

    /// Retain the header loan and its paying task through a field read.
    pub fn select<'v>(
        &'v self,
        task: &'v Task<'_, H>,
        slot: usize,
    ) -> Result<RecordRead<'v, H, R>, Error> {
        self.check_owner(task)?;
        task.check()?;
        let rows = self.rows.0.read()?;
        task.check()?;
        let (row, _) = RecordRows::<H, R>::resolve(rows, slot)?;
        Ok(RecordRead {
            records: self,
            task,
            slot,
            row,
            rows,
        })
    }

    pub fn cells<'v>(&'v self, task: &'v Task<'_, H>) -> Result<RawValues<'v>, Error> {
        RawValues::record(self.slots(task)?, 0)
    }

    /// Select the tag, its payload and the live extent from one header loan.
    /// The next host loan could clear a stop raised by this one.
    pub fn host_payload<'v>(
        &'v self,
        task: &'v Task<'_, H>,
        store: Identity,
        slot: usize,
    ) -> Result<(R::Metadata, Values<'v>), Error> {
        self.check_owner(task)?;
        task.check()?;
        let rows = self.rows.0.read()?;
        let (row, start) = Header::resolve(rows, slot)?;
        let end = Header::end(rows)?;
        task.check()?;
        let cells = self.prefix(end)?;
        let fields = cells.get(start..row.end).ok_or(Error::InvalidState)?;
        let raw = RawValues::record(fields, start)?;
        Ok((row.metadata, task.offer(store, raw)?))
    }

    pub fn cell(&self, task: &Task<'_, H>, at: usize) -> Result<Value, Error> {
        self.slots(task)?.get(at).ok_or(Error::InvalidState)?.at(at)
    }
}

/// The snapshot preserves the exact fields selected by this header.
pub struct CapturedRecord<'v, R> {
    header: R,
    fields: RawValues<'v>,
}

impl<R> CapturedRecord<'_, R> {
    pub const fn header(&self) -> &R {
        &self.header
    }

    pub fn values(&self) -> impl ExactSizeIterator<Item = Value> {
        self.fields.iter()
    }
}

/// A field cannot come from a different record or a second header loan.
pub struct RecordRead<'v, H: Host, R: RecordHeader> {
    records: &'v Records<H, R>,
    task: &'v Task<'v, H>,
    slot: usize,
    row: R,
    rows: &'v [Published<Header<R::Metadata>>],
}

impl<'v, H: Host, R: RecordHeader> RecordRead<'v, H, R> {
    pub const fn slot(&self) -> usize {
        self.slot
    }

    pub const fn header(&self) -> &R {
        &self.row
    }

    /// The selected header, never a caller-provided span, defines this payload.
    pub fn payload(self) -> Result<RawValues<'v>, Error> {
        let (row, start) = Header::resolve(self.rows, self.slot)?;
        let end = Header::end(self.rows)?;
        self.task.check()?;
        let cells = self.records.prefix(end)?;
        self.task.check()?;
        let fields = cells.get(start..row.end).ok_or(Error::InvalidState)?;
        RawValues::record(fields, start)
    }

    /// Validate only the requested units, as the consumer pays for them.
    pub fn halves(
        self,
        range: Range<usize>,
    ) -> Result<impl ExactSizeIterator<Item = Result<u16, Error>> + Send + 'v, Error> {
        let end = Header::end(self.rows)?;
        Header::check_range(self.rows, self.slot, &range, end)?;
        self.task.check()?;
        let cells = self.records.prefix(end)?;
        self.task.check()?;
        let fields = cells.get(range.clone()).ok_or(Error::InvalidState)?;
        Ok(range.zip(fields).map(move |(at, slot)| {
            self.task.check()?;
            if slot.position() != Some((at, true)) {
                return Err(Error::InvalidState);
            }
            slot.half().ok_or(Error::InvalidState)
        }))
    }

    pub fn field(self, at: usize) -> Result<Value, Error> {
        let end = Header::end(self.rows)?;
        Header::check_range(self.rows, self.slot, &(at..add(at, 1)?), end)?;
        self.task.check()?;
        let cells = self.records.prefix(end)?;
        self.task.check()?;
        cells.get(at).ok_or(Error::InvalidState)?.at(at)
    }
}

impl<H: Host, R: MutableCells> Records<H, R> {
    /// Bind a write to the selected record on one admitted host view.
    pub fn edit<'a>(
        &'a mut self,
        task: &'a Task<'_, H>,
        slot: usize,
        range: Range<usize>,
    ) -> Result<RecordWrite<'a, H, R::Metadata>, Error> {
        self.check_owner(task)?;
        task.check()?;
        let rows = self.rows.0.read()?;
        let end = Header::end(rows)?;
        Header::check_range(rows, slot, &range, end)?;
        if self.cells.count() != end {
            return Err(Error::InvalidState);
        }
        let cells = self.cells.write_checked(task)?;
        let dest = cells.get(range.clone()).ok_or(Error::InvalidState)?;
        for (at, cell) in range.clone().zip(dest) {
            if cell.position() != Some((at, true)) {
                return Err(Error::InvalidState);
            }
        }
        task.check()?;
        Ok(RecordWrite {
            task,
            rows,
            cells,
            range,
        })
    }
}

/// Only the admitted destination is writable. An overlapping source must
/// come from the same view, even if the host changes views on every borrow.
pub struct RecordWrite<'a, H: Host, M> {
    task: &'a Task<'a, H>,
    rows: &'a [Published<Header<M>>],
    cells: &'a mut [Slot],
    range: Range<usize>,
}

impl<H: Host, M> RecordWrite<'_, H, M> {
    /// Admit each value after reading it. A cancellation or reader error
    /// can leave an initialized prefix but cannot expose a writable cell.
    pub fn fill_with(
        self,
        mut read: impl FnMut(usize) -> Result<Value, Error>,
    ) -> Result<(), Error> {
        self.task.check()?;
        let cells = self.cells.get_mut(self.range).ok_or(Error::InvalidState)?;
        let Some((last, prefix)) = cells.split_last_mut() else {
            drop(read);
            return self.task.check();
        };
        for (i, cell) in prefix.iter_mut().enumerate() {
            let value = read(i)?;
            self.task.check()?;
            cell.replace(value)?;
        }
        // The reader's destructor can publish or clear cancellation. Keep
        // the final value private until both signals have been admitted.
        let value = read(prefix.len())?;
        self.task.check()?;
        drop(read);
        self.task.check()?;
        last.replace(value)
    }

    /// Commit the prepaid UTF-16 copy only after checking every destination.
    pub fn halves(self, units: &[u16]) -> Result<(), Error> {
        let cells = self.cells.get_mut(self.range).ok_or(Error::InvalidState)?;
        if units.len() != cells.len() || cells.iter().any(|cell| cell.half().is_none()) {
            return Err(Error::InvalidState);
        }
        self.task.check()?;
        for (cell, unit) in cells.iter_mut().zip(units) {
            cell.replace(Value::I32(i32::from(*unit)))?;
        }
        Ok(())
    }

    pub fn copy(self, slot: usize, from: Range<usize>) -> Result<(), Error> {
        Header::check_range(self.rows, slot, &from, self.cells.len())?;
        if from.len() != self.range.len() {
            return Err(Error::InvalidState);
        }
        // Equal shapes prove representability. A packed or non-null field
        // can also accept some values from a less restrictive source. Check
        // the full range before either end of an overlapping copy commits.
        let sources = self.cells.get(from.clone()).ok_or(Error::InvalidState)?;
        let targets = self
            .cells
            .get(self.range.clone())
            .ok_or(Error::InvalidState)?;
        for (index, (source, target)) in from.clone().zip(sources.iter().zip(targets)) {
            source.check(index)?;
            if source.shape() != target.shape() {
                target.admit_other(source)?;
            }
            self.task.check()?;
        }
        if from.is_empty() {
            return self.task.check();
        }
        // Stopping between writes can destroy a retry's overlapping source.
        // Defer cancellation through the move of the prepaid range.
        let backwards = self.range.start > from.start;
        let mut pairs = self.range.zip(from);
        while let Some((to, from)) = if backwards {
            pairs.next_back()
        } else {
            pairs.next()
        } {
            let value = self
                .cells
                .get(from)
                .and_then(Slot::value)
                .ok_or(Error::InvalidState)?;
            self.cells
                .get_mut(to)
                .ok_or(Error::InvalidState)?
                .replace(value)?;
        }
        Ok(())
    }
}

/// Revoke tentative positions on the issued view before a failed decoder
/// or header append gives the suffix back to host storage.
struct Unpublished<'a>(&'a mut [Slot]);

impl Unpublished<'_> {
    fn repair(prefix: &mut [Slot], slot: &mut Slot) -> Result<(), Error> {
        recover_displaced(prefix, slot, |cell| cell.position().map(|(at, _)| at))
    }

    fn commit(mut self) {
        self.0 = &mut [];
    }
}

impl Drop for Unpublished<'_> {
    fn drop(&mut self) {
        self.0.fill_with(|| Slot::Vacant);
    }
}

#[derive(Eq, PartialEq)]
enum CellShape {
    Vector,
    Scalar(core::mem::Discriminant<Scalar>),
    Nullable(HeapType),
    Required(HeapType),
}

#[derive(Clone, Copy)]
enum Scalar {
    NullOnly,
    Byte(u8),
    Half(u16),
    I32(i32),
    I64(i64),
    F32(u32),
    F64(u64),
    Ref(Reference),
}

impl Scalar {
    fn replace(&mut self, value: Value) -> Result<(), Error> {
        match (self, value) {
            (Self::NullOnly, Value::Ref(Reference::Null)) => {}
            (Self::Byte(x), Value::I32(v)) => {
                *x = u8::try_from(v).map_err(|_| Error::InvalidState)?
            }
            (Self::Half(x), Value::I32(v)) => {
                *x = u16::try_from(v).map_err(|_| Error::InvalidState)?
            }
            (Self::I32(x), Value::I32(v)) => *x = v,
            (Self::I64(x), Value::I64(v)) => *x = v,
            (Self::F32(x), Value::F32(v)) => *x = v,
            (Self::F64(x), Value::F64(v)) => *x = v,
            _ => return Err(Error::InvalidState),
        }
        Ok(())
    }

    fn value(&self) -> Value {
        match *self {
            Self::NullOnly => Value::Ref(Reference::Null),
            Self::Byte(x) => Value::I32(i32::from(x)),
            Self::Half(x) => Value::I32(i32::from(x)),
            Self::I32(x) => Value::I32(x),
            Self::I64(x) => Value::I64(x),
            Self::F32(x) => Value::F32(x),
            Self::F64(x) => Value::F64(x),
            Self::Ref(x) => Value::Ref(x),
        }
    }
}

// The low bit holds write permission. Twice the greatest possible
// index of a 24-byte slice still has a high byte no greater than ten.
slots! {
    0=>V0,S0,R0,N0; 1=>V1,S1,R1,N1; 2=>V2,S2,R2,N2; 3=>V3,S3,R3,N3; 4=>V4,S4,R4,N4; 5=>V5,S5,R5,N5;
    6=>V6,S6,R6,N6; 7=>V7,S7,R7,N7; 8=>V8,S8,R8,N8; 9=>V9,S9,R9,N9; 10=>V10,S10,R10,N10;
}

impl Slot {
    fn check(&self, at: usize) -> Result<(), Error> {
        if self.position().map(|(index, _)| index) != Some(at) {
            return Err(Error::InvalidState);
        }
        Ok(())
    }

    fn at(&self, at: usize) -> Result<Value, Error> {
        self.check(at)?;
        self.value().ok_or(Error::InvalidState)
    }
}

/// Storage saved by extent alone. Unlike a scratch list, a published
/// memory or table must never charge spare capacity, even across suspension.
pub struct Block<H: Storage, T: Send + Sync, A = ()> {
    address: A,
    buffer: H::Buffer<T>,
    paid: PaidCapacity,
}

/// Read-only identity of one block payer. Does not authorize writes.
#[derive(Clone, Copy)]
pub struct BlockOwner(Identity);

// Staging does not require copying the host's elements. In particular,
// an issued operand position remains non-Copy throughout replacement.
impl<H: Host, T: Send + Sync, A> Block<H, T, A> {
    /// Sample the host before a probe or a refused buffer's destructor
    /// can clear a stop. Only an ordinary refusal may become guest -1.
    fn fresh(host: &H, len: usize) -> Result<Option<H::Buffer<T>>, Error> {
        let mut buffer = host.buffer();
        if host.cancelled() {
            return Err(Error::Cancelled);
        }
        if len != 0 {
            let reserved = buffer.reserve(len);
            if host.cancelled() {
                return Err(Error::Cancelled);
            }
            if reserved.is_err() {
                return Ok(None);
            }
        }
        Ok(Some(buffer))
    }

    /// Keep the staged loan private until the same allocation is readable.
    /// A host can switch views even while lending the expected address.
    fn write_staged<E>(
        host: &H,
        buffer: &mut H::Buffer<T>,
        len: usize,
        write: impl FnOnce(&mut [T]) -> Result<(), E>,
    ) -> Result<(), E>
    where
        E: From<Error>,
    {
        if host.cancelled() {
            return Err(Error::Cancelled.into());
        }
        let lend =
            willclimb_storage::prepare_write(buffer, len..=len).ok_or(Error::InvalidState)?;
        if host.cancelled() {
            return Err(Error::Cancelled.into());
        }
        let cells = lend().ok_or(Error::InvalidState)?;
        if host.cancelled() {
            return Err(Error::Cancelled.into());
        }
        write(cells)?;
        let address = cells.as_ptr();
        if host.cancelled() {
            return Err(Error::Cancelled.into());
        }
        let readable = buffer.as_ref();
        if readable.len() != len || (len != 0 && readable.as_ptr() != address) {
            return Err(Error::InvalidState.into());
        }
        if host.cancelled() {
            return Err(Error::Cancelled.into());
        }
        Ok(())
    }
}

impl<H: Host, T: Copy + Send + Sync, A: Copy> Block<H, T, A> {
    pub fn check_owner(&self, owner: BlockOwner) -> Result<(), Error> {
        self.paid.check_owner(Some(owner.0))
    }

    pub const fn address(&self) -> A {
        self.address
    }

    /// Validate the precise view returned to the caller. A shorter slice
    /// cannot represent the charged extent in a snapshot.
    pub fn read<'b>(&'b self, task: &'b Task<'_, H>) -> Result<&'b [T], Error> {
        self.read_paired(task, ())
    }

    /// A disjoint copy can retain its source while the same payer funds the transfer.
    pub fn source<'b>(&'b self, access: &BlockAccess<'b, '_, H>) -> Result<&'b [T], Error> {
        self.lend(access.payer(), ())
    }

    pub fn read_paired<'b>(
        &'b self,
        task: &'b Task<'_, H>,
        peer: impl MirrorPayer,
    ) -> Result<&'b [T], Error> {
        self.lend(task, peer)
    }

    fn lend(&self, task: &Task<'_, H>, peer: impl MirrorPayer) -> Result<&[T], Error> {
        self.paid.check_owner(task.account)?;
        task.inspect(peer, || self.prefix())
    }

    /// The suffix writer has already initialized the new cells. Verify
    /// its result without lending the live prefix back to a host writer.
    fn check_growth(
        host: &H,
        written: willclimb_storage::WrittenExtent<'_, H::Buffer<T>, T>,
    ) -> Result<(), Error> {
        if host.cancelled() {
            return Err(Error::Cancelled);
        }
        if !written.valid() {
            return Err(Error::InvalidState);
        }
        if host.cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    fn prefix(&self) -> Result<&[T], Error> {
        let items = self.buffer.as_ref();
        if items.len() != self.count() {
            return Err(Error::InvalidState);
        }
        Ok(items)
    }

    pub fn write<'b>(&'b mut self, access: &BlockAccess<'b, '_, H>) -> Result<&'b mut [T], Error> {
        self.write_paired(access, ())
    }

    pub fn write_paired<'b>(
        &'b mut self,
        access: &BlockAccess<'b, '_, H>,
        mut peer: impl MirrorPayer,
    ) -> Result<&'b mut [T], Error> {
        let task = &access.0;
        self.paid.check_owner(task.account)?;
        let len = self.count();
        let result = task.write_extent(&mut self.buffer, len, &mut peer);
        task.check_pair(&mut peer)?;
        result
    }

    pub const fn count(&self) -> usize {
        self.paid.extent
    }

    pub fn get(&self, task: &Task<'_, H>, i: usize) -> Result<T, Error> {
        self.read(task)?.get(i).copied().ok_or(Error::InvalidState)
    }

    /// Admit the same replacement peak as a list and meter both the old
    /// cells and the suffix. An abandoned fuel wait or partial host fill
    /// drops only the replacement. No published length or charge changes.
    pub async fn grow(
        &mut self,
        task: &mut Task<'_, H>,
        len: usize,
        value: T,
    ) -> Result<Expansion, Error> {
        self.grow_publishing(task.blocks(), len, value, None).await
    }

    /// Publish the extent, charge and associated view epoch before retiring
    /// any host storage. Its destructor can run arbitrary host code.
    pub async fn grow_publishing(
        &mut self,
        access: BlockAccess<'_, '_, H>,
        len: usize,
        value: T,
        epoch: Option<Advance<'_>>,
    ) -> Result<Expansion, Error> {
        let task = access.0;
        self.paid.check_owner(task.account)?;
        let old = self.count();
        let count = sub(len, old)?;
        if count == 0 {
            task.charge(0).await?;
            return Ok(Advance::complete(epoch));
        }
        task.charge_scratch(old, mul(len, size_of::<T>())?).await?;
        let host = task.host();
        // A host may extend its original allocation only when the fill
        // charge cannot park and it promises an infallible suffix writer.
        // On refusal the suffix is never charged. There is no suspension
        // between reserving the extent and publishing both counters.
        if let Phase::Executing = task.phase
            && let Some(fuel) = task.fuel.checked_add(count)
            && task.policy.limit(Resource::Fuel) >= Limit::Finite(fuel)
        {
            let before = task.fuel;
            let mut attempt = InPlaceGrowth {
                task,
                block: self,
                fuel: None,
            };
            let memory = attempt
                .task
                .admit_memory(mul(count, size_of::<T>())?)
                .await?;
            if attempt.block.buffer.as_ref().len() != old {
                return Err(Error::InvalidState);
            }
            // The prefix borrow can stop the task. Nothing needs rollback
            // until the host receives a mutable reservation request.
            if host.cancelled() {
                return Err(Error::Cancelled);
            }
            attempt.fuel = Some(fuel);
            let refused = match VacantSuffix::request(&mut attempt.block.buffer, len) {
                Some(Ok(_)) if host.cancelled() => {
                    // Reservation can stop the task. Retire any stray cells
                    // without running or charging the writer.
                    attempt.fuel = Some(before);
                    attempt.rollback()?;
                    return Err(Error::Cancelled);
                }
                Some(Ok(suffix)) => {
                    let write = suffix.writer(old..len).ok_or(Error::InvalidState)?;
                    if host.cancelled() {
                        drop(write);
                        attempt.fuel = Some(before);
                        attempt.rollback()?;
                        return Err(Error::Cancelled);
                    }
                    let written = write(value).ok_or(Error::InvalidState)?;
                    if let Err(error) = Self::check_growth(host, written) {
                        // Report prefix damage in preference to cancellation.
                        attempt.rollback()?;
                        return Err(error);
                    }
                    memory.commit();
                    attempt.task.fuel = fuel;
                    attempt.block.paid.extent = len;
                    attempt.fuel = None;
                    return Ok(Advance::complete(epoch));
                }
                Some(Err(_)) => true,
                None => false,
            };
            // Refusal and fallback both require an intact prefix. Preserve
            // a reservation stop even if that integrity probe clears it.
            let reserved = attempt.task.check();
            if attempt.block.buffer.as_ref().len() != old {
                return Err(Error::InvalidState);
            }
            attempt.fuel = None;
            reserved?;
            attempt.task.check()?;
            if refused {
                return Ok(Expansion::Refused);
            }
        }
        let Some(mut buffer) = Self::fresh(host, len)? else {
            // Retiring a refused buffer may itself stop the task.
            task.check()?;
            return Ok(Expansion::Refused);
        };
        task.charge(count).await?;
        let memory = task.admit_memory(mul(count, size_of::<T>())?).await?;
        buffer.fill(len, value)?;
        // The next host borrow can clear a stop raised by the fill.
        if host.cancelled() {
            return Err(Error::Cancelled);
        }
        let src = self.prefix()?;
        Self::write_staged(host, &mut buffer, len, |dst| {
            let (prefix, suffix) = dst
                .split_at_mut_checked(src.len())
                .ok_or(Error::InvalidState)?;
            prefix.copy_from_slice(src);
            suffix.fill_with(|| value);
            Ok::<_, Error>(())
        })?;
        let previous = core::mem::replace(&mut self.buffer, buffer);
        self.paid.extent = len;
        memory.commit();
        let complete = Advance::complete(epoch);
        drop(previous);
        Ok(complete)
    }
}

/// Once the host has access to the live buffer, even an unwind must
/// charge the attempted fill and retire any unpublished cells.
struct InPlaceGrowth<'a, 'h, H: Host, T: Send + Sync, A> {
    task: &'a mut Task<'h, H>,
    block: &'a mut Block<H, T, A>,
    fuel: Option<usize>,
}

impl<H: Host, T: Send + Sync, A> InPlaceGrowth<'_, '_, H, T, A> {
    fn rollback(&mut self) -> Result<(), Error> {
        if let Some(fuel) = self.fuel.take() {
            self.task.fuel = fuel;
            let old = self.block.paid.extent;
            self.task
                .rollback(&mut self.block.buffer, old, old, |_, _| Ok(()))?;
        }
        Ok(())
    }
}

impl<H: Host, T: Send + Sync, A> Drop for InPlaceGrowth<'_, '_, H, T, A> {
    fn drop(&mut self) {
        // rollback marks the task damaged if truncation lost live cells.
        let _status = self.rollback();
    }
}

impl<H: Host, T: Copy + Send + Sync> Block<H, T> {
    /// Bind even an empty block to its payer. Keep the entire charge
    /// provisional until the exact initialized host view is admitted.
    pub async fn reserve<'a>(
        task: &'a mut Task<'_, H>,
        extent: usize,
    ) -> Result<InitialBlock<'a, H, T>, Error> {
        task.check()?;
        let host = task.host();
        let owner = task.account()?.stamp();
        let memory = task.admit_memory(mul(extent, size_of::<T>())?).await?;
        let buffer = Self::fresh(host, extent)?.ok_or(Error::Allocation)?;
        if !buffer.as_ref().is_empty() {
            return Err(Error::InvalidState);
        }
        if host.cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(InitialBlock {
            host,
            memory,
            buffer,
            paid: PaidCapacity { owner, extent },
        })
    }

    /// Once published, neither the slot nor the funding receipt can be
    /// detached from the buffer by a caller.
    pub fn publish<A>(self, address: A) -> Block<H, T, A>
    where
        A: Copy,
    {
        Block {
            address,
            buffer: self.buffer,
            paid: self.paid,
        }
    }
}

/// No live charge survives dropping a partial or rejected initialization.
#[must_use]
pub struct InitialBlock<'a, H: Host, T: Send + Sync> {
    host: &'a H,
    memory: Reservation<'a>,
    buffer: H::Buffer<T>,
    paid: PaidCapacity,
}

impl<'a, H: Host, T: Copy + Send + Sync> InitialBlock<'a, H, T> {
    pub fn fill(self, value: T) -> Result<Block<H, T>, Error> {
        // Host fill establishes writable storage. Publish only the guest seed.
        self.initialize(value)?.publish(|cells| {
            cells.fill_with(|| value);
            Ok(())
        })
    }

    pub fn initialize(mut self, value: T) -> Result<FullBlock<'a, H, T>, Error> {
        if self.host.cancelled() {
            return Err(Error::Cancelled);
        }
        self.buffer.fill(self.paid.extent, value)?;
        if self.host.cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(FullBlock(self))
    }

    /// Only the payer may authorize each staged table slot. A later
    /// host probe or vacancy request can clear an earlier stop.
    pub fn stage(mut self, value: T) -> Result<FullBlock<'a, H, T>, Error> {
        if self.host.cancelled() {
            return Err(Error::Cancelled);
        }
        for index in 0..self.paid.extent {
            if self.buffer.as_ref().len() != index {
                return Err(Error::InvalidState);
            }
            if self.host.cancelled() {
                return Err(Error::Cancelled);
            }
            let write = self.buffer.vacant()?;
            if self.host.cancelled() {
                return Err(Error::Cancelled);
            }
            write(value);
            if self.host.cancelled() {
                return Err(Error::Cancelled);
            }
        }
        Ok(FullBlock(self))
    }
}

#[must_use]
pub struct FullBlock<'a, H: Host, T: Send + Sync>(InitialBlock<'a, H, T>);

impl<H: Host, T: Copy + Send + Sync> FullBlock<'_, H, T> {
    /// A saved allocation must replace every provisional cell.
    pub fn copy(self, source: &[T]) -> Result<Block<H, T>, Error> {
        self.publish(|cells| {
            if cells.len() != source.len() {
                return Err(Error::InvalidState);
            }
            cells.copy_from_slice(source);
            Ok(())
        })
    }

    /// Keep the checked allocation private until all values are decoded.
    pub fn decode<E>(self, mut next: impl FnMut() -> Result<T, E>) -> Result<Block<H, T>, E>
    where
        E: From<Error>,
    {
        let host = self.0.host;
        // Drop the decoder inside the write, before the final stop check and charge.
        self.publish(move |cells| {
            for cell in cells {
                *cell = next()?;
                if host.cancelled() {
                    return Err(Error::Cancelled.into());
                }
            }
            Ok(())
        })
    }

    fn publish<E>(self, decode: impl FnOnce(&mut [T]) -> Result<(), E>) -> Result<Block<H, T>, E>
    where
        E: From<Error>,
    {
        let mut pending = self.0;
        Block::<H, T>::write_staged(
            pending.host,
            &mut pending.buffer,
            pending.paid.extent,
            decode,
        )?;
        pending.memory.commit();
        Ok(Block {
            address: (),
            buffer: pending.buffer,
            paid: pending.paid,
        })
    }
}

/// A checked increment published with an extent before retiring old storage.
pub struct Advance<'a> {
    epoch: &'a mut usize,
    next: usize,
}

impl<'a> Advance<'a> {
    pub fn new(epoch: &'a mut usize) -> Result<Self, Error> {
        let next = add(*epoch, 1)?;
        Ok(Self { epoch, next })
    }

    const fn complete(advance: Option<Self>) -> Expansion {
        if let Some(Self { epoch, next }) = advance {
            *epoch = next;
        }
        Expansion::Complete
    }
}

pub enum Expansion {
    Complete,
    Refused,
}

pub const fn exception(store: Identity, id: ExceptionId) -> HostException {
    HostException { store, id }
}

pub fn issuer(store: Option<Identity>, exception: HostException) -> Result<Identity, Error> {
    if store == Some(exception.store) {
        Ok(exception.store)
    } else {
        Err(Error::Argument)
    }
}

const fn values(store: Identity, raw: RawValues<'_>) -> Values<'_> {
    Values { store, raw }
}

/// An already issued export can become a reference without a storage loan.
pub fn function(store: Identity, address: FuncAddr) -> HostValue {
    expose(store, Value::Ref(Reference::Func(address)))
}

fn expose(store: Identity, value: Value) -> HostValue {
    value.map_ref(|raw| match raw {
        Reference::Null
        | Reference::Extern(_)
        | Reference::Host(_)
        | Reference::Eq(EqRef::I31(_)) => HostRef::portable(raw),
        Reference::Func(_)
        | Reference::Eq(EqRef::Array(_) | EqRef::Struct(_))
        | Reference::Exn(_)
        | Reference::InternalExtern(_) => HostRef {
            owner: Some(store),
            raw,
        },
    })
}

pub fn resolve(store: Identity, value: HostValue) -> Result<Value, Error> {
    if let Value::Ref(reference) = value {
        reference.resolve(store)?;
    }
    Ok(value.map_ref(HostRef::raw))
}

pub fn bound<T>(store: Identity, value: HostRef<T>) -> Result<T, Error>
where
    T: Copy,
{
    value.resolve(store)
}

pub const fn wrapped(store: Identity, raw: WrappedId) -> HostRef<WrappedId> {
    HostRef {
        owner: Some(store),
        raw,
    }
}

pub const fn equality(store: Identity, raw: EqRef) -> HostRef<EqRef> {
    match raw {
        EqRef::I31(value) => HostRef::i31(value),
        EqRef::Array(_) | EqRef::Struct(_) => HostRef {
            owner: Some(store),
            raw,
        },
    }
}

// Each swap restores a prefix position. Never displace a correctly
// issued row, even if a faulty host supplies two with the same ordinal.
// Bound the walk even when a Positioned implementation changes its answer.
fn recover_displaced<T>(
    prefix: &mut [T],
    slot: &mut T,
    position: impl Fn(&T) -> Option<usize>,
) -> Result<(), Error> {
    let mut remaining = prefix.len();
    while let Some(index) = position(slot) {
        remaining = remaining.checked_sub(1).ok_or(Error::InvalidState)?;
        let old = prefix.get_mut(index).ok_or(Error::InvalidState)?;
        if position(old) == Some(index) {
            return Err(Error::InvalidState);
        }
        core::mem::swap(old, slot);
    }
    Ok(())
}

/// A host may implement the two view traits independently. Compare them
/// at each writable borrow, so moving or growing storage stays valid.
pub fn writable<T>(
    buffer: &mut impl Buffer<T>,
    extent: core::ops::RangeInclusive<usize>,
) -> Result<&mut [T], Error> {
    willclimb_storage::writable(buffer, extent).ok_or(Error::InvalidState)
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
