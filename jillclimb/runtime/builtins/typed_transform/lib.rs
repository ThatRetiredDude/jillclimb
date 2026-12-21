//! Resumable typed-array map and filter. Only filter needs a work
//! window to keep the selected primitives until construction.
#![no_std]

use core::pin::pin;

use jillclimb_array_visit::{Indices, Visit};
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::HeapHost;
use jillclimb_intrinsic::TypedArrayMethod;
use jillclimb_length::Length;
use jillclimb_policy::Fault;
use jillclimb_typed_index::Index;
use jillclimb_typed_items::{Items, Source};
use jillclimb_typed_species::Request;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::Views;
use jillclimb_view_reference::Pending;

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
        let Some((object, length)) = views.receiver(call)? else {
            return Ok(TYPE_ERROR);
        };
        let Value::Object(callback) = call.arg(0) else {
            return Ok(TYPE_ERROR);
        };
        if !views.heap.kind(callback)?.is_callable() {
            return Ok(TYPE_ERROR);
        }
        let mapper = Callback {
            callee: callback,
            receiver: call.arg(1),
        };
        let phase = match self {
            Self::Filter => WorkStep::Prepare {
                slots: length.get(),
                resume: Phase::Filter(
                    Pending::new(views, ())?,
                    Filter {
                        mapper,
                        indices: Indices::new(object, length, false),
                        kept: 0,
                        pending: None,
                    },
                ),
            },
            Self::Map => {
                let plan = Output {
                    object,
                    mapper: Some(mapper),
                    length,
                };
                WorkStep::Run(pin!(plan.create(views, &[])).await?)
            }
        };
        if let WorkStep::Run(Complete(done)) = phase {
            return Ok(WorkStep::Run(Complete(done)));
        }
        Ok(phase.map_resume(Resume))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

impl Resume {
    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        // Item traversal already checks both stores. Retain a separate
        // proof only during filtering and species construction.
        match &self.0 {
            Phase::Filter(owner, _) | Phase::Create(owner, _, _) => owner.enter(views)?,
            Phase::Map(next) => next.check_stores(views)?,
        }
        views.budget.charge_fuel(views.host, 1).await?;
        let value = match result {
            Ok(value) => value,
            Err(error) => {
                views.heap.check_value(error)?;
                return Ok(WorkStep::Run(Complete(Throw(error))));
            }
        };
        let step = match self.0 {
            Phase::Filter(_, filter) => pin!(filter.advance(views, registers, value)).await?,
            Phase::Create(_, plan, next) => {
                let step = pin!(next.resume(views, Ok(value))).await?;
                pin!(plan.created(views, registers, step)).await?
            }
            Phase::Map(next) => pin!(next.resume(views, &[], Ok(value)))
                .await?
                .map_resume(Phase::Map),
        };
        Ok(WorkStep::Run(step.map_resume(Self)))
    }
}

#[derive(Clone, Copy, Debug)]
struct Callback {
    callee: ObjectId,
    receiver: Value,
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Filter(Pending<()>, Filter),
    Create(Pending<()>, Output, jillclimb_typed_species::Resume),
    Map(jillclimb_typed_items::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Filter {
    mapper: Callback,
    indices: Indices,
    kept: usize,
    pending: Option<Value>,
}

impl Filter {
    async fn advance<H>(
        mut self,
        views: &mut Views<'_, H>,
        registers: &mut [Value],
        value: Value,
    ) -> Result<CallStep<Phase>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        if let Some(item) = self.pending
            && jillclimb_coerce::to_boolean(views.heap, value)?
        {
            *registers.get_mut(self.kept).ok_or(Fault::Capacity)? = item;
            self.kept = self.kept.checked_add(1).ok_or(Fault::Overflow)?;
        }
        let object = self.indices.object();
        let Some(index) = self.indices.advance()? else {
            let length = Length::new(self.kept).ok_or(Fault::Overflow)?;
            let plan = Output {
                object,
                mapper: None,
                length,
            };
            return pin!(plan.create(views, registers)).await;
        };
        let item = pin!(views.get(object, Index::At(index.get())))
            .await?
            .unwrap_or(Value::Undefined);
        self.pending = Some(item);
        let (receiver, args) = Visit::ForEach
            .arguments(object, index, item, &mut Some(self.mapper.receiver))
            .ok_or(Fault::InvalidState)?;
        Ok(CallStep::Call {
            callee: self.mapper.callee,
            receiver,
            args,
            resume: Phase::Filter(Pending::new(views, ())?, self),
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Output {
    object: ObjectId,
    mapper: Option<Callback>,
    length: Length,
}

impl Output {
    async fn create<H>(
        self,
        views: &mut Views<'_, H>,
        registers: &[Value],
    ) -> Result<CallStep<Phase>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let step = pin!(jillclimb_typed_species::begin(
            views,
            self.object,
            Request::Length(self.length)
        ))
        .await?;
        pin!(self.created(views, registers, step)).await
    }

    async fn created<H>(
        self,
        views: &mut Views<'_, H>,
        registers: &[Value],
        step: CallStep<jillclimb_typed_species::Resume>,
    ) -> Result<CallStep<Phase>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let Complete(Return(Value::Object(target))) = step else {
            return step
                .try_map_resume(|next| Ok(Phase::Create(Pending::new(views, ())?, self, next)));
        };
        match self.mapper {
            Some(mapper) => {
                let items = Items::new(target, 0, self.length, Source::Typed(self.object));
                let step =
                    pin!(items.begin(views, &[], Some((mapper.callee, mapper.receiver)))).await?;
                Ok(step.map_resume(Phase::Map))
            }
            None => {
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
