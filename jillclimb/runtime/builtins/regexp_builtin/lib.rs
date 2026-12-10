//! Native `RegExp` operations on realm-owned objects and strings.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::{RegExpLegacyMethod, RegExpMethod};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_value::Value;

pub use jillclimb_regexp_exec::{MatchAccess, MatchFrame, MatchHost, RegExpAccess};
pub use jillclimb_regexp_instance::create;

/// The VM retains the selected continuation on its guest frame stack.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Instance(jillclimb_regexp_instance::Resume),
    Exec(jillclimb_regexp_exec::Resume),
    Get(jillclimb_regexp_get::Resume),
    SetInput(jillclimb_regexp_legacy::Resume),
}

/// Single-step entry point for direct callers without a guest call stack.
pub async fn dispatch<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    jillclimb_regexp_get::immediate(pin!(begin(host, budget, heap, method, call)).await?)
}

/// The VM routes symbol protocols that need a variable number of private
/// registers through its work handler. Direct callers can run inert protocols.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
    let mut output = Err(Fault::InvalidState);
    let done = match method {
        RegExpMethod::Constructor | RegExpMethod::Compile => {
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_regexp_instance::begin(
                    host, budget, heap, method, call
                )),
                |state| Resume(Next::Instance(state)),
                &mut output
            ))
            .await;
            return output;
        }
        RegExpMethod::Exec | RegExpMethod::Test => {
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_regexp_exec::method(
                    host, budget, heap, method, call
                )),
                |state| Resume(Next::Exec(state)),
                &mut output
            ))
            .await;
            return output;
        }
        RegExpMethod::Flags | RegExpMethod::ToString => {
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_regexp_get::begin(
                    host,
                    budget,
                    heap,
                    method,
                    call.receiver
                )),
                |state| Resume(Next::Get(state)),
                &mut output
            ))
            .await;
            return output;
        }
        RegExpMethod::Match
        | RegExpMethod::Search
        | RegExpMethod::MatchAll
        | RegExpMethod::Next => {
            pin!(jillclimb_regexp_symbols::call(
                host, budget, heap, method, call
            ))
            .await?
        }
        RegExpMethod::Replace => {
            pin!(jillclimb_regexp_replace::call(host, budget, heap, call)).await?
        }
        RegExpMethod::Split => pin!(jillclimb_regexp_split::call(host, budget, heap, call)).await?,
        RegExpMethod::Escape => {
            pin!(jillclimb_regexp_get::escape(
                host,
                budget,
                heap,
                call.arg(0)
            ))
            .await?
        }
        RegExpMethod::Species => BuiltinStep::Return(call.receiver),
        RegExpMethod::Source => {
            pin!(jillclimb_regexp_get::source(
                host,
                budget,
                heap,
                call.receiver
            ))
            .await?
        }
        RegExpMethod::HasIndices
        | RegExpMethod::Global
        | RegExpMethod::IgnoreCase
        | RegExpMethod::Multiline
        | RegExpMethod::DotAll
        | RegExpMethod::Unicode
        | RegExpMethod::UnicodeSets
        | RegExpMethod::Sticky => jillclimb_regexp_get::has_flag(heap, call.receiver, method)?,
    };
    Ok(CallStep::Complete(done))
}

/// Static accessors have their own dispatch tokens. Only conversion of
/// a new input can ask the VM to call guest code.
pub async fn legacy<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpLegacyMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(jillclimb_regexp_legacy::begin(
        host, budget, heap, method, call
    ))
    .await?;
    Ok(step.map_resume(|state| Resume(Next::SetInput(state))))
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    let mut output = Err(Fault::InvalidState);
    match resume.0 {
        Next::Instance(state) => {
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_regexp_instance::resume(
                    host, budget, heap, state, result
                )),
                |state| Resume(Next::Instance(state)),
                &mut output
            ))
            .await
        }
        Next::Exec(state) => {
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_regexp_exec::resume(
                    host, budget, heap, state, result
                )),
                |state| Resume(Next::Exec(state)),
                &mut output
            ))
            .await
        }
        Next::SetInput(state) => {
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_regexp_legacy::resume(
                    host, budget, heap, state, result
                )),
                |state| Resume(Next::SetInput(state)),
                &mut output
            ))
            .await
        }

        Next::Get(state) => {
            pin!(jillclimb_call::wrap(
                pin!(jillclimb_regexp_get::resume(
                    host, budget, heap, state, result
                )),
                |state| Resume(Next::Get(state)),
                &mut output
            ))
            .await
        }
    }
    output
}
