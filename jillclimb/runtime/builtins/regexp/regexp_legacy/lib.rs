//! Receiver checks and input conversion for the legacy `RegExp` static accessors.

#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_intrinsic::{Intrinsic, RegExpLegacyMethod};
use jillclimb_policy::{Budget, Fault};
use jillclimb_regexp_history::Field;
use jillclimb_regexp_steps::Op;
use jillclimb_value::{RealmId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Only a setter that passed the constructor check can suspend an assignment.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<(RealmId, jillclimb_regexp_steps::Resume)>);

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
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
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
        RegExpLegacyMethod::Capture1 => Field::Capture1,
        RegExpLegacyMethod::Capture2 => Field::Capture2,
        RegExpLegacyMethod::Capture3 => Field::Capture3,
        RegExpLegacyMethod::Capture4 => Field::Capture4,
        RegExpLegacyMethod::Capture5 => Field::Capture5,
        RegExpLegacyMethod::Capture6 => Field::Capture6,
        RegExpLegacyMethod::Capture7 => Field::Capture7,
        RegExpLegacyMethod::Capture8 => Field::Capture8,
        RegExpLegacyMethod::Capture9 => Field::Capture9,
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
    heap.check_payer(budget)?;
    let (realm, state) = state.0.enter(heap)?;
    if heap.realm() != realm {
        return Err(Fault::InvalidState);
    }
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
    step: CallStep<jillclimb_regexp_steps::Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        let realm = heap.realm();
        return jillclimb_regexp_steps::suspend(heap, step, Resume, |state| (realm, state));
    };
    pin!(jillclimb_regexp_history::set_input(
        host, budget, heap, value
    ))
    .await?;
    Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)))
}
