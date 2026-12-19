//! `%AsyncIteratorPrototype%[Symbol.asyncDispose]`. A native await gives
//! the disposal promise one reaction that ignores the fulfillment value
//! and propagates the rejection. Settlement runs in the disposer's realm.
#![no_std]

use core::pin::pin;

use jillclimb_async_step::AsyncStep;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind, Request};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::IteratorField;
use jillclimb_policy::{Budget, Fault};
use jillclimb_promise_objects::{DisposalOutput, finish_disposal};
use jillclimb_value::Value;

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    output: DisposalOutput,
    stage: Stage,
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Lookup(Value),
    Return,
}

pub async fn invoke<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    request: Request<'_, Resume>,
) -> Result<AsyncStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let (mut state, result) = match request {
        Request::Resume(state, result) => {
            state.output.check(heap, budget)?;
            let (Ok(value) | Err(value)) = result;
            heap.check_value(value)?;
            (state, result)
        }
        Request::Begin(call) => {
            if call.new_target.is_some() {
                return Ok(AsyncStep::Run(CallStep::Complete(BuiltinStep::Error(
                    ErrorKind::Type,
                ))));
            }
            let receiver = call.receiver;
            let output = pin!(DisposalOutput::new(host, budget, heap)).await?;
            let state = Resume {
                output,
                stage: Stage::Lookup(receiver),
            };
            let read = pin!(jillclimb_proxy_trap::read_named_v(
                host,
                budget,
                heap,
                receiver,
                IteratorField::Return.units()
            ))
            .await?;
            let result = match read {
                CallStep::Complete(BuiltinStep::Return(method)) => Ok(method),
                CallStep::Complete(BuiltinStep::Throw(reason)) => Err(reason),
                CallStep::Complete(BuiltinStep::Error(kind)) => {
                    Err(pin!(jillclimb_bootstrap::guest_error(host, budget, heap, kind)).await?)
                }
                CallStep::Call { .. } | CallStep::Forward { .. } => {
                    return Ok(AsyncStep::Run(read.map_resume(|()| state)));
                }
            };
            (state, result)
        }
    };
    let outcome = match (state.stage, result) {
        (_, Err(reason)) => Err(reason),
        (Stage::Lookup(_), Ok(Value::Undefined | Value::Null)) => Ok(()),
        (Stage::Lookup(receiver), Ok(value)) => {
            if let Value::Object(callee) = value
                && heap.kind(callee)?.is_callable()
            {
                state.stage = Stage::Return;
                return Ok(AsyncStep::Run(CallStep::Call {
                    callee,
                    receiver,
                    args: Arguments::None,
                    resume: state,
                }));
            }
            Err(pin!(jillclimb_bootstrap::guest_error(
                host,
                budget,
                heap,
                ErrorKind::Type
            ))
            .await?)
        }
        (Stage::Return, Ok(value)) => {
            return Ok(AsyncStep::AwaitDisposal(value, state.output));
        }
    };
    finish_disposal(host, budget, heap, state.output, outcome)?;
    let result = BuiltinStep::Return(Value::Object(state.output.promise()));
    Ok(AsyncStep::Run(CallStep::Complete(result)))
}
