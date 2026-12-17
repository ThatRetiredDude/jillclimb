//! Dispatch operations that require the realm's buffer store. Guest
//! callbacks and their completions use the VM's ordinary frame stack.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_call::{Call, CallStep};
use jillclimb_clock::ClockHost;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::Builtin;
use jillclimb_policy::{Fault, Host};
use jillclimb_shared_wait::Agent;
use jillclimb_value::Value;
use jillclimb_view_access::Views;

pub use jillclimb_view_reflect::own_query;

macro_rules! invoke {
    ($output:ident, $kind:ident, $handler:expr) => {
        pin!(jillclimb_call::wrap(
            pin!($handler),
            Resume::$kind,
            &mut $output
        ))
        .await
    };
}

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Arguments(jillclimb_typed_arguments::Resume),
    Codec(jillclimb_uint8_builtin::Resume),
    Visit(jillclimb_typed_visit::Resume),
    Slice(jillclimb_typed_slice::Resume),
    Mutation(jillclimb_typed_mutation::Resume),
    Reflect(jillclimb_view_reflect::Resume),
    Atomics(jillclimb_atomics_builtin::Resume),
    Data(jillclimb_data_builtin::Resume),
    Buffer(jillclimb_buffer_builtin::Resume),
}

pub fn handles<H>(heap: &Heap<H>, method: Builtin, call: Call<'_>) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(method, Builtin::Atomics(_))
        || jillclimb_view_reflect::Target::select(heap, method, call)?.is_some()
    {
        return Ok(true);
    }
    jillclimb_view_builtin::handles(heap, method, call.receiver)
}

pub async fn begin<H>(
    agent: Option<&Agent<'_>>,
    state: &mut Views<'_, H>,
    method: Builtin,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost + ClockHost<<H as Host>::Error>,
{
    let mut output = Err(Fault::InvalidState);
    if let Some(target) = jillclimb_view_reflect::Target::select(state.heap, method, call)? {
        invoke!(output, Reflect, target.begin(state, call));
        return output;
    }
    if let Builtin::Atomics(m) = method {
        invoke!(
            output,
            Atomics,
            jillclimb_atomics_builtin::begin(state, agent, m, call)
        );
        return output;
    }
    if let Builtin::DataView(m) = method {
        invoke!(output, Data, jillclimb_data_builtin::begin(state, m, call));
        return output;
    }
    if let Builtin::TypedArray(m) = method {
        if jillclimb_typed_arguments::handles(m, call) {
            invoke!(
                output,
                Arguments,
                jillclimb_typed_arguments::begin(state, m, call)
            );
            return output;
        }
        if jillclimb_uint8_builtin::handles(m) {
            invoke!(
                output,
                Codec,
                jillclimb_uint8_builtin::begin(state, m, call)
            );
            return output;
        }
        if let Some(slice) = jillclimb_typed_slice::Method::select(m) {
            invoke!(output, Slice, slice.begin(state, call));
            return output;
        }
        if let Some(visit) = jillclimb_typed_visit::Method::select(m) {
            invoke!(output, Visit, visit.begin(state, call));
            return output;
        }
        if let Some(edit) = jillclimb_typed_mutation::Method::select(m) {
            invoke!(output, Mutation, edit.begin(state, call));
            return output;
        }
    }
    if matches!(
        method,
        Builtin::ArrayBuffer(_) | Builtin::SharedArrayBuffer(_)
    ) {
        invoke!(
            output,
            Buffer,
            jillclimb_buffer_builtin::begin(&mut storage(state), method, call)
        );
        return output;
    }
    let done = pin!(jillclimb_view_builtin::call(
        state.host,
        state.budget,
        state.heap,
        state.buffers,
        state.integers,
        method,
        call,
    ))
    .await?;
    Ok(CallStep::Complete(done))
}

pub async fn resume<H>(
    agent: Option<&Agent<'_>>,
    state: &mut Views<'_, H>,
    next: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost + ClockHost<<H as Host>::Error>,
{
    let mut output = Err(Fault::InvalidState);
    match next {
        Resume::Slice(next) => invoke!(output, Slice, next.resume(state, call, result)),
        Resume::Visit(next) => invoke!(output, Visit, next.resume(state, result)),
        Resume::Mutation(next) => invoke!(output, Mutation, next.resume(state, call, result)),
        Resume::Reflect(next) => invoke!(
            output,
            Reflect,
            jillclimb_view_reflect::resume(state, next, call, result)
        ),
        Resume::Atomics(next) => invoke!(
            output,
            Atomics,
            jillclimb_atomics_builtin::resume(state, agent, next, result)
        ),
        Resume::Arguments(next) => invoke!(output, Arguments, next.resume(state, call, result)),
        Resume::Codec(next) => invoke!(
            output,
            Codec,
            jillclimb_uint8_builtin::resume(state, next, result)
        ),
        Resume::Buffer(next) => invoke!(
            output,
            Buffer,
            jillclimb_buffer_builtin::resume(&mut storage(state), next, result)
        ),
        Resume::Data(next) => invoke!(
            output,
            Data,
            jillclimb_data_builtin::resume(state, next, result)
        ),
    }
    output
}

const fn storage<'a, H>(state: &'a mut Views<'_, H>) -> jillclimb_buffer_builtin::State<'a, H>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    jillclimb_buffer_builtin::State {
        host: state.host,
        budget: state.budget,
        heap: state.heap,
        buffers: state.buffers,
    }
}
