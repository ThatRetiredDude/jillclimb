//! Dispatch operations that require the realm's buffer store. Guest
//! callbacks and their completions use the VM's ordinary frame stack.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint_store::BigIntHost;
use buffers::BufferHost;
use call::{Call, CallStep};
use heap::{Heap, HeapHost};
use intrinsic::Builtin;
use policy::Fault;
use value::Value;
use view_access::Views;

macro_rules! invoke {
    ($output:ident, $kind:ident, $handler:expr) => {
        pin!(call::wrap(pin!($handler), Resume::$kind, &mut $output)).await
    };
}

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Arguments(typed_arguments::Resume),
    Codec(uint8_builtin::Resume),
    Visit(typed_visit::Resume),
    Slice(typed_slice::Resume),
    Mutation(typed_mutation::Resume),
    Reflect(view_reflect::Resume),
    Atomics(atomics_builtin::Resume),
    Data(data_builtin::Resume),
    Buffer(buffer_builtin::Resume),
}

pub fn handles<H>(heap: &Heap<H>, method: Builtin, call: Call<'_>) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(method, Builtin::Atomics(_))
        || view_reflect::Target::select(heap, method, call)?.is_some()
    {
        return Ok(true);
    }
    view_builtin::handles(heap, method, call.receiver)
}

pub async fn begin<H>(
    state: &mut Views<'_, H>,
    method: Builtin,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let mut output = Err(Fault::InvalidState);
    if let Some(target) = view_reflect::Target::select(state.heap, method, call)? {
        invoke!(output, Reflect, target.begin(state, call));
        return output;
    }
    if let Builtin::Atomics(m) = method {
        invoke!(output, Atomics, atomics_builtin::begin(state, m, call));
        return output;
    }
    if let Builtin::DataView(m) = method {
        invoke!(output, Data, data_builtin::begin(state, m, call));
        return output;
    }
    if let Builtin::TypedArray(m) = method {
        if typed_arguments::handles(m, call) {
            invoke!(output, Arguments, typed_arguments::begin(state, m, call));
            return output;
        }
        if uint8_builtin::handles(m) {
            invoke!(output, Codec, uint8_builtin::begin(state, m, call));
            return output;
        }
        if let Some(slice) = typed_slice::Method::select(m) {
            invoke!(output, Slice, slice.begin(state, call));
            return output;
        }
        if let Some(visit) = typed_visit::Method::select(m) {
            invoke!(output, Visit, visit.begin(state, call));
            return output;
        }
        if let Some(edit) = typed_mutation::Method::select(m) {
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
            buffer_builtin::begin(&mut storage(state), method, call)
        );
        return output;
    }
    let done = pin!(view_builtin::call(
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
    state: &mut Views<'_, H>,
    next: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let mut output = Err(Fault::InvalidState);
    match next {
        Resume::Slice(next) => invoke!(output, Slice, next.resume(state, call, result)),
        Resume::Visit(next) => invoke!(output, Visit, next.resume(state, result)),
        Resume::Mutation(next) => invoke!(output, Mutation, next.resume(state, call, result)),
        Resume::Reflect(next) => invoke!(
            output,
            Reflect,
            view_reflect::resume(state, next, call, result)
        ),
        Resume::Atomics(next) => invoke!(
            output,
            Atomics,
            atomics_builtin::resume(state, next, result)
        ),
        Resume::Arguments(next) => invoke!(output, Arguments, next.resume(state, call, result)),
        Resume::Codec(next) => invoke!(output, Codec, uint8_builtin::resume(state, next, result)),
        Resume::Buffer(next) => invoke!(
            output,
            Buffer,
            buffer_builtin::resume(&mut storage(state), next, result)
        ),
        Resume::Data(next) => invoke!(output, Data, data_builtin::resume(state, next, result)),
    }
    output
}

const fn storage<'a, H>(state: &'a mut Views<'_, H>) -> buffer_builtin::State<'a, H>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    buffer_builtin::State {
        host: state.host,
        budget: state.budget,
        heap: state.heap,
        buffers: state.buffers,
    }
}
