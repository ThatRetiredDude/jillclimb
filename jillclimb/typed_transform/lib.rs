//! Resumable typed-array map and filter. Only filter needs a work
//! window to keep the selected primitives until construction.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use array_visit::{Indices, Visit};
use bigint_store::BigIntHost;
use buffers::BufferHost;
use call::BuiltinStep::{Error, Return, Throw};
use call::CallStep::Complete;
use call::{Call, CallStep, ErrorKind, WorkStep};
use heap::{HeapHost, ObjectKind};
use intrinsic::TypedArrayMethod;
use length::Length;
use policy::{Fault, Resource};
use typed_index::Index;
use typed_items::{Items, Source};
use typed_species::Request;
use value::{ObjectId, Value};
use view_access::Views;

const TYPE_ERROR: WorkStep<Resume> = WorkStep::Run(Complete(Error(ErrorKind::Type)));

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Map,
    Filter,
}

impl Method {
    pub const fn select(method: TypedArrayMethod) -> Option<Self> {
        if matches!(method, TypedArrayMethod::Map) {
            Some(Self::Map)
        } else if matches!(method, TypedArrayMethod::Filter) {
            Some(Self::Filter)
        } else {
            None
        }
    }

    pub async fn begin<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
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
        let Value::Object(callback) = call.arg(0) else {
            return Ok(TYPE_ERROR);
        };
        if !views.heap.kind(callback)?.is_callable() {
            return Ok(TYPE_ERROR);
        }
        match self {
            Self::Filter => Ok(WorkStep::Prepare {
                slots: length.get(),
                resume: Resume(Phase::Filter(Filter {
                    indices: Indices::new(object, length, false),
                    kept: 0,
                    pending: None,
                })),
            }),
            Self::Map => {
                let plan = Output {
                    object,
                    method: self,
                    length,
                };
                let step = pin!(plan.create(views, call, &[])).await?;
                Ok(WorkStep::Run(step))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

impl Resume {
    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.budget.charge(views.host, Resource::Fuel, 1)?;
        let value = match result {
            Ok(value) => value,
            Err(error) => {
                views.heap.check_value(error)?;
                return Ok(WorkStep::Run(Complete(Throw(error))));
            }
        };
        let step = match self.0 {
            Phase::Filter(filter) => pin!(filter.advance(views, call, registers, value)).await?,
            Phase::Create(plan, next) => {
                let step = pin!(next.resume(views, Ok(value))).await?;
                pin!(plan.created(views, call, registers, step)).await?
            }
            Phase::Map(next) => {
                let Value::Object(callee) = call.arg(0) else {
                    return Err(Fault::InvalidState);
                };
                let step =
                    pin!(next.resume(views, &[], Some((callee, call.arg(1))), Ok(value))).await?;
                step.map_resume(|next| Self(Phase::Map(next)))
            }
        };
        Ok(WorkStep::Run(step))
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Filter(Filter),
    Create(Output, typed_species::Resume),
    Map(typed_items::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Filter {
    indices: Indices,
    kept: usize,
    pending: Option<Value>,
}

impl Filter {
    async fn advance<H>(
        mut self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        registers: &mut [Value],
        value: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        if let Some(item) = self.pending
            && coerce::to_boolean(views.heap, value)?
        {
            *registers.get_mut(self.kept).ok_or(Fault::Capacity)? = item;
            self.kept = self.kept.checked_add(1).ok_or(Fault::Overflow)?;
        }
        let object = self.indices.object();
        let Some(index) = self.indices.advance()? else {
            let length = Length::new(self.kept).ok_or(Fault::Overflow)?;
            let plan = Output {
                object,
                method: Method::Filter,
                length,
            };
            return pin!(plan.create(views, call, registers)).await;
        };
        let Value::Object(callee) = call.arg(0) else {
            return Err(Fault::InvalidState);
        };
        let item = pin!(views.get(object, Index::At(index.get())))
            .await?
            .unwrap_or(Value::Undefined);
        self.pending = Some(item);
        let (receiver, args) = Visit::ForEach
            .arguments(object, index, item, &mut Some(call.arg(1)))
            .ok_or(Fault::InvalidState)?;
        Ok(CallStep::Call {
            callee,
            receiver,
            args,
            resume: Resume(Phase::Filter(self)),
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Output {
    object: ObjectId,
    method: Method,
    length: Length,
}

impl Output {
    async fn create<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        registers: &[Value],
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let step = pin!(typed_species::begin(
            views,
            self.object,
            Request::Length(self.length)
        ))
        .await?;
        pin!(self.created(views, call, registers, step)).await
    }

    async fn created<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        registers: &[Value],
        step: CallStep<typed_species::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let Complete(Return(Value::Object(target))) = step else {
            return Ok(step.map_resume(|next| Resume(Phase::Create(self, next))));
        };
        match self.method {
            Method::Map => {
                let Value::Object(callee) = call.arg(0) else {
                    return Err(Fault::InvalidState);
                };
                let items = Items::new(target, 0, self.length, Source::Typed(self.object));
                let step = pin!(items.begin(views, &[], Some((callee, call.arg(1))))).await?;
                Ok(step.map_resume(|next| Resume(Phase::Map(next))))
            }
            Method::Filter => {
                // Every captured value is numeric or undefined. Writing
                // a missing BigInt value can throw, but cannot call guest code.
                let values = registers.get(..self.length.get()).ok_or(Fault::Capacity)?;
                let items = Items::new(target, 0, self.length, Source::List);
                let Complete(done) = pin!(items.begin(views, values, None)).await? else {
                    return Err(Fault::InvalidState);
                };
                Ok(Complete(done))
            }
        }
    }
}
