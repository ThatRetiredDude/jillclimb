//! `TypedArrayCreateFromConstructor` and `TypedArraySpeciesCreate`.
//! Validate the returned internal slots after all constructor effects.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::ElementType;
use jillclimb_buffers::BufferHost;
use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, Call, CallStep, ErrorKind, Source};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{Intrinsic, Role};
use jillclimb_length::Length;
use jillclimb_policy::{Fault, Resource};
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::Views;

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub enum Request {
    Length(Length),
    Subarray {
        byte_offset: Length,
        length: Option<Length>,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Phase>);

impl Resume {
    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        // The selecting plan and its caller can both retain heap-local IDs
        // through construction, even when the destination is just a length.
        let phase = self.0.enter(views.heap)?;
        views.heap.check_payer(views.budget)?;
        match phase {
            Phase::Selecting(plan, next) => {
                let step = pin!(next.resume(views.host, views.budget, views.heap, result)).await?;
                pin!(plan.selected(views, step)).await
            }
            Phase::Created(destination) => {
                if let Err(stop) = views.budget.spend(views.host, Resource::Fuel, 1) {
                    return Err(stop.fault());
                }
                let value = match result {
                    Ok(value) => value,
                    Err(error) => {
                        return views
                            .heap
                            .check_value(error)
                            .map(|()| Complete(Throw(error)));
                    }
                };
                let Value::Object(id) = value else {
                    return Ok(TYPE_ERROR);
                };
                let ObjectKind::TypedArray { view, .. } = views.heap.kind(id)? else {
                    return Ok(TYPE_ERROR);
                };
                let Some(length) = views.length(id)? else {
                    return Ok(TYPE_ERROR);
                };
                let exemplar = match destination {
                    Destination::Writable { minimum, exemplar } => {
                        if length.get() < minimum.get() || views.is_immutable(id)? {
                            return Ok(TYPE_ERROR);
                        }
                        exemplar
                    }
                    Destination::Subarray(element) => Some(element),
                };
                if let Some(element) = exemplar
                    && element.is_bigint() != view.element().is_bigint()
                {
                    return Ok(TYPE_ERROR);
                }
                Ok(Complete(Return(value)))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Selecting(Plan, jillclimb_species_constructor::Resume),
    Created(Destination),
}

/// A length request requires a writable destination even at zero.
/// Only an explicit factory lacks an exemplar.
#[derive(Clone, Copy, Debug)]
enum Destination {
    Writable {
        minimum: Length,
        exemplar: Option<ElementType>,
    },
    Subarray(ElementType),
}

#[derive(Clone, Copy, Debug)]
struct Plan {
    request: Request,
    buffer: ObjectId,
    element: ElementType,
    default: Intrinsic,
}

impl Plan {
    async fn selected<H>(
        self,
        views: &mut Views<'_, H>,
        step: CallStep<jillclimb_species_constructor::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let callee = match step {
            Complete(Return(Value::Object(callee))) => callee,
            Complete(done) => return Ok(Complete(done)),
            CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => {
                let next = views.heap.suspend_getter(Phase::Selecting(self, resume))?;
                return Ok(step.map_resume(|_| Resume(next)));
            }
        };
        let (args, destination) = match self.request {
            Request::Length(length) => (
                Arguments::One(Value::Number(length.number())),
                Destination::Writable {
                    minimum: length,
                    exemplar: Some(self.element),
                },
            ),
            Request::Subarray {
                byte_offset,
                length,
            } => {
                let buffer = Value::Object(self.buffer);
                let offset = Value::Number(byte_offset.number());
                let args = match length {
                    Some(n) => Arguments::Three([buffer, offset, Value::Number(n.number())]),
                    None => Arguments::Two([buffer, offset]),
                };
                (args, Destination::Subarray(self.element))
            }
        };
        // A foreign intrinsic shares the same dispatch token, but must
        // enter its own realm to allocate the backing buffer or throw.
        if callee == views.heap.intrinsic(self.default)? {
            let call = Call {
                receiver: Value::Undefined,
                new_target: Some(callee),
                args: args.as_ref(),
            };
            let creation = match jillclimb_typed_create::construct(views, self.element, call) {
                Ok(creation) => creation,
                Err(error) => return error.completion().map(Complete),
            };
            return match pin!(creation.finish(views)).await {
                Ok(id) => Ok(Complete(Return(Value::Object(id)))),
                Err(error) => error.completion().map(Complete),
            };
        }
        forward(views.heap, callee, args, destination)
    }
}

/// Select a species using the element kind of a branded exemplar. In
/// particular, an out-of-bounds subarray source still has these slots.
pub async fn begin<H>(
    views: &mut Views<'_, H>,
    source: ObjectId,
    request: Request,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    views.heap.check_payer(views.budget)?;
    let ObjectKind::TypedArray { buffer, view } = views.heap.kind(source)? else {
        return Ok(TYPE_ERROR);
    };
    let element = view.element();
    let Role::Constructor { function, .. } = jillclimb_typed_create::constructor(element)
        .definition()
        .role
    else {
        return Err(Fault::InvalidState);
    };
    let plan = Plan {
        request,
        buffer,
        element,
        default: function,
    };
    let step = pin!(jillclimb_species_constructor::begin(
        views.host,
        views.budget,
        views.heap,
        source,
        function
    ))
    .await?;
    pin!(plan.selected(views, step)).await
}

/// An explicit constructor in `from` or `of` may return either content
/// type. The caller checks constructability before reading any items.
pub fn construct<H>(
    views: &mut Views<'_, H>,
    callee: ObjectId,
    length: Length,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    views.heap.check_payer(views.budget)?;
    views.budget.charge(views.host, Resource::Fuel, 1)?;
    views.heap.check_value(Value::Object(callee))?;
    let args = Arguments::One(Value::Number(length.number()));
    let destination = Destination::Writable {
        minimum: length,
        exemplar: None,
    };
    forward(views.heap, callee, args, destination)
}

fn forward<H>(
    heap: &mut Heap<H>,
    callee: ObjectId,
    args: Arguments,
    destination: Destination,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    Ok(CallStep::Forward {
        callee,
        receiver: Value::Undefined,
        new_target: Some(callee),
        args: Source::Values(args),
        resume: Resume(heap.suspend_getter(Phase::Created(destination))?),
    })
}
