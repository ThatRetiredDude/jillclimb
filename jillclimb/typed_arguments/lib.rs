//! Observable argument conversions for typed array lookup and replacement.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint_store::BigIntHost;
use buffers::BufferHost;
use call::BuiltinStep::{Error, Return};
use call::CallStep::Complete;
use call::{Call, CallStep, ErrorKind};
use heap::{HeapHost, ObjectKind};
use intrinsic::TypedArrayMethod;
use length::Length;
use policy::{Fault, Resource};
use primitive::Hint;
use typed_index::Index;
use value::{ObjectId, Value};
use view_access::Views;

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    source: Source,
    phase: Phase,
    next: primitive::Resume,
}

impl Resume {
    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let step = pin!(primitive::resume(
            views.host,
            views.budget,
            views.heap,
            self.next,
            result
        ))
        .await?;
        pin!(self.source.advance(views, call, self.phase, step)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Source {
    object: ObjectId,
    length: Length,
}

impl Source {
    async fn advance<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        mut phase: Phase,
        mut step: CallStep<primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        loop {
            views.budget.charge(views.host, Resource::Fuel, 1)?;
            let Complete(Return(value)) = step else {
                return Ok(step.map_resume(|next| Resume {
                    source: self,
                    phase,
                    next,
                }));
            };
            if let Phase::Replace(index) = phase {
                let plan = match typed_methods::with(views, self.object, self.length, index, value)
                {
                    Ok(plan) => plan,
                    Err(error) => return Ok(Complete(error.completion()?)),
                };
                return Ok(Complete(match pin!(plan.finish(views)).await {
                    Ok(id) => Return(Value::Object(id)),
                    Err(error) => error.completion()?,
                }));
            }
            let index = match views.inputs().integer(value) {
                Ok(i) => i,
                Err(error) => return Ok(Complete(error.completion()?)),
            };
            match phase {
                Phase::At => {
                    let value = if let Some(i) = self.length.relative_index(index) {
                        pin!(views.get(self.object, Index::At(i)))
                            .await?
                            .unwrap_or(Value::Undefined)
                    } else {
                        Value::Undefined
                    };
                    return Ok(Complete(Return(value)));
                }
                Phase::Search(method) => {
                    let result = typed_methods::search_from(
                        views,
                        self.object,
                        self.length,
                        method,
                        call.arg(0),
                        index,
                    )?;
                    return Ok(Complete(Return(result)));
                }
                Phase::With => {
                    phase = Phase::Replace(index);
                    step = pin!(primitive::begin(
                        views.host,
                        views.budget,
                        views.heap,
                        call.arg(1),
                        Hint::Number
                    ))
                    .await?;
                }
                Phase::Replace(_) => return Err(Fault::InvalidState),
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Search(TypedArrayMethod),
    At,
    With,
    Replace(i64),
}

/// Primitive-only operations use the same numeric kernels directly.
pub fn handles(method: TypedArrayMethod, call: Call<'_>) -> bool {
    if matches!(method, TypedArrayMethod::At | TypedArrayMethod::With)
        && matches!(call.arg(0), Value::Object(_))
    {
        return true;
    }
    matches!(
        method,
        TypedArrayMethod::Includes
            | TypedArrayMethod::IndexOf
            | TypedArrayMethod::LastIndexOf
            | TypedArrayMethod::With
    ) && matches!(call.arg(1), Value::Object(_))
}

pub async fn begin<H>(
    views: &mut Views<'_, H>,
    method: TypedArrayMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    views.budget.charge(views.host, Resource::Fuel, 1)?;
    let Value::Object(object) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    if call.new_target.is_some()
        || !matches!(views.heap.kind(object)?, ObjectKind::TypedArray { .. })
    {
        return Ok(TYPE_ERROR);
    }
    let Some(length) = views.length(object)? else {
        return Ok(TYPE_ERROR);
    };
    let source = Source { object, length };
    let (phase, index) = if method == TypedArrayMethod::At {
        (Phase::At, 0)
    } else if method == TypedArrayMethod::With {
        (Phase::With, 0)
    } else if matches!(
        method,
        TypedArrayMethod::Includes | TypedArrayMethod::IndexOf | TypedArrayMethod::LastIndexOf
    ) {
        if length.get() == 0 {
            let value = typed_methods::search_from(views, object, length, method, call.arg(0), 0)?;
            return Ok(Complete(Return(value)));
        }
        (Phase::Search(method), 1)
    } else {
        return Err(Fault::InvalidState);
    };
    let step = pin!(primitive::begin(
        views.host,
        views.budget,
        views.heap,
        call.arg(index),
        Hint::Number
    ))
    .await?;
    pin!(source.advance(views, call, phase, step)).await
}
