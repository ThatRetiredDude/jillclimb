//! Resolve a concrete typed array's prototype and argument overload.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::ElementType;
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::BufferHost;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{HeapHost, ObjectKind};
use jillclimb_policy::{Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_typed_create::{Argument, Creation, Layout, Source, default_prototype};
use jillclimb_value::Value;
use jillclimb_view_access::Views;

const TYPE: Step = Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

pub enum Step {
    Create(Creation<'static>),
    Elements(Layout),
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
        call: Call<'_>,
        result: Result<Value, Value>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.budget.charge(views.host, Resource::Fuel, 1)?;
        let value = match result {
            Ok(value) => value,
            Err(error) => {
                views.heap.check_value(error)?;
                return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Throw(error))));
            }
        };
        match self.0 {
            Phase::Prototype(element, argument) => {
                let target = call.new_target.ok_or(Fault::InvalidState)?;
                let default = default_prototype(element)?;
                let Some(prototype) = jillclimb_constructor_prototype::finish(
                    views.host,
                    views.budget,
                    views.heap,
                    target,
                    value,
                    default,
                )?
                else {
                    return Ok(TYPE);
                };
                pin!(initialize(
                    views,
                    call,
                    Layout { element, prototype },
                    argument
                ))
                .await
            }
            Phase::Buffer(layout, offset, next) => {
                let step = pin!(jillclimb_primitive::resume(
                    views.host,
                    views.budget,
                    views.heap,
                    next,
                    Ok(value)
                ))
                .await?;
                pin!(buffer(views, call, layout, offset, step)).await
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Prototype(ElementType, Argument),
    Buffer(Layout, Option<usize>, jillclimb_primitive::Resume),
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
            Ok(Step::Invoke(step.map_resume(|()| {
                Resume(Phase::Prototype(element, argument))
            })))
        }
        jillclimb_constructor_prototype::Step::Ready(prototype) => {
            pin!(initialize(
                views,
                call,
                Layout { element, prototype },
                argument
            ))
            .await
        }
    }
}

async fn initialize<H>(
    views: &mut Views<'_, H>,
    call: Call<'_>,
    layout: Layout,
    argument: Argument,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let object = match argument {
        Argument::Length(n) => return Ok(Step::Create(layout.allocate(n, Source::Zeros))),
        Argument::Object(id) => id,
    };
    let kind = views.heap.kind(object)?;
    if matches!(kind, ObjectKind::TypedArray { .. }) {
        return Step::creation(layout.copy(views.indexed(object)?));
    }
    if !matches!(kind, ObjectKind::ArrayBuffer(_)) {
        return Ok(Step::Elements(layout));
    }
    let step = pin!(jillclimb_primitive::begin(
        views.host,
        views.budget,
        views.heap,
        call.arg(1),
        Hint::Number
    ))
    .await?;
    pin!(buffer(views, call, layout, None, step)).await
}

async fn buffer<H>(
    views: &mut Views<'_, H>,
    call: Call<'_>,
    layout: Layout,
    mut offset: Option<usize>,
    mut step: CallStep<jillclimb_primitive::Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let (offset, length) = loop {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(Step::Invoke(
                step.map_resume(|next| Resume(Phase::Buffer(layout, offset, next))),
            ));
        };
        let index = match views.inputs().index(value) {
            Ok(index) => index,
            Err(error) => return Ok(Step::Invoke(CallStep::Complete(error.completion()?))),
        };
        if let Some(offset) = offset {
            break (offset, Some(index));
        }
        let start = match layout.offset(index) {
            Ok(index) => index,
            Err(error) => return Ok(Step::Invoke(CallStep::Complete(error.completion()?))),
        };
        let length = call.arg(2);
        if matches!(length, Value::Undefined) {
            break (start, None);
        }
        offset = Some(start);
        step = pin!(jillclimb_primitive::begin(
            views.host,
            views.budget,
            views.heap,
            length,
            Hint::Number
        ))
        .await?;
    };
    // Both conversions can change the backing store.
    let result = views
        .inputs()
        .buffer(call.arg(0))
        .and_then(|backing| layout.alias(backing, offset, length));
    Step::creation(result)
}
