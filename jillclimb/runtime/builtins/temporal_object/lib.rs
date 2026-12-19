//! Realm-local Temporal brands, creation and identifier resolution.

#![no_std]

use core::fmt::{self, Write};
use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_duration::Duration;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{
    Builtin, InstantMethod, Intrinsic, PlainDateMethod, PlainDateTimeMethod, PlainMonthDayMethod,
    PlainTimeMethod, PlainYearMonthMethod, ZonedDateTimeMethod,
};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_temporal::{Calendar, Disambiguation, Overflow, Slots, Temporal, Zone};
use jillclimb_value::{ObjectId, Value};

/// The original heap and integer stores of the executing realm.
pub struct Context<'a, H>
where
    H: HeapHost + BigIntHost,
{
    pub host: &'a H,
    pub budget: &'a mut Budget,
    pub heap: &'a mut Heap<H>,
    pub integers: &'a mut BigInts<H>,
}

impl<H> Context<'_, H>
where
    H: HeapHost + BigIntHost,
{
    pub fn instance(&self, value: Value) -> Result<Option<Instance>, Fault<H::Error>> {
        if let Value::Object(id) = value {
            let kind = self.heap.kind(id)?;
            if let ObjectKind::Temporal(data) = kind {
                return Ok(Some(Instance::Value(data)));
            }
            if let ObjectKind::Duration(_) = kind {
                return Ok(Some(Instance::Duration(self.heap.duration(id)?)));
            }
        }
        Ok(None)
    }

    pub async fn create(
        &mut self,
        instance: Instance,
        prototype: Option<ObjectId>,
    ) -> Result<Value, Fault<H::Error>> {
        let prototype = match prototype {
            Some(id) => {
                self.heap.kind(id)?;
                id
            }
            None => self.heap.intrinsic(instance.class().prototype())?,
        };
        let count = if matches!(instance, Instance::Duration(_)) {
            2
        } else {
            1
        };
        pin!(self.heap.reserve(self.host, self.budget, count, 0)).await?;
        let id = match instance {
            Instance::Duration(duration) => {
                self.heap
                    .create_duration(self.host, self.budget, duration, Some(prototype))?
            }
            Instance::Value(value) => self.heap.create_object(
                self.host,
                self.budget,
                ObjectKind::Temporal(value),
                Some(prototype),
            )?,
        };
        Ok(Value::Object(id))
    }

    pub async fn text(&mut self, units: &[u16]) -> Result<Value, Fault<H::Error>> {
        pin!(self.heap.reserve(self.host, self.budget, 1, units.len())).await?;
        Ok(Value::String(self.heap.intern(
            self.host,
            self.budget,
            units,
        )?))
    }

    pub async fn name(&mut self, text: &'static str) -> Result<Value, Fault<H::Error>> {
        pin!(self.heap.reserve(self.host, self.budget, 1, text.len())).await?;
        Ok(Value::String(self.heap.intern_str(
            self.host,
            self.budget,
            text,
        )?))
    }

    /// Month codes and clock offsets fit the widest offset spelling.
    pub async fn label(&mut self, label: impl fmt::Display) -> Result<Value, Fault<H::Error>> {
        let mut scratch = [0; "+23:59:59.999999999".len()];
        let mut out = jillclimb_utf16::Writer::new(&mut scratch);
        write!(out, "{label}").map_err(|_| Fault::InvalidState)?;
        let remaining = out.remaining();
        let count = scratch
            .len()
            .checked_sub(remaining)
            .ok_or(Fault::InvalidState)?;
        let units = scratch.get(..count).ok_or(Fault::InvalidState)?;
        pin!(self.text(units)).await
    }

    /// Both integer conversions require a finite Number. The origin of an
    /// undefined primitive matters: apply optional defaults before coercion.
    pub fn integer(&mut self, value: Value, conversion: Integer) -> Result<f64, Error<H::Error>> {
        let number = jillclimb_coerce::to_number(self.host, self.budget, self.heap, value)?
            .ok_or(ErrorKind::Type)?;
        if !number.is_finite() {
            return Err(ErrorKind::Range.into());
        }
        let integral = jillclimb_math::trunc(number);
        if conversion == Integer::Exact && number.to_bits() != integral.to_bits() {
            return Err(ErrorKind::Range.into());
        }
        Ok(integral)
    }

    /// Match a required string option after observable conversion.
    pub fn keyword<T>(&self, value: Value, allowed: &[(&str, T)]) -> Result<T, Error<H::Error>>
    where
        T: Copy,
    {
        if let Value::String(id) = value {
            let text = self.heap.string(id)?;
            for &(name, result) in allowed {
                if text.iter().copied().eq(name.encode_utf16()) {
                    return Ok(result);
                }
            }
        }
        Err(ErrorKind::Range.into())
    }

    pub fn disambiguation(&self, value: Value) -> Result<Disambiguation, Error<H::Error>> {
        if matches!(value, Value::Undefined) {
            return Ok(Disambiguation::Compatible);
        }
        self.keyword(
            value,
            &[
                ("compatible", Disambiguation::Compatible),
                ("earlier", Disambiguation::Earlier),
                ("later", Disambiguation::Later),
                ("reject", Disambiguation::Reject),
            ],
        )
    }

    pub fn overflow(&self, value: Value) -> Result<Overflow, Error<H::Error>> {
        if matches!(value, Value::Undefined) {
            return Ok(Overflow::Constrain);
        }
        self.keyword(
            value,
            &[
                ("constrain", Overflow::Constrain),
                ("reject", Overflow::Reject),
            ],
        )
    }

    pub fn calendar(
        &mut self,
        value: Value,
        mode: Identifier,
    ) -> Result<Calendar, Error<H::Error>> {
        if mode == Identifier::Like
            && let Some(Instance::Value(t)) = self.instance(value)?
            && let Some(c) = t.slots().calendar()
        {
            return Ok(c);
        }
        let Value::String(id) = value else {
            return Err(ErrorKind::Type.into());
        };
        let mut units = self.heap.string(id)?;
        if mode == Identifier::Like {
            units = jillclimb_temporal_parse::calendar(units, |n| {
                self.budget.charge(self.host, Resource::Fuel, n)
            })?
            .ok_or(ErrorKind::Range)?;
        }
        Calendar::parse(units).ok_or(Error::Guest(ErrorKind::Range))
    }

    pub fn zone(&mut self, value: Value, mode: Identifier) -> Result<Zone, Error<H::Error>> {
        if mode == Identifier::Like
            && let Some(Instance::Value(t)) = self.instance(value)?
            && let Slots::ZonedDateTime(_, zone, _) = t.slots()
        {
            return Ok(zone);
        }
        let Value::String(id) = value else {
            return Err(ErrorKind::Type.into());
        };
        let mut units = self.heap.string(id)?;
        if mode == Identifier::Like {
            units = jillclimb_temporal_parse::time_zone(units, |n| {
                self.budget.charge(self.host, Resource::Fuel, n)
            })?
            .ok_or(ErrorKind::Range)?;
        }
        Zone::parse(units).ok_or(Error::Guest(ErrorKind::Range))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Instance {
    Value(Temporal),
    Duration(Duration),
}

impl Instance {
    pub fn new(slots: Slots) -> Result<Self, ErrorKind> {
        Ok(Self::Value(Temporal::new(slots).ok_or(ErrorKind::Range)?))
    }

    pub const fn class(self) -> Class {
        match self {
            Self::Duration(_) => Class::Duration,
            Self::Value(value) => match value.slots() {
                Slots::Instant(_) => Class::Instant,
                Slots::PlainDate(..) => Class::PlainDate,
                Slots::PlainTime(_) => Class::PlainTime,
                Slots::PlainDateTime(..) => Class::PlainDateTime,
                Slots::ZonedDateTime(..) => Class::ZonedDateTime,
                Slots::PlainYearMonth(..) => Class::PlainYearMonth,
                Slots::PlainMonthDay(..) => Class::PlainMonthDay,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Class {
    Instant,
    PlainDate,
    PlainTime,
    PlainDateTime,
    ZonedDateTime,
    Duration,
    PlainYearMonth,
    PlainMonthDay,
}

impl Class {
    /// These locale methods use the same option reader as `Intl.DateTimeFormat`.
    pub const fn date_locale(builtin: Builtin) -> Option<Self> {
        if matches!(
            builtin,
            Builtin::Instant(InstantMethod::ToLocaleString)
                | Builtin::PlainDate(PlainDateMethod::ToLocaleString)
                | Builtin::PlainTime(PlainTimeMethod::ToLocaleString)
                | Builtin::PlainDateTime(PlainDateTimeMethod::ToLocaleString)
                | Builtin::ZonedDateTime(ZonedDateTimeMethod::ToLocaleString)
                | Builtin::PlainYearMonth(PlainYearMonthMethod::ToLocaleString)
                | Builtin::PlainMonthDay(PlainMonthDayMethod::ToLocaleString)
        ) {
            Self::of(builtin)
        } else {
            None
        }
    }

    pub const fn of(builtin: Builtin) -> Option<Self> {
        if let Builtin::Instant(_) = builtin {
            return Some(Self::Instant);
        }
        if let Builtin::PlainDate(_) = builtin {
            return Some(Self::PlainDate);
        }
        if let Builtin::PlainTime(_) = builtin {
            return Some(Self::PlainTime);
        }
        if let Builtin::PlainDateTime(_) = builtin {
            return Some(Self::PlainDateTime);
        }
        if let Builtin::ZonedDateTime(_) = builtin {
            return Some(Self::ZonedDateTime);
        }
        if let Builtin::Duration(_) = builtin {
            return Some(Self::Duration);
        }
        if let Builtin::PlainYearMonth(_) = builtin {
            return Some(Self::PlainYearMonth);
        }
        if let Builtin::PlainMonthDay(_) = builtin {
            return Some(Self::PlainMonthDay);
        }
        None
    }

    pub const fn prototype(self) -> Intrinsic {
        match self {
            Self::Instant => Intrinsic::InstantPrototype,
            Self::PlainDate => Intrinsic::PlainDatePrototype,
            Self::PlainTime => Intrinsic::PlainTimePrototype,
            Self::PlainDateTime => Intrinsic::PlainDateTimePrototype,
            Self::ZonedDateTime => Intrinsic::ZonedDateTimePrototype,
            Self::Duration => Intrinsic::DurationPrototype,
            Self::PlainYearMonth => Intrinsic::PlainYearMonthPrototype,
            Self::PlainMonthDay => Intrinsic::PlainMonthDayPrototype,
        }
    }
}

/// A positional operand retained across guest calls. Keep the complete
/// value until the operation reaches its observable conversion.
#[derive(Clone, Copy, Debug)]
pub struct Operand(Packed);

impl Operand {
    pub const fn new(value: Value) -> Self {
        Self(match value {
            Value::Undefined => Packed::Undefined,
            Value::Null => Packed::Null,
            Value::Boolean(v) => Packed::Boolean(v),
            Value::Number(v) => Packed::Number(Unaligned(v)),
            Value::Object(v) => Packed::Object(Unaligned(v)),
            Value::String(v) => Packed::String(Unaligned(v)),
            Value::Symbol(v) => Packed::Symbol(Unaligned(v)),
            Value::BigInt(v) => Packed::BigInt(Unaligned(v)),
        })
    }

    pub const fn get(self) -> Value {
        match self.0 {
            Packed::Undefined => Value::Undefined,
            Packed::Null => Value::Null,
            Packed::Boolean(v) => Value::Boolean(v),
            Packed::Number(v) => Value::Number(v.0),
            Packed::Object(v) => Value::Object(v.0),
            Packed::String(v) => Value::String(v.0),
            Packed::Symbol(v) => Value::Symbol(v.0),
            Packed::BigInt(v) => Value::BigInt(v.0),
        }
    }

    pub const fn number(self) -> Option<f64> {
        if let Packed::Number(v) = self.0 {
            Some(v.0)
        } else {
            None
        }
    }
}

// Keep the typed ID or number inline, with one byte of tag per field.
// Copy the payload out by value, never borrow the unaligned member.
#[repr(C, packed)]
#[derive(Clone, Copy, Debug)]
struct Unaligned<T: Copy>(T);

#[derive(Clone, Copy, Debug)]
enum Packed {
    Undefined,
    Null,
    Boolean(bool),
    Number(Unaligned<f64>),
    Object(Unaligned<ObjectId>),
    String(Unaligned<jillclimb_value::StringId>),
    Symbol(Unaligned<jillclimb_value::SymbolId>),
    BigInt(Unaligned<jillclimb_value::BigIntId>),
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Integer {
    Exact,
    Truncated,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Identifier {
    /// A constructor accepts only a bare string identifier.
    Bare,
    /// An ISO string or a Temporal object with the required internal slot.
    Like,
}

#[derive(Debug)]
pub enum Error<E> {
    Guest(ErrorKind),
    Fault(Fault<E>),
}

impl<E> Error<E> {
    pub fn finish<R>(self) -> Result<CallStep<R>, Fault<E>>
    where
        R: Copy,
    {
        match self {
            Self::Guest(kind) => Ok(CallStep::Complete(BuiltinStep::Error(kind))),
            Self::Fault(fault) => Err(fault),
        }
    }
}

impl<E> From<ErrorKind> for Error<E> {
    fn from(kind: ErrorKind) -> Self {
        Self::Guest(kind)
    }
}

impl<E> From<Fault<E>> for Error<E> {
    fn from(fault: Fault<E>) -> Self {
        Self::Fault(fault)
    }
}

impl<E> fmt::Display for Error<E>
where
    E: fmt::Display,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Guest(kind) => kind.fmt(f),
            Self::Fault(fault) => fault.fmt(f),
        }
    }
}

impl<E> core::error::Error for Error<E>
where
    E: core::error::Error + 'static,
{
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        Some(match self {
            Self::Guest(kind) => kind,
            Self::Fault(fault) => fault,
        })
    }
}

/// An omitted options object has no inherited properties.
pub const fn options(value: Value) -> Result<Option<ObjectId>, ErrorKind> {
    match value {
        Value::Undefined => Ok(None),
        Value::Object(id) => Ok(Some(id)),
        Value::Null
        | Value::Boolean(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Symbol(_)
        | Value::BigInt(_) => Err(ErrorKind::Type),
    }
}
