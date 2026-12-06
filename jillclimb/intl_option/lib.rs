//! Ordered ECMA-402 option reads and observable primitive conversions.
//! Callers validate each primitive and apply defaults in specification order.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost};
use object_receiver::Receiver;
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use value::Value;

/// Retain the updated options receiver across all subsequent reads.
/// Absent options act like an empty object with a null prototype.
#[derive(Clone, Copy, Debug)]
pub struct Options(Option<Receiver>);

impl Options {
    /// `GetOptionsObject`. An invalid input requires a guest `TypeError`.
    pub const fn strict(value: Value) -> Option<Self> {
        if matches!(value, Value::Undefined | Value::Object(_)) {
            Some(Self(Receiver::new(value)))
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
            Some(Self(Receiver::new(value)))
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
        budget.charge(host, Resource::Fuel, 1)?;
        let Some(target) = &mut self.0 else {
            return Ok(Step::Ready(None));
        };
        let found = pin!(target.lookup(host, budget, heap, name)).await?;
        match found {
            None | Some(Get::Value(Value::Undefined)) => Ok(Step::Ready(None)),
            Some(Get::Value(value)) => pin!(convert(host, budget, heap, value, kind)).await,
            Some(Get::Getter(callee)) => Ok(Step::Invoke(CallStep::Call {
                callee,
                receiver: target.value(),
                args: Arguments::None,
                resume: Resume(Next::Getter(kind)),
            })),
        }
    }
}

/// Conversion to perform before the caller processes this field.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// Transfer the value unchanged for boolean or deferred conversions.
    Raw,
    /// Prepare a primitive suitable for `coerce::Text`.
    String,
    /// Prepare a primitive suitable for `coerce::to_number`.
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

impl Step {
    fn converted(step: CallStep<Resume>, kind: Kind) -> Self {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Self::Invoke(step);
        };
        if matches!(value, Value::Symbol(_))
            || (kind == Kind::Number && matches!(value, Value::BigInt(_)))
        {
            return Self::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
        }
        Self::Ready(Some(value))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Getter(Kind),
    String(text_primitive::Resume),
    Number(primitive::Resume),
}

/// Convert a supplied value, including an explicit undefined value.
/// Delayed conversions can use this after an earlier raw read.
pub async fn convert<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    kind: Kind,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    heap.check_value(value)?;
    let step = match kind {
        Kind::Raw => return Ok(Step::Ready(Some(value))),
        Kind::String => pin!(text_primitive::begin(host, budget, heap, value))
            .await?
            .map_resume(|next| Resume(Next::String(next))),
        Kind::Number => pin!(primitive::begin(host, budget, heap, value, Hint::Number))
            .await?
            .map_resume(|next| Resume(Next::Number(next))),
    };
    Ok(Step::converted(step, kind))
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
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => {
            heap.check_value(thrown)?;
            return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Throw(thrown))));
        }
    };
    heap.check_value(value)?;
    match next.0 {
        Next::Getter(kind) => {
            if matches!(value, Value::Undefined) {
                return Ok(Step::Ready(None));
            }
            pin!(convert(host, budget, heap, value, kind)).await
        }
        Next::String(next) => {
            let step = pin!(text_primitive::resume(host, budget, heap, next, Ok(value))).await?;
            Ok(Step::converted(
                step.map_resume(|next| Resume(Next::String(next))),
                Kind::String,
            ))
        }
        Next::Number(next) => {
            let step = pin!(primitive::resume(host, budget, heap, next, Ok(value))).await?;
            Ok(Step::converted(
                step.map_resume(|next| Resume(Next::Number(next))),
                Kind::Number,
            ))
        }
    }
}
