//! Resolve a concrete typed array's prototype and argument overload.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint_store::BigIntHost;
use binary::ElementType;
use buffer_builtin::Failure;
use buffers::BufferHost;
use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::{HeapHost, ObjectKind};
use policy::{Fault, Resource};
use primitive::Hint;
use typed_create::{Argument, Creation, Layout, Source, default_prototype};
use value::Value;
use view_access::Views;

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
                let Some(prototype) = constructor_prototype::finish(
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
                let step = pin!(primitive::resume(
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
    Buffer(Layout, Option<usize>, primitive::Resume),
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
    let step = pin!(constructor_prototype::begin(
        views.host,
        views.budget,
        views.heap,
        target,
        default
    ))
    .await?;
    match step {
        constructor_prototype::Step::Invoke(step) => {
            Ok(Step::Invoke(step.map_resume(|()| {
                Resume(Phase::Prototype(element, argument))
            })))
        }
        constructor_prototype::Step::Ready(prototype) => {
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
    let step = pin!(primitive::begin(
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
    mut step: CallStep<primitive::Resume>,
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
        step = pin!(primitive::begin(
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
