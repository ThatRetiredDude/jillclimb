//! Built-ins that retain variably sized scratch space in their native frame.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint_store::{BigIntHost, BigInts};
use buffers::{BufferHost, Buffers};
use builtin::BuiltinHost;
use call::{Call, WorkStep};
use heap::Heap;
use intrinsic::{ArrayMethod, Builtin, MathMethod, StringMethod};
use policy::{Budget, Fault};
use programs::{ProgramHost, Programs};
use value::{ObjectId, Value};
use view_access::Views;

/// Borrow the running realm's stores for a single native step.
/// Guest continuations retain only handles, never these references.
pub struct Context<'a, H>
where
    H: BigIntHost + BufferHost + ProgramHost,
{
    pub host: &'a H,
    pub integers: &'a mut BigInts<H>,
    pub buffers: &'a mut Buffers<H>,
    pub programs: &'a Programs<H>,
}

impl<'a, H> Context<'a, H>
where
    H: BuiltinHost + BigIntHost + BufferHost + ProgramHost,
{
    /// Borrow live backing blocks and exact integers until this native step returns.
    pub const fn views(self, budget: &'a mut Budget, heap: &'a mut Heap<H>) -> Views<'a, H> {
        Views {
            host: self.host,
            budget,
            heap,
            integers: self.integers,
            buffers: self.buffers,
        }
    }

    pub fn is_constructor(
        &self,
        budget: &mut Budget,
        heap: &Heap<H>,
        object: ObjectId,
    ) -> Result<bool, Fault<H::Error>> {
        vm_forward::is_constructor(self.host, budget, heap, self.programs, object)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Sum,
    From(ArrayMethod),
    Sort(ArrayMethod),
    String(StringMethod),
    Replace(StringMethod),
}

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Sum(math_sum::Resume),
    From(array_from::Resume),
    Sort(array_sort::Resume),
    String(string_arguments::Resume),
    Replace(string_call::Resume),
}

pub const fn resolve(builtin: Builtin) -> Option<Method> {
    if let Builtin::Math(MathMethod::SumPrecise) = builtin {
        return Some(Method::Sum);
    }
    if let Builtin::Array(method @ (ArrayMethod::From | ArrayMethod::Of)) = builtin {
        return Some(Method::From(method));
    }
    if let Builtin::Array(method) = builtin
        && array_sort::handles(method)
    {
        return Some(Method::Sort(method));
    }
    if let Builtin::String(method) = builtin {
        if matches!(method, StringMethod::Replace | StringMethod::ReplaceAll) {
            return Some(Method::Replace(method));
        }
        if matches!(
            method,
            StringMethod::Concat
                | StringMethod::Raw
                | StringMethod::FromCodePoint
                | StringMethod::FromCharCode
        ) {
            return Some(Method::String(method));
        }
    }
    None
}

/// The VM checks all incoming handles before dispatching a built-in.
pub async fn begin<H>(
    context: Context<'_, H>,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: BuiltinHost + BigIntHost + BufferHost + ProgramHost,
{
    let host = context.host;
    Ok(match method {
        Method::Sum => pin!(math_sum::begin(host, budget, heap, call))
            .await?
            .map_resume(Resume::Sum),
        Method::From(method) => {
            let mut factory = array_from::Factory::new(host, budget, heap, call, |b, h, id| {
                context.is_constructor(b, h, id)
            });
            WorkStep::Run(pin!(factory.begin(method)).await?.map_resume(Resume::From))
        }
        Method::Sort(method) => pin!(array_sort::begin(host, budget, heap, method, call))
            .await?
            .map_resume(Resume::Sort),
        Method::String(method) => pin!(string_arguments::begin(host, budget, heap, method, call))
            .await?
            .map_resume(Resume::String),
        Method::Replace(method) => pin!(string_call::begin_work(host, budget, heap, method, call))
            .await?
            .map_resume(Resume::Replace),
    })
}

pub async fn resume<H>(
    context: Context<'_, H>,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    registers: &mut [Value],
    next: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: BuiltinHost + BigIntHost + BufferHost + ProgramHost,
{
    let host = context.host;
    Ok(match next {
        Resume::Sum(next) => {
            math_sum::resume(host, budget, heap, registers, next, result)?.map_resume(Resume::Sum)
        }
        Resume::From(next) => {
            let mut factory = array_from::Factory::new(host, budget, heap, call, |b, h, id| {
                context.is_constructor(b, h, id)
            });
            WorkStep::Run(
                pin!(factory.resume(next, result))
                    .await?
                    .map_resume(Resume::From),
            )
        }
        Resume::Sort(next) => pin!(array_sort::resume(
            host,
            budget,
            heap,
            context.integers,
            registers,
            next,
            result
        ))
        .await?
        .map_resume(Resume::Sort),
        Resume::String(next) => pin!(string_arguments::resume(
            host, budget, heap, call, registers, next, result
        ))
        .await?
        .map_resume(Resume::String),
        Resume::Replace(next) => pin!(string_call::resume_work(
            host, budget, heap, call, registers, next, result
        ))
        .await?
        .map_resume(Resume::Replace),
    })
}
