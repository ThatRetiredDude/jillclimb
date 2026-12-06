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

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Codec(uint8_builtin::Resume),
    Reflect(view_reflect::Resume),
    Atomics(atomics_builtin::Resume),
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
    if let Some(target) = view_reflect::Target::select(state.heap, method, call)? {
        let step = pin!(target.begin(state, call)).await?;
        return Ok(step.map_resume(Resume::Reflect));
    }
    if let Builtin::Atomics(m) = method {
        let step = pin!(atomics_builtin::begin(state, m, call)).await?;
        return Ok(step.map_resume(Resume::Atomics));
    }
    if let Builtin::TypedArray(m) = method
        && uint8_builtin::handles(m)
    {
        let step = pin!(uint8_builtin::begin(state, m, call)).await?;
        return Ok(step.map_resume(Resume::Codec));
    }
    let done = if matches!(
        method,
        Builtin::ArrayBuffer(_) | Builtin::SharedArrayBuffer(_)
    ) {
        pin!(buffer_builtin::call(
            state.host,
            state.budget,
            state.heap,
            state.buffers,
            method,
            call
        ))
        .await?
    } else {
        pin!(view_builtin::call(
            state.host,
            state.budget,
            state.heap,
            state.buffers,
            state.integers,
            method,
            call
        ))
        .await?
    };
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
    Ok(match next {
        Resume::Reflect(next) => pin!(view_reflect::resume(state, next, call, result))
            .await?
            .map_resume(Resume::Reflect),
        Resume::Atomics(next) => pin!(atomics_builtin::resume(state, next, result))
            .await?
            .map_resume(Resume::Atomics),
        Resume::Codec(next) => pin!(uint8_builtin::resume(state, next, result))
            .await?
            .map_resume(Resume::Codec),
    })
}
