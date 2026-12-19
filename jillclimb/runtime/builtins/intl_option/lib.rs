//! Ordered ECMA-402 option reads and observable primitive conversions.
//! Callers validate each primitive and apply defaults in specification order.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_value::{BigIntId, ObjectId, StringId, SymbolId, Value};

/// Retain the updated options receiver across all subsequent reads.
/// Absent options act like an empty object with a null prototype.
#[derive(Clone, Copy, Debug)]
pub struct Options(Target);

impl Options {
    /// `GetOptionsObject`. An invalid input requires a guest `TypeError`.
    pub const fn strict(value: Value) -> Option<Self> {
        if matches!(value, Value::Undefined | Value::Object(_)) {
            Some(Self(Target::Input(value)))
        } else {
            None
        }
    }

    /// `CoerceOptionsToObject`. A primitive wrapper is retained only when
    /// a getter can observe its identity.
    pub const fn coerce(value: Value) -> Option<Self> {
        if matches!(value, Value::Null) {
            None
        } else {
            Some(Self(Target::Input(value)))
        }
    }

    /// Get one option including inherited and virtual properties.
    pub async fn read<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        name: &[u16],
        kind: Kind,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        let receiver = match self.0 {
            Target::Input(value) => value,
            Target::Retained(id) => match id.enter(heap)? {
                Reference::Object(id) => Value::Object(id),
                Reference::String(id) => Value::String(id),
                Reference::Symbol(id) => Value::Symbol(id),
                Reference::BigInt(id) => Value::BigInt(id),
            },
        };
        pin!(budget.charge_fuel(host, 1)).await?;
        let Some(mut target) = Receiver::new(receiver) else {
            return Ok(Step::Ready(None));
        };
        let step = pin!(target.get(host, budget, heap, name)).await?;
        let reference = match target.value() {
            Value::Object(id) => Some(Reference::Object(id)),
            Value::String(id) => Some(Reference::String(id)),
            Value::Symbol(id) => Some(Reference::Symbol(id)),
            Value::BigInt(id) => Some(Reference::BigInt(id)),
            Value::Undefined | Value::Null | Value::Boolean(_) | Value::Number(_) => None,
        };
        if let Some(id) = reference {
            self.0 = Target::Retained(heap.suspend_getter(id)?);
        }
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            let next = Resume(Next::Getter(heap.suspend_getter(kind)?));
            return Ok(Step::Invoke(step.map_resume(|()| next)));
        };
        if matches!(value, Value::Undefined) {
            return Ok(Step::Ready(None));
        }
        Ok(pin!(convert(host, budget, heap, value, kind)).await?.into())
    }
}

// Seal heap-relative IDs even before boxing. Each variant retains only its own ID.
#[derive(Clone, Copy, Debug)]
enum Target {
    Input(Value),
    Retained(PendingGetter<Reference>),
}

#[derive(Clone, Copy, Debug)]
enum Reference {
    Object(ObjectId),
    String(StringId),
    Symbol(SymbolId),
    BigInt(BigIntId),
}

/// Conversion to perform before the caller processes this field.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// Transfer the value unchanged for boolean or deferred conversions.
    Raw,
    /// Prepare a primitive suitable for `jillclimb_coerce::Text`.
    String,
    /// Prepare a primitive suitable for `jillclimb_coerce::to_number`.
    Number,
}

#[derive(Clone, Copy, Debug)]
pub enum Step {
    /// Only a missing property or one returning undefined gives `None`.
    /// Conversion of a supplied object may give `Some(Value::Undefined)`.
    Ready(Option<Value>),
    /// A guest call, throw or exception.
    Invoke(CallStep<Resume>),
}

/// Delayed option coercions always supply a value on success.
impl From<CallStep<Conversion>> for Step {
    fn from(step: CallStep<Conversion>) -> Self {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Self::Invoke(step.map_resume(|next| Resume(Next::Convert(next))));
        };
        Self::Ready(Some(value))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

impl Resume {
    /// Admit a reply before the enclosing operation handles a guest throw.
    pub fn check_heap<H>(self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.0 {
            Next::Getter(next) => next.enter(heap).map(|_| ()),
            Next::Convert(next) => next.check_heap(heap),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Getter(PendingGetter<Kind>),
    Convert(Conversion),
}

/// A supplied value may suspend while converting, but cannot resume a
/// property read or yield an absent option.
/// Checked by `//tests/suites/intl_option:intl_clients`.
#[derive(Clone, Copy, Debug)]
pub struct Conversion(Primitive);

impl Conversion {
    /// Check the saved conversion even when the caller propagates a throw.
    pub fn check_heap<H>(self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.0 {
            Primitive::String(next) => next.check_heap(heap),
            Primitive::Number(next) => next.check_heap(heap),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Primitive {
    String(jillclimb_text_primitive::Resume),
    Number(jillclimb_primitive::Resume),
}

/// Convert a supplied value, including an explicit undefined value.
/// Delayed conversions can use this after an earlier raw read.
pub async fn convert<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    kind: Kind,
) -> Result<CallStep<Conversion>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    pin!(budget.charge_fuel(host, 1)).await?;
    heap.check_value(value)?;
    let step = match kind {
        Kind::Raw => return Ok(CallStep::Complete(BuiltinStep::Return(value))),
        Kind::String => pin!(jillclimb_text_primitive::begin(host, budget, heap, value))
            .await?
            .map_resume(Primitive::String),
        Kind::Number => pin!(jillclimb_primitive::begin(
            host,
            budget,
            heap,
            value,
            Hint::Number
        ))
        .await?
        .map_resume(Primitive::Number),
    };
    Ok(converted(step, kind))
}

/// Resume a guest getter or conversion. Terminal faults remain outside
/// the guest result and never become option values.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let kind = match next.0 {
        Next::Getter(kind) => kind.enter(heap)?,
        Next::Convert(next) => {
            return Ok(pin!(resume_conversion(host, budget, heap, next, result))
                .await?
                .into());
        }
    };
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => {
            heap.check_value(thrown)?;
            return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Throw(thrown))));
        }
    };
    heap.check_value(value)?;
    if matches!(value, Value::Undefined) {
        return Ok(Step::Ready(None));
    }
    Ok(pin!(convert(host, budget, heap, value, kind)).await?.into())
}

/// Resume conversion of a supplied value, including explicit undefined.
pub async fn resume_conversion<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Conversion,
    result: Result<Value, Value>,
) -> Result<CallStep<Conversion>, Fault<H::Error>>
where
    H: HeapHost,
{
    next.check_heap(heap)?;
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => {
            heap.check_value(thrown)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(thrown)));
        }
    };
    heap.check_value(value)?;
    match next.0 {
        Primitive::String(next) => {
            let step = pin!(jillclimb_text_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            Ok(converted(step.map_resume(Primitive::String), Kind::String))
        }
        Primitive::Number(next) => {
            let step = pin!(jillclimb_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            Ok(converted(step.map_resume(Primitive::Number), Kind::Number))
        }
    }
}

fn converted(step: CallStep<Primitive>, kind: Kind) -> CallStep<Conversion> {
    if let CallStep::Complete(BuiltinStep::Return(value)) = step
        && (matches!(value, Value::Symbol(_))
            || (kind == Kind::Number && matches!(value, Value::BigInt(_))))
    {
        return CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));
    }
    step.map_resume(Conversion)
}
