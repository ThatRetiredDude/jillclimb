//! Observable argument conversions for typed array lookup and replacement.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_call::BuiltinStep::{Error, Return};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Call, CallStep, ErrorKind};
use jillclimb_heap::HeapHost;
use jillclimb_intrinsic::TypedArrayMethod;
use jillclimb_length::Length;
use jillclimb_policy::Fault;
use jillclimb_primitive::Hint;
use jillclimb_typed_index::Index;
use jillclimb_typed_methods::Search;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::Views;
use jillclimb_view_reference::Pending;

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

/// Search and replacement operands can retain an integer ID across conversion.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    operands: Pending<(Source, Phase)>,
    next: jillclimb_primitive::Resume,
}

impl Resume {
    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let (source, phase) = self.operands.enter(views)?;
        let step = pin!(jillclimb_primitive::resume(
            views.host,
            views.budget,
            views.heap,
            self.next,
            result
        ))
        .await?;
        pin!(source.advance(views, phase, step)).await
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
        mut phase: Phase,
        mut step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        loop {
            views.budget.charge_fuel(views.host, 1).await?;
            let Complete(Return(value)) = step else {
                return step.try_map_resume(|next| {
                    Ok(Resume {
                        operands: Pending::new(views, (self, phase))?,
                        next,
                    })
                });
            };
            let operation = match phase {
                Phase::Index(operation) => operation,
                Phase::Replace(index) => {
                    let plan = match jillclimb_typed_methods::with(
                        views,
                        self.object,
                        self.length,
                        index,
                        value,
                    ) {
                        Ok(plan) => plan,
                        Err(error) => return Ok(Complete(error.completion()?)),
                    };
                    return Ok(Complete(match pin!(plan.finish(views)).await {
                        Ok(id) => Return(Value::Object(id)),
                        Err(error) => error.completion()?,
                    }));
                }
            };
            let index = match views.inputs().integer(value) {
                Ok(i) => i,
                Err(error) => return Ok(Complete(error.completion()?)),
            };
            match operation {
                Operation::At => {
                    let value = if let Some(i) = self.length.relative_index(index) {
                        pin!(views.get(self.object, Index::At(i)))
                            .await?
                            .unwrap_or(Value::Undefined)
                    } else {
                        Value::Undefined
                    };
                    return Ok(Complete(Return(value)));
                }
                Operation::Search(method, wanted) => {
                    let result = jillclimb_typed_methods::search_from(
                        views,
                        self.object,
                        self.length,
                        method,
                        wanted,
                        index,
                    )?;
                    return Ok(Complete(Return(result)));
                }
                Operation::With(replacement) => {
                    phase = Phase::Replace(index);
                    step = pin!(jillclimb_primitive::begin(
                        views.host,
                        views.budget,
                        views.heap,
                        replacement,
                        Hint::Number
                    ))
                    .await?;
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Index(Operation),
    Replace(i64),
}

#[derive(Clone, Copy, Debug)]
enum Operation {
    Search(Search, Value),
    At,
    With(Value),
}

/// Select only calls with observable argument conversions. Primitive-only
/// calls use the same numeric kernels directly.
pub struct Arguments<'a> {
    call: Call<'a>,
    operation: Operation,
}

impl<'a> Arguments<'a> {
    pub fn select(method: TypedArrayMethod, call: Call<'a>) -> Option<Self> {
        let first = call.arg(0);
        let second = call.arg(1);
        let operation = if method == TypedArrayMethod::At && matches!(first, Value::Object(_)) {
            Operation::At
        } else if method == TypedArrayMethod::With
            && (matches!(first, Value::Object(_)) || matches!(second, Value::Object(_)))
        {
            Operation::With(second)
        } else if matches!(second, Value::Object(_)) {
            Operation::Search(Search::select(method)?, first)
        } else {
            return None;
        };
        Some(Self { call, operation })
    }

    pub async fn begin<H>(
        self,
        views: &mut Views<'_, H>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let Some((object, length)) = views.receiver(self.call)? else {
            return Ok(TYPE_ERROR);
        };
        let source = Source { object, length };
        let index = match self.operation {
            Operation::At | Operation::With(_) => self.call.arg(0),
            Operation::Search(method, wanted) => {
                if length.get() == 0 {
                    let value = jillclimb_typed_methods::search_from(
                        views, object, length, method, wanted, 0,
                    )?;
                    return Ok(Complete(Return(value)));
                }
                self.call.arg(1)
            }
        };
        let step = pin!(jillclimb_primitive::begin(
            views.host,
            views.budget,
            views.heap,
            index,
            Hint::Number
        ))
        .await?;
        pin!(source.advance(views, Phase::Index(self.operation), step)).await
    }
}
