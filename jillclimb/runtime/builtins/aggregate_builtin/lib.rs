//! Resumable `AggregateError` construction on a metered native frame.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, WorkStep};
use jillclimb_error_builtin::{AggregateInput, Collection, Preparation};
use jillclimb_error_object::Aggregate;
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_iterator_list::Progress;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::Value;

/// The frame retains the original arguments and any values collected so far.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Options(jillclimb_error_builtin::Resume<Collection>),
    List(PendingGetter<Aggregate>, jillclimb_iterator_list::Resume),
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
    pin!(options(host, budget, heap, AggregateInput::Start(call))).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    match resume.0 {
        Next::Options(next) => {
            if !registers.is_empty() {
                return Err(Fault::InvalidState);
            }
            pin!(options(
                host,
                budget,
                heap,
                AggregateInput::Reply(next, result)
            ))
            .await
        }
        Next::List(pending, next) => {
            let input = pending.enter(heap)?;
            budget.check(host)?;
            let list = next.resume(host, budget, heap, registers, result)?;
            match list {
                Progress::Step(step) => {
                    Ok(step.map_resume(|next| Resume(Next::List(pending, next))))
                }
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
    input: AggregateInput<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let result = pin!(jillclimb_error_builtin::prepare_aggregate(
        host, budget, heap, input
    ))
    .await?;
    match result {
        Preparation::Step(step) => Ok(WorkStep::Run(
            step.map_resume(|next| Resume(Next::Options(next))),
        )),
        Preparation::Collect(collection, input) => {
            let pending = heap.suspend_getter(input)?;
            let step = pin!(jillclimb_iterator_list::Elements::All.open(
                host,
                budget,
                heap,
                collection.iterable()
            ))
            .await?;
            Ok(step.map_resume(|next| Resume(Next::List(pending, next))))
        }
    }
}
