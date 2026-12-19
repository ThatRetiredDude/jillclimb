//! Resolve a concrete typed array's prototype and argument overload.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::ElementType;
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::BufferHost;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{HeapHost, ObjectKind};
use jillclimb_policy::Fault;
use jillclimb_primitive::Hint;
use jillclimb_typed_create::{Argument, Creation, Layout, default_prototype};
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::Views;

const TYPE: Step = Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

pub enum Step {
    Create(Creation<'static>),
    Elements(Layout, ObjectId),
    Invoke(CallStep<Resume>),
}

impl Step {
    fn creation<E>(result: Result<Creation<'static>, Failure<E>>) -> Result<Self, Fault<E>> {
        match result {
            Ok(plan) => Ok(Self::Create(plan)),
            Err(error) => Ok(Self::Invoke(CallStep::Complete(error.completion()?))),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

impl Resume {
    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        result: Result<Value, Value>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.budget.charge_fuel(views.host, 1).await?;
        let value = match result {
            Ok(value) => value,
            Err(error) => {
                views.heap.check_value(error)?;
                return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Throw(error))));
            }
        };
        match self.0 {
            Phase::Prototype {
                element,
                argument,
                lookup,
                bounds,
            } => {
                let Some(prototype) = lookup.finish(views.host, views.budget, views.heap, value)?
                else {
                    return Ok(TYPE);
                };
                pin!(initialize(
                    views,
                    bounds,
                    Layout { element, prototype },
                    argument
                ))
                .await
            }
            Phase::Buffer(layout, object, index, next) => {
                let step = pin!(jillclimb_primitive::resume(
                    views.host,
                    views.budget,
                    views.heap,
                    next,
                    Ok(value)
                ))
                .await?;
                pin!(buffer(views, object, layout, index, step)).await
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Prototype {
        element: ElementType,
        argument: Argument,
        lookup: jillclimb_constructor_prototype::Lookup,
        bounds: Bounds,
    },
    Buffer(Layout, ObjectId, Index, jillclimb_primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Bounds {
    offset: Value,
    length: Value,
}

/// Only the original length is still needed while converting the offset.
/// Retain the checked byte offset instead once length conversion begins.
#[derive(Clone, Copy, Debug)]
enum Index {
    Offset { length: Value },
    Length { offset: usize },
}

pub async fn begin<H>(
    views: &mut Views<'_, H>,
    element: ElementType,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let Some(target) = call.new_target else {
        return Ok(TYPE);
    };
    let default = default_prototype(element)?;
    let bounds = Bounds {
        offset: call.arg(1),
        length: call.arg(2),
    };
    let argument = match Argument::new(&mut views.inputs(), call.arg(0)) {
        Ok(argument) => argument,
        Err(error) => return Ok(Step::Invoke(CallStep::Complete(error.completion()?))),
    };
    let step = pin!(jillclimb_constructor_prototype::begin(
        views.host,
        views.budget,
        views.heap,
        target,
        default
    ))
    .await?;
    match step {
        jillclimb_constructor_prototype::Step::Invoke(step) => {
            Ok(Step::Invoke(step.map_resume(|lookup| {
                Resume(Phase::Prototype {
                    element,
                    argument,
                    lookup,
                    bounds,
                })
            })))
        }
        jillclimb_constructor_prototype::Step::Ready(prototype) => {
            pin!(initialize(
                views,
                bounds,
                Layout { element, prototype },
                argument
            ))
            .await
        }
    }
}

async fn initialize<H>(
    views: &mut Views<'_, H>,
    bounds: Bounds,
    layout: Layout,
    argument: Argument,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let object = match argument {
        Argument::Length(n) => return Ok(Step::Create(layout.zeros(views, n)?)),
        Argument::Object(id) => id,
    };
    let kind = views.heap.kind(object)?;
    if matches!(kind, ObjectKind::TypedArray { .. }) {
        return Step::creation(layout.copy(views, object));
    }
    if !matches!(kind, ObjectKind::ArrayBuffer(_)) {
        return Ok(Step::Elements(layout, object));
    }
    let step = pin!(jillclimb_primitive::begin(
        views.host,
        views.budget,
        views.heap,
        bounds.offset,
        Hint::Number
    ))
    .await?;
    pin!(buffer(
        views,
        object,
        layout,
        Index::Offset {
            length: bounds.length
        },
        step
    ))
    .await
}

async fn buffer<H>(
    views: &mut Views<'_, H>,
    object: ObjectId,
    layout: Layout,
    mut pending: Index,
    mut step: CallStep<jillclimb_primitive::Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let (offset, length) = loop {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(Step::Invoke(step.map_resume(|next| {
                Resume(Phase::Buffer(layout, object, pending, next))
            })));
        };
        let index = match views.inputs().index(value) {
            Ok(index) => index,
            Err(error) => return Ok(Step::Invoke(CallStep::Complete(error.completion()?))),
        };
        let length = match pending {
            Index::Length { offset } => break (offset, Some(index)),
            Index::Offset { length } => length,
        };
        let start = match layout.offset(index) {
            Ok(index) => index,
            Err(error) => return Ok(Step::Invoke(CallStep::Complete(error.completion()?))),
        };
        if matches!(length, Value::Undefined) {
            break (start, None);
        }
        pending = Index::Length { offset: start };
        step = pin!(jillclimb_primitive::begin(
            views.host,
            views.budget,
            views.heap,
            length,
            Hint::Number
        ))
        .await?;
    };
    // Publication resolves the backing after both guest conversions.
    Ok(Step::Create(layout.alias(views, object, offset, length)?))
}
