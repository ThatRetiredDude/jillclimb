//! Integer atomic operations on the exclusive backing blocks of one agent.
#![no_std]
#![forbid(unsafe_code)]

use core::ops::Range;
use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::{ElementType, Numeric, to_uint32};
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_call::ErrorKind;
use jillclimb_heap::{HeapHost, ObjectKind};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::{ORDER, Views};

/// The initial length, sampled before index conversion can run guest code.
#[derive(Clone, Copy, Debug)]
pub struct Array {
    object: ObjectId,
    element: ElementType,
    length: usize,
    shared: bool,
}

impl Array {
    pub fn validate<H>(
        state: &mut Views<'_, H>,
        value: Value,
        mode: Mode,
    ) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        state.budget.charge(state.host, Resource::Fuel, 1)?;
        let Value::Object(object) = value else {
            return Err(Failure::Guest(ErrorKind::Type));
        };
        if !matches!(state.heap.kind(object)?, ObjectKind::TypedArray { .. }) {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        let view = state.indexed(object)?;
        let shape = view.backing.shape;
        if mode == Mode::Write && shape.is_immutable() {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        view.view.bounds(shape)?;
        let element = view.view.element();
        let allowed = match element {
            ElementType::Int32 | ElementType::BigInt64 => true,
            ElementType::Int8
            | ElementType::Uint8
            | ElementType::Int16
            | ElementType::Uint16
            | ElementType::Uint32
            | ElementType::BigUint64 => mode != Mode::Waitable,
            ElementType::Uint8Clamped
            | ElementType::Float16
            | ElementType::Float32
            | ElementType::Float64 => false,
        };
        if !allowed {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        Ok(Self {
            object,
            element,
            length: view.view.length(shape),
            shared: shape.is_shared(),
        })
    }

    pub const fn shared(self) -> bool {
        self.shared
    }

    /// Use the original length even if index conversion resized the buffer.
    pub const fn at(self, index: usize) -> Option<Access> {
        if index >= self.length {
            return None;
        }
        Some(Access {
            object: self.object,
            element: self.element,
            index,
        })
    }
}

/// Wait and notify require a signed word or double word. Atomic writes
/// reject an immutable buffer before index or value conversion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Read,
    Write,
    Waitable,
}

/// An index that was valid before operand conversion. No backing address or
/// borrowed storage survives a guest call.
#[derive(Clone, Copy, Debug)]
pub struct Access {
    object: ObjectId,
    element: ElementType,
    index: usize,
}

impl Access {
    /// Only the low bits of operands matter for read-modify-write and wait.
    pub fn operand<H>(
        self,
        state: &mut Views<'_, H>,
        primitive: Value,
    ) -> Result<u64, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        Ok(self.bits(state.numeric(self.element, primitive)?))
    }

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
        let (value, bits) = if self.element.is_bigint() {
            // Perform all guest-visible conversion checks before revalidation.
            // Delay allocating the full integer until the index is valid.
            (primitive, self.operand(state, primitive)?)
        } else {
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
        let (coerced, destination) = if matches!(value, Value::Number(_) | Value::BigInt(_)) {
            let destination = location.destination(buffers)?;
            state.budget.check(host)?;
            (value, destination)
        } else {
            let stage =
                move |_: &mut Budget, id| Ok((Value::BigInt(id), location.destination(buffers)?));
            if let Value::String(string) = value {
                pin!(jillclimb_bigint_ops::from_string_with(
                    host,
                    state.budget,
                    state.integers,
                    state.heap.string(string)?,
                    stage
                ))
                .await?
                .ok_or(Fault::InvalidState)?
            } else if matches!(value, Value::Boolean(_)) {
                pin!(
                    state
                        .integers
                        .intern64_with(host, state.budget, bits, false, stage)
                )
                .await?
            } else {
                return Err(Fault::InvalidState.into());
            }
        };
        publish(destination, bits);
        Ok(coerced)
    }

    /// Return the signed or unsigned old value. In the `BigInt` case, acquire
    /// the destination while the result is provisional, then publish bytes
    /// only after interning has succeeded. No fallible work follows that commit.
    pub async fn modify<H>(
        self,
        state: &mut Views<'_, H>,
        action: Modify,
    ) -> Result<Value, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let location = self.location(state)?;
        let old = location.read(state.buffers, self.element)?;
        let bits = self.bits(old);
        let Some(replacement) = action.apply(bits) else {
            return Ok(pin!(state.value(old)).await?);
        };
        let host = state.host;
        let buffers = &mut *state.buffers;
        let (value, destination) = if let Numeric::Number(n) = old {
            let destination = location.destination(buffers)?;
            state.budget.check(host)?;
            (Value::Number(n), destination)
        } else {
            pin!(state.integers.intern64_with(
                host,
                state.budget,
                bits,
                self.element == ElementType::BigInt64,
                move |_, id| Ok((Value::BigInt(id), location.destination(buffers)?)),
            ))
            .await?
        };
        publish(destination, replacement);
        Ok(value)
    }

    /// Only an aligned shared integer location can have waiters.
    /// Its identity and byte index survive shared-buffer growth.
    pub fn address<H>(self, state: &Views<'_, H>) -> Result<Address, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let view = state.indexed(self.object)?;
        let backing = view.backing;
        if !backing.shape.is_shared()
            || !matches!(self.element, ElementType::Int32 | ElementType::BigInt64)
        {
            return Err(Fault::InvalidState);
        }
        let range = view
            .view
            .index(backing.shape, self.index)
            .ok_or(Fault::InvalidState)?;
        Ok(Address {
            buffer: backing.object,
            byte_offset: range.start,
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
        let current = self.location(state)?.read(state.buffers, self.element)?;
        Ok(self.bits(current) == expected)
    }

    fn location<H>(self, state: &mut Views<'_, H>) -> Result<Location, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        state.budget.charge(state.host, Resource::Fuel, 1)?;
        let view = state.indexed(self.object)?;
        if view.view.element() != self.element {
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
            id: view.backing.id,
            range,
        })
    }

    fn bits(self, numeric: Numeric) -> u64 {
        match numeric {
            Numeric::BigInt64(n) => n.cast_unsigned(),
            Numeric::BigUint64(n) => n,
            Numeric::Number(n) => {
                let mask = match self.element.size() {
                    1 => u32::from(u8::MAX),
                    2 => u32::from(u16::MAX),
                    _ => u32::MAX,
                };
                u64::from(to_uint32(n) & mask)
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Modify {
    Load,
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
    const fn apply(self, old: u64) -> Option<u64> {
        Some(match self {
            Self::Load => return None,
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
                    return None;
                }
                replacement
            }
        })
    }
}

/// The wait key identifies a byte position independently of the view.
#[derive(Clone, Copy, Debug)]
pub struct Address {
    pub buffer: ObjectId,
    pub byte_offset: usize,
}

struct Location {
    id: BufferId,
    range: Range<usize>,
}

impl Location {
    fn read<H>(
        &self,
        buffers: &Buffers<H>,
        element: ElementType,
    ) -> Result<Numeric, Fault<H::Error>>
    where
        H: BufferHost,
    {
        let raw = buffers
            .get(self.id)?
            .1
            .get(self.range.clone())
            .ok_or(Fault::Capacity)?;
        element.get(raw, ORDER).map_err(|_| Fault::InvalidState)
    }

    fn destination<H>(self, buffers: &mut Buffers<H>) -> Result<&mut [u8], Fault<H::Error>>
    where
        H: BufferHost,
    {
        buffers
            .get_mut(self.id)?
            .1
            .get_mut(self.range)
            .ok_or(Fault::Capacity)
    }
}

/// All typed arrays in this agent use little-endian order.
fn publish(destination: &mut [u8], bits: u64) {
    for (out, byte) in destination.iter_mut().zip(bits.to_le_bytes()) {
        *out = byte;
    }
}
