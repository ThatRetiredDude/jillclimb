//! Stage 3 Error Stack Accessor with a fully redacted stack trace.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{Builtin, ErrorMethod};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::Value;

pub use jillclimb_prototype_setter::Resume;

const TYPE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ErrorMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let Value::Object(object) = call.receiver else {
        return Ok(TYPE);
    };
    if method == ErrorMethod::GetStack {
        // Expose no frames or source locations. Never consult guest
        // properties such as name and message to format the trace.
        let trace = if heap.kind(object)? == ObjectKind::Error {
            Value::String(pin!(jillclimb_coerce::ascii_string(host, budget, heap, b"")).await?)
        } else {
            Value::Undefined
        };
        return Ok(CallStep::Complete(BuiltinStep::Return(trace)));
    }
    if method != ErrorMethod::SetStack {
        return Err(Fault::InvalidState);
    }
    if !matches!(call.arg(0), Value::String(_)) {
        return Ok(TYPE);
    }
    pin!(jillclimb_prototype_setter::begin(
        host,
        budget,
        heap,
        Builtin::Error(method),
        call
    ))
    .await
}
