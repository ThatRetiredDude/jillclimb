//! Resumable `AggregateError` construction on a metered native frame.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, WorkStep};
use jillclimb_error_builtin::Preparation;
use jillclimb_error_object::Aggregate;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_iterator_list::Progress;
use jillclimb_iterator_record::Record;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::Value;

/// The frame retains the original arguments and any values collected so far.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Options(jillclimb_error_builtin::Resume),
    List(Aggregate, jillclimb_iterator_list::Resume),
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(options(host, budget, heap, call, None)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    match resume.0 {
        Next::Options(next) => {
            if !registers.is_empty() {
                return Err(Fault::InvalidState);
            }
            let value = match result {
                Ok(value) => value,
                Err(error) => {
                    return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(error))));
                }
            };
            pin!(options(host, budget, heap, call, Some((next, value)))).await
        }
        Next::List(input, next) => {
            let list = next.resume(host, budget, heap, registers, result)?;
            match list {
                Progress::Step(step) => Ok(step.map_resume(|next| Resume(Next::List(input, next)))),
                Progress::Done => {
                    let object = pin!(input.create(host, budget, heap, registers)).await?;
                    let value = Value::Object(object);
                    Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
                        value,
                    ))))
                }
            }
        }
    }
}

async fn options<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    previous: Option<(jillclimb_error_builtin::Resume, Value)>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let result = pin!(jillclimb_error_builtin::prepare_aggregate(
        host, budget, heap, call, previous
    ))
    .await?;
    match result {
        Preparation::Step(step) => Ok(WorkStep::Run(
            step.map_resume(|next| Resume(Next::Options(next))),
        )),
        Preparation::Collect(input) => {
            let first = pin!(Record::open(host, budget, heap, call.arg(0))).await?;
            let Progress::Step(step) = jillclimb_iterator_list::begin(host, budget, heap, first)?
            else {
                return Err(Fault::InvalidState);
            };
            Ok(step.map_resume(|next| Resume(Next::List(input, next))))
        }
    }
}
