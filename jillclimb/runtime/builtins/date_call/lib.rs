//! Date built-ins which can invoke guest code during argument conversion,
//! prototype selection or a generic Date method.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::{Text, to_number};
use jillclimb_date::Time;
use jillclimb_date_fields::{Fields, Update};
use jillclimb_date_string::parse;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_to_object::to_object;
use jillclimb_value::{ObjectId, Value};

pub use jillclimb_date_fields::Setter;

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

/// A native frame retains only data between guest calls.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Convert(jillclimb_primitive::Resume, Conversion),
    Parse(jillclimb_text_primitive::Resume),
    IsoGetter(ObjectId),
    IsoMethod,
    Prototype(f64),
}

/// Operations selected after validating the receiver and new target.
pub enum Input {
    Create(Time),
    Construct,
    Utc,
    Set(Setter, Option<Time>),
    Parse,
    Primitive,
    Json,
}

impl Input {
    pub async fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut value = call.arg(0);
        let conversion = match self {
            Self::Create(time) => {
                return pin!(create(host, budget, heap, call, time.number())).await;
            }
            Self::Construct if call.args.len() == 1 => {
                if let Value::Object(id) = value
                    && let ObjectKind::Date(number) = heap.kind(id)?
                {
                    // Copying a Date never consults its user-defined properties.
                    let number = Time::clip(number).map_or(f64::NAN, Time::number);
                    return pin!(create(host, budget, heap, call, number)).await;
                }
                Conversion::Single
            }
            Self::Construct | Self::Utc => Conversion::Numbers(Fields::construct()),
            Self::Set(setter, time) => Conversion::Numbers(Fields::set(setter, time)),
            Self::Parse => {
                let step = pin!(jillclimb_text_primitive::begin(host, budget, heap, value)).await?;
                return parsed(heap, step);
            }
            Self::Primitive => {
                // Date's generic exotic hook maps "default" to string order.
                let (Value::Object(object), Value::String(name)) = (call.receiver, value) else {
                    return Ok(TYPE_ERROR);
                };
                let name = heap.string(name)?;
                let hint = if name == b"number".map(u16::from) {
                    Hint::Number
                } else if name == b"default".map(u16::from) || name == b"string".map(u16::from) {
                    Hint::String
                } else {
                    return Ok(TYPE_ERROR);
                };
                let step = pin!(jillclimb_primitive::ordinary(
                    host, budget, heap, object, hint
                ))
                .await?;
                return Ok(Conversion::Primitive.retain(step));
            }
            Self::Json => {
                let Some(object) = pin!(to_object(host, budget, heap, call.receiver)).await? else {
                    return Ok(TYPE_ERROR);
                };
                value = Value::Object(object);
                Conversion::Json(object)
            }
        };
        pin!(convert(host, budget, heap, call, conversion, value)).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Conversion {
    Primitive,
    Json(ObjectId),
    Single,
    Numbers(Fields),
}

impl Conversion {
    const fn hint(self) -> Hint {
        match self {
            Self::Primitive | Self::Single => Hint::Default,
            Self::Numbers(_) | Self::Json(_) => Hint::Number,
        }
    }

    fn retain(self, step: CallStep<jillclimb_primitive::Resume>) -> CallStep<Resume> {
        step.map_resume(|next| Resume(Next::Convert(next, self)))
    }
}

/// Resume with `call` from the original frame, never from the nested
/// guest invocation. Only guest throws are passed into this method.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => {
            heap.check_value(thrown)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(thrown)));
        }
    };
    heap.check_value(value)?;
    match resume.0 {
        Next::Parse(next) => {
            let step = pin!(jillclimb_text_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            parsed(heap, step)
        }
        Next::IsoMethod => Ok(returned(value)),
        Next::IsoGetter(object) => invoke_iso(heap, object, value),
        Next::Prototype(number) => {
            let constructor = call.new_target.ok_or(Fault::InvalidState)?;
            let Some(prototype) = jillclimb_constructor_prototype::finish(
                host,
                budget,
                heap,
                constructor,
                value,
                Intrinsic::DatePrototype,
            )?
            else {
                return Ok(TYPE_ERROR);
            };
            pin!(allocate(host, budget, heap, number, prototype)).await
        }
        Next::Convert(next, conversion) => {
            let step = pin!(jillclimb_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(conversion.retain(step));
            };
            pin!(convert(host, budget, heap, call, conversion, value)).await
        }
    }
}

async fn convert<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    mut conversion: Conversion,
    mut value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let number = loop {
        budget.check(host)?;
        if matches!(value, Value::Object(_)) {
            let step = pin!(jillclimb_primitive::begin(
                host,
                budget,
                heap,
                value,
                conversion.hint()
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(primitive)) = step else {
                return Ok(conversion.retain(step));
            };
            value = primitive;
        }
        match &mut conversion {
            Conversion::Primitive => return Ok(returned(value)),
            Conversion::Json(object) => {
                if matches!(value,Value::Number(n) if !n.is_finite()) {
                    return Ok(returned(Value::Null));
                }
                let step = pin!(jillclimb_proxy_trap::read_named(
                    host,
                    budget,
                    heap,
                    *object,
                    &b"toISOString".map(u16::from)
                ))
                .await?;
                let CallStep::Complete(BuiltinStep::Return(method)) = step else {
                    return Ok(step.map_resume(|()| Resume(Next::IsoGetter(*object))));
                };
                return invoke_iso(heap, *object, method);
            }
            Conversion::Single => {
                let time = if let Value::String(id) = value {
                    parse(heap.string(id)?)
                } else {
                    let Some(number) = to_number(host, budget, heap, value)? else {
                        return Ok(TYPE_ERROR);
                    };
                    Time::clip(number)
                };
                break time.map_or(f64::NAN, Time::number);
            }
            Conversion::Numbers(fields) => {
                let Some(number) = to_number(host, budget, heap, value)? else {
                    return Ok(TYPE_ERROR);
                };
                match fields
                    .push(number, call.args.len())
                    .ok_or(Fault::InvalidState)?
                {
                    Update::Next(i) => value = call.arg(i),
                    Update::Construct(number) => {
                        if call.new_target.is_none() {
                            return Ok(returned(Value::Number(number)));
                        }
                        break number;
                    }
                    Update::Unchanged => return Ok(returned(Value::Number(f64::NAN))),
                    Update::Set(number) => {
                        let Value::Object(id) = call.receiver else {
                            return Err(Fault::InvalidState);
                        };
                        if !matches!(heap.kind(id)?, ObjectKind::Date(_)) {
                            return Err(Fault::InvalidState);
                        }
                        heap.transition(host, budget, id, |_| Ok(ObjectKind::Date(number)))?;
                        return Ok(returned(Value::Number(number)));
                    }
                }
            }
        }
    };
    pin!(create(host, budget, heap, call, number)).await
}

fn parsed<H>(
    heap: &Heap<H>,
    step: CallStep<jillclimb_text_primitive::Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(step.map_resume(|next| Resume(Next::Parse(next))));
    };
    let Some(text) = Text::new(value)? else {
        return Ok(TYPE_ERROR);
    };
    let time = parse(text.units(heap.strings()?)?);
    Ok(returned(Value::Number(time.map_or(f64::NAN, Time::number))))
}

fn invoke_iso<H>(
    heap: &Heap<H>,
    object: ObjectId,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Value::Object(callee) = value
        && heap.kind(callee)?.is_callable()
    {
        return Ok(CallStep::Call {
            callee,
            receiver: Value::Object(object),
            args: Arguments::None,
            resume: Resume(Next::IsoMethod),
        });
    }
    Ok(TYPE_ERROR)
}

const fn returned(value: Value) -> CallStep<Resume> {
    CallStep::Complete(BuiltinStep::Return(value))
}

async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    number: f64,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let constructor = call.new_target.ok_or(Fault::InvalidState)?;
    let step = pin!(jillclimb_constructor_prototype::begin(
        host,
        budget,
        heap,
        constructor,
        Intrinsic::DatePrototype
    ))
    .await?;
    match step {
        jillclimb_constructor_prototype::Step::Ready(prototype) => {
            pin!(allocate(host, budget, heap, number, prototype)).await
        }
        jillclimb_constructor_prototype::Step::Invoke(step) => {
            Ok(step.map_resume(|()| Resume(Next::Prototype(number))))
        }
    }
}

async fn allocate<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    number: f64,
    prototype: ObjectId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let id = heap.create_object(host, budget, ObjectKind::Date(number), Some(prototype))?;
    Ok(returned(Value::Object(id)))
}
