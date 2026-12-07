//! Receiver checks and input conversion for the legacy `RegExp` static accessors.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::{Intrinsic, RegExpLegacyMethod};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_regexp_history::Field;
use jillclimb_regexp_steps::Op;
use jillclimb_value::Value;

pub use jillclimb_regexp_steps::Resume;

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// All aliases use the same private slots. Check the original constructor
/// before touching history or invoking any guest conversion.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpLegacyMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let constructor = heap.intrinsic(Intrinsic::RegExp)?;
    if !call.receiver.same_value(Value::Object(constructor)) {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
    let field = match method {
        RegExpLegacyMethod::SetInput | RegExpLegacyMethod::SetInputAlias => {
            let step = pin!(jillclimb_regexp_steps::begin(
                host,
                budget,
                heap,
                Op::Text(call.arg(0))
            ))
            .await?;
            return pin!(assign(host, budget, heap, step)).await;
        }
        RegExpLegacyMethod::Input | RegExpLegacyMethod::InputAlias => Field::Input,
        RegExpLegacyMethod::LastMatch | RegExpLegacyMethod::LastMatchAlias => Field::LastMatch,
        RegExpLegacyMethod::LastParen | RegExpLegacyMethod::LastParenAlias => Field::LastParen,
        RegExpLegacyMethod::LeftContext | RegExpLegacyMethod::LeftContextAlias => {
            Field::LeftContext
        }
        RegExpLegacyMethod::RightContext | RegExpLegacyMethod::RightContextAlias => {
            Field::RightContext
        }
        RegExpLegacyMethod::Capture1 => Field::Capture(1),
        RegExpLegacyMethod::Capture2 => Field::Capture(2),
        RegExpLegacyMethod::Capture3 => Field::Capture(3),
        RegExpLegacyMethod::Capture4 => Field::Capture(4),
        RegExpLegacyMethod::Capture5 => Field::Capture(5),
        RegExpLegacyMethod::Capture6 => Field::Capture(6),
        RegExpLegacyMethod::Capture7 => Field::Capture(7),
        RegExpLegacyMethod::Capture8 => Field::Capture(8),
        RegExpLegacyMethod::Capture9 => Field::Capture(9),
    };
    let text = pin!(jillclimb_regexp_history::get(host, budget, heap, field)).await?;
    Ok(CallStep::Complete(match text {
        Some(id) => BuiltinStep::Return(Value::String(id)),
        None => TYPE_ERROR,
    }))
}

/// Resume the setter after guest code converts the new input. Nested
/// matches may have replaced history and must keep their other fields.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    state: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(jillclimb_regexp_steps::resume(
        host, budget, heap, state, result
    ))
    .await?;
    pin!(assign(host, budget, heap, step)).await
}

async fn assign<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    step: CallStep<Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(step);
    };
    pin!(jillclimb_regexp_history::set_input(
        host, budget, heap, value
    ))
    .await?;
    Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)))
}
