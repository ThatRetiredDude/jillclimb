//! Integer atomic operations on isolated and explicitly shared byte blocks.
#![no_std]

use core::ops::Range;
use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, Prepared};
use jillclimb_binary::{ElementType, Numeric, to_uint32};
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::{AtomicDestination, BufferHost, BufferId, Buffers};
use jillclimb_call::ErrorKind;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_policy::{Fault, Resource};
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::{ORDER, PendingElement, Views};

/// The initial length, sampled before index conversion can run guest code.
#[derive(Clone, Copy, Debug)]
pub struct Array<P> {
    target: PendingElement,
    length: usize,
    permission: P,
}

impl Array<Read> {
    pub fn read<H>(state: &mut Views<'_, H>, value: Value) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        Ok(Receiver::parse(state, value)?.array(Read(())))
    }
}

impl Array<Write> {
    /// Reject immutable receivers before converting any index or operand.
    pub fn write<H>(state: &mut Views<'_, H>, value: Value) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let receiver = Receiver::parse(state, value)?;
        if receiver.immutable {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        Ok(receiver.array(Write(())))
    }
}

impl Array<Wait> {
    /// Only shared signed words can have waiters. Notify also accepts
    /// private signed words, for which it only checks the original index.
    pub fn notify<H>(
        state: &mut Views<'_, H>,
        value: Value,
    ) -> Result<NotifyArray, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let receiver = Receiver::parse(state, value)?;
        let width = receiver.width.ok_or(Failure::Guest(ErrorKind::Type))?;
        Ok(if receiver.shared {
            NotifyArray::Shared(receiver.array(width))
        } else {
            NotifyArray::Private(PrivateNotify(receiver.length))
        })
    }

    pub fn wait<H>(state: &mut Views<'_, H>, value: Value) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        match Self::notify(state, value)? {
            NotifyArray::Shared(array) => Ok(array),
            NotifyArray::Private(_) => Err(Failure::Guest(ErrorKind::Type)),
        }
    }
}

impl<P: Copy> Array<P> {
    pub const fn target(&self) -> &PendingElement {
        &self.target
    }

    /// Use the original length even if index conversion resized the buffer.
    pub const fn at(self, index: usize) -> Option<Access<P>> {
        if index >= self.length {
            return None;
        }
        Some(Access {
            target: self.target,
            index,
            permission: self.permission,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub enum NotifyArray {
    Private(PrivateNotify),
    Shared(Array<Wait>),
}

#[derive(Clone, Copy, Debug)]
pub struct PrivateNotify(usize);

impl PrivateNotify {
    pub const fn contains(self, index: usize) -> bool {
        index < self.0
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Read(());

#[derive(Clone, Copy, Debug)]
pub struct Write(());

#[derive(Clone, Copy, Debug)]
pub enum Wait {
    Int32,
    BigInt64,
}

struct Receiver {
    target: PendingElement,
    length: usize,
    shared: bool,
    immutable: bool,
    width: Option<Wait>,
}

impl Receiver {
    fn parse<H>(state: &mut Views<'_, H>, value: Value) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        state.buffers.check_payer(state.budget)?;
        state.budget.charge(state.host, Resource::Fuel, 1)?;
        let Value::Object(object) = value else {
            return Err(Failure::Guest(ErrorKind::Type));
        };
        if !matches!(state.heap.kind(object)?, ObjectKind::TypedArray { .. }) {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        let view = state.indexed(object)?;
        let shape = view.backing.shape;
        view.view.bounds(shape)?;
        let element = view.view.element();
        let width = match element {
            ElementType::Int32 => Some(Wait::Int32),
            ElementType::BigInt64 => Some(Wait::BigInt64),
            ElementType::Int8
            | ElementType::Uint8
            | ElementType::Int16
            | ElementType::Uint16
            | ElementType::Uint32
            | ElementType::BigUint64 => None,
            ElementType::Uint8Clamped
            | ElementType::Float16
            | ElementType::Float32
            | ElementType::Float64 => return Err(Failure::Guest(ErrorKind::Type)),
        };
        Ok(Self {
            target: PendingElement::new(state, object, element)?,
            length: view.view.length(shape),
            shared: shape.is_shared(),
            immutable: shape.is_immutable(),
            width,
        })
    }

    const fn array<P>(&self, permission: P) -> Array<P> {
        Array {
            target: self.target,
            length: self.length,
            permission,
        }
    }
}

/// An index that was valid before operand conversion. No backing address or
/// borrowed storage survives a guest call.
#[derive(Clone, Copy, Debug)]
pub struct Access<P> {
    permission: P,
    target: PendingElement,
    index: usize,
}

impl<P: Copy> Access<P> {
    pub const fn target(&self) -> &PendingElement {
        &self.target
    }

    pub async fn load<H>(self, state: &mut Views<'_, H>) -> Result<Value, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let current = self.location(state)?.read(state.host, state.buffers)?;
        Ok(pin!(state.value(current)).await?)
    }

    /// Only the low bits of operands matter for read-modify-write and wait.
    pub fn operand<H>(
        self,
        state: &mut Views<'_, H>,
        primitive: Value,
    ) -> Result<u64, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        self.target.enter(state)?;
        Ok(self.bits(state.numeric(self.target.element(), primitive)?))
    }

    fn location<H>(self, state: &mut Views<'_, H>) -> Result<Location, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let object = self.target.enter(state)?;
        state.budget.charge(state.host, Resource::Fuel, 1)?;
        let view = state.indexed(object)?;
        if view.view.element() != self.target.element() {
            return Err(Fault::InvalidState.into());
        }
        let shape = view.backing.shape;
        // An invalid view throws TypeError. A still-valid length-tracking
        // view that lost the requested element throws RangeError.
        view.view.bounds(shape)?;
        let range = view
            .view
            .index(shape, self.index)
            .ok_or(Failure::Guest(ErrorKind::Range))?;
        Ok(Location {
            element: self.target.element(),
            id: view.backing.id,
            range,
        })
    }

    fn bits(self, numeric: Numeric) -> u64 {
        match numeric {
            Numeric::BigInt64(n) => n.cast_unsigned(),
            Numeric::BigUint64(n) => n,
            Numeric::Number(n) => {
                let mask = match self.target.element().size() {
                    1 => u32::from(u8::MAX),
                    2 => u32::from(u16::MAX),
                    _ => u32::MAX,
                };
                u64::from(to_uint32(n) & mask)
            }
        }
    }
}

impl Access<Write> {
    /// Store returns the converted integer before narrowing it to the view.
    pub async fn store<H>(
        self,
        state: &mut Views<'_, H>,
        primitive: Value,
    ) -> Result<Value, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let host = state.host;
        let (value, bits) = if self.target.element().is_bigint() {
            // Perform all guest-visible conversion checks before revalidation.
            // Delay allocating the full integer until the index is valid.
            (primitive, self.operand(state, primitive)?)
        } else {
            self.target.enter(state)?;
            let n = state.inputs().number(primitive)?;
            let integer = if n.is_nan() || n.abs() < 1.0 {
                0.0
            } else {
                jillclimb_math::trunc(n)
            };
            (Value::Number(integer), u64::from(to_uint32(integer)))
        };
        let location = self.location(state)?;
        let buffers = &mut *state.buffers;
        if matches!(value, Value::Number(_) | Value::BigInt(_)) {
            let mut raw = location.element.zero();
            publish(raw.bytes_mut(), bits);
            buffers.write(host, state.budget, location.id, location.range, raw.bytes())?;
            return Ok(value);
        }
        // The full ToBigInt result can be wider than the element. Acquire
        // the current destination only after that result has been staged.
        let mut commit = move |integer: Prepared<'_, H>| {
            let id = buffers.with_atomic_destination(
                host,
                location.id,
                location.range.clone(),
                |destination| match destination {
                    AtomicDestination::Local(bytes) => {
                        integer.commit(|| publish(bytes.into_mut(), bits))
                    }
                    AtomicDestination::Shared(lane) => {
                        let word = lane.word().ok_or(Fault::InvalidState)?;
                        integer.commit(|| word.store(bits))
                    }
                },
            )?;
            Ok(Value::BigInt(id))
        };
        let coerced = if let Value::String(string) = value {
            pin!(jillclimb_bigint_ops::from_string_with(
                host,
                state.budget,
                state.integers,
                state.heap.string(string)?,
                commit
            ))
            .await?
            .ok_or(Fault::InvalidState)?
        } else if matches!(value, Value::Boolean(_)) {
            let integer = pin!(state.integers.prepare64(host, state.budget, bits, false)).await?;
            commit(integer)?
        } else {
            return Err(Fault::InvalidState.into());
        };
        Ok(coerced)
    }

    /// Reads and unsuccessful guest comparisons linearize at the load.
    /// A shared write linearizes at the successful compare-and-exchange.
    /// Reserve the exact result first, with no lock held across suspension.
    pub async fn modify<H>(
        self,
        state: &mut Views<'_, H>,
        action: Modify,
    ) -> Result<Value, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let location = self.location(state)?;
        let host = state.host;
        loop {
            let old = location.read(host, state.buffers)?;
            let bits = self.bits(old);
            let update = action.apply(bits);
            if let Numeric::Number(n) = old {
                if state.buffers.with_atomic_destination(
                    host,
                    location.id,
                    location.range.clone(),
                    |destination| {
                        state.budget.check(host)?;
                        Ok(try_update(destination, bits, update))
                    },
                )? {
                    return Ok(Value::Number(n));
                }
            } else {
                let integer = pin!(state.integers.prepare64(
                    host,
                    state.budget,
                    bits,
                    self.target.element() == ElementType::BigInt64,
                ))
                .await?;
                if let Some(id) = state.buffers.with_atomic_destination(
                    host,
                    location.id,
                    location.range.clone(),
                    |destination| integer.commit_if(|| try_update(destination, bits, update)),
                )? {
                    return Ok(Value::BigInt(id));
                }
            }
            // A competing write invalidated the sample. Discard the
            // provisional result and retry without repeating guest effects.
            state.budget.charge_fuel(host, 1).await?;
        }
    }
}

impl Access<Wait> {
    /// Only an aligned shared integer location can have waiters.
    /// Its identity and byte index survive shared-buffer growth.
    pub fn address<H>(self, state: &mut Views<'_, H>) -> Result<Address, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let view = state.indexed(self.target.enter(state)?)?;
        let backing = view.backing;
        if !backing.shape.is_shared() || view.view.element() != self.target.element() {
            return Err(Fault::InvalidState);
        }
        let range = view
            .view
            .index(backing.shape, self.index)
            .ok_or(Fault::InvalidState)?;
        Ok(Address {
            buffer: state.heap.suspend_getter(backing.object)?,
            byte_offset: range.start,
            width: self.permission,
        })
    }

    pub fn matches<H>(
        self,
        state: &mut Views<'_, H>,
        expected: u64,
    ) -> Result<bool, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let current = self.location(state)?.read(state.host, state.buffers)?;
        Ok(self.bits(current) == expected)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Modify {
    Add(u64),
    Sub(u64),
    And(u64),
    Or(u64),
    Xor(u64),
    Exchange(u64),
    CompareExchange { expected: u64, replacement: u64 },
}

impl Modify {
    /// Unsigned arithmetic modulo 2^64 followed by truncation yields the
    /// specified modular operation for every supported element width.
    const fn apply(self, old: u64) -> Update {
        let replacement = match self {
            Self::Add(n) => old.wrapping_add(n),
            Self::Sub(n) => old.wrapping_sub(n),
            Self::And(n) => old & n,
            Self::Or(n) => old | n,
            Self::Xor(n) => old ^ n,
            Self::Exchange(n) => n,
            Self::CompareExchange {
                expected,
                replacement,
            } => {
                if old != expected {
                    return Update::Mismatch;
                }
                replacement
            }
        };
        Update::Replace(replacement)
    }
}

/// A mismatch linearizes at the load. Invalidate the same local mirror
/// on either outcome, but never write back a stale shared value.
#[derive(Clone, Copy)]
enum Update {
    Mismatch,
    Replace(u64),
}

/// The wait key identifies a byte position independently of the view.
#[derive(Clone, Copy, Debug)]
pub struct Address {
    buffer: PendingGetter<ObjectId>,
    byte_offset: usize,
    width: Wait,
}

impl Address {
    /// Resolve the shared word only against its issuing heap and backing store.
    pub fn buffer<H>(
        self,
        host: &H,
        heap: &Heap<H>,
        buffers: &Buffers<H>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost + BufferHost,
    {
        let buffer = self.buffer.enter(heap)?;
        let ObjectKind::ArrayBuffer(id) = heap.kind(buffer)? else {
            return Err(Fault::InvalidState);
        };
        let shape = heap.buffer_shape(host, buffers, id)?;
        if !shape.is_shared() || shape.byte_length().saturating_sub(self.byte_offset) < self.width()
        {
            return Err(Fault::InvalidState);
        }
        Ok(buffer)
    }
    pub const fn byte_offset(self) -> usize {
        self.byte_offset
    }
    pub const fn width(self) -> usize {
        match self.width {
            Wait::Int32 => size_of::<i32>(),
            Wait::BigInt64 => size_of::<i64>(),
        }
    }
}

struct Location {
    element: ElementType,
    id: BufferId,
    range: Range<usize>,
}

impl Location {
    fn read<H>(&self, host: &H, buffers: &Buffers<H>) -> Result<Numeric, Fault<H::Error>>
    where
        H: BufferHost,
    {
        let mut raw = self.element.zero();
        buffers.read(host, self.id, self.range.clone(), raw.bytes_mut())?;
        Ok(raw.decode(ORDER))
    }
}

fn try_update(destination: AtomicDestination<'_>, expected: u64, update: Update) -> bool {
    match destination {
        AtomicDestination::Local(bytes) => {
            let lane = bytes.into_mut();
            if let Update::Replace(replacement) = update {
                publish(lane, replacement);
            }
            true
        }
        AtomicDestination::Shared(lane) => match update {
            Update::Mismatch => true,
            Update::Replace(replacement) => lane.try_replace(expected, replacement),
        },
    }
}

/// All typed arrays in this agent use little-endian order.
fn publish(destination: &mut [u8], bits: u64) {
    for (out, byte) in destination.iter_mut().zip(bits.to_le_bytes()) {
        *out = byte;
    }
}
