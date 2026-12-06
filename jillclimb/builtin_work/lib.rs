//! Built-ins that retain variably sized scratch space in their native frame.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{Call, WorkStep};
use heap::{Heap, HeapHost};
use intrinsic::{ArrayMethod, Builtin};
use policy::{Budget, Fault};
use value::Value;

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Sort(ArrayMethod),
}

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Sort(array_sort::Resume),
}

pub const fn resolve(builtin: Builtin) -> Option<Method> {
    if let Builtin::Array(method) = builtin
        && array_sort::handles(method)
    {
        return Some(Method::Sort(method));
    }
    None
}

/// The VM checks all incoming handles before dispatching a built-in.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    Ok(match method {
        Method::Sort(method) => pin!(array_sort::begin(host, budget, heap, method, call))
            .await?
            .map_resume(Resume::Sort),
    })
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    _call: Call<'_>,
    registers: &mut [Value],
    next: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    Ok(match next {
        Resume::Sort(next) => pin!(array_sort::resume(
            host, budget, heap, registers, next, result
        ))
        .await?
        .map_resume(Resume::Sort),
    })
}
