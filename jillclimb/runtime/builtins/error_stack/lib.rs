//! Stage 3 Error Stack Accessor with a fully redacted stack trace.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::Value;

pub use jillclimb_prototype_setter::Resume;

const TYPE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

pub enum Accessor {
    Get,
    Set,
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    accessor: Accessor,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let Value::Object(object) = call.receiver else {
        return Ok(TYPE);
    };
    match accessor {
        Accessor::Get => {
            // Expose no frames or source locations. Never consult guest
            // properties such as name and message to format the trace.
            let trace = if heap.kind(object)? == ObjectKind::Error {
                Value::String(pin!(jillclimb_coerce::ascii_string(host, budget, heap, b"")).await?)
            } else {
                Value::Undefined
            };
            Ok(CallStep::Complete(BuiltinStep::Return(trace)))
        }
        Accessor::Set => {
            let Value::String(text) = call.arg(0) else {
                return Ok(TYPE);
            };
            pin!(jillclimb_prototype_setter::begin(
                host,
                budget,
                heap,
                jillclimb_prototype_setter::Setter::ErrorStack(text),
                call.receiver
            ))
            .await
        }
    }
}
