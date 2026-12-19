//! Date built-ins which can invoke guest code during argument conversion,
//! prototype selection or a generic Date method.

#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::{Text, to_number};
use jillclimb_date::{DateValue, Time};
use jillclimb_date_fields::{Fields, Update};
use jillclimb_date_string::parse;
use jillclimb_heap::{DateReceiver, Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault};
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
    IsoGetter(PendingGetter<ObjectId>),
    IsoMethod(PendingGetter<()>),
    Prototype(jillclimb_constructor_prototype::Lookup, Option<Time>),
}

/// Operations selected after validating the receiver and new target.
pub enum Input {
    Create(ObjectId, Time),
    Construct(ObjectId),
    Utc,
    Set(Setter),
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
        heap.check_payer(budget)?;
        let mut value = call.arg(0);
        let conversion = match self {
            Self::Create(target, time) => {
                return pin!(create(host, budget, heap, target, Some(time))).await;
            }
            Self::Construct(target) if call.args.len() == 1 => {
                if let Value::Object(id) = value
                    && let ObjectKind::Date(date) = heap.kind(id)?
                {
                    // Copying a Date never consults its user-defined properties.
                    let time = date.time();
                    return pin!(create(host, budget, heap, target, time)).await;
                }
                Conversion::Single(target)
            }
            Self::Construct(target) => Conversion::Numbers(Fields::construct(target, call.args)),
            Self::Utc => Conversion::Numbers(Fields::utc(call.args)),
            Self::Set(setter) => {
                let Value::Object(id) = call.receiver else {
                    return Ok(TYPE_ERROR);
                };
                let Some((receiver, date)) = heap.date_receiver(id)? else {
                    return Ok(TYPE_ERROR);
                };
                Conversion::Numbers(Fields::set(receiver, setter, date.time(), call.args))
            }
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
        pin!(convert(host, budget, heap, conversion, value)).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Conversion {
    Primitive,
    Json(ObjectId),
    Single(ObjectId),
    Numbers(Fields<DateReceiver>),
}

impl Conversion {
    const fn hint(self) -> Hint {
        match self {
            Self::Primitive | Self::Single(_) => Hint::Default,
            Self::Numbers(_) | Self::Json(_) => Hint::Number,
        }
    }

    fn retain(self, step: CallStep<jillclimb_primitive::Resume>) -> CallStep<Resume> {
        step.map_resume(|next| Resume(Next::Convert(next, self)))
    }
}

/// The pending conversion owns the remaining numeric arguments.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let next = resume.0;
    match next {
        Next::Convert(read, _) => read.check_heap(heap)?,
        Next::Parse(read) => read.check_heap(heap)?,
        Next::IsoGetter(read) => {
            read.enter(heap)?;
        }
        Next::IsoMethod(read) => read.enter(heap)?,
        Next::Prototype(lookup, _) => lookup.check_heap(heap)?,
    }
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => {
            heap.check_value(thrown)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(thrown)));
        }
    };
    heap.check_value(value)?;
    match next {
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
        Next::IsoMethod(_) => Ok(returned(value)),
        Next::IsoGetter(read) => invoke_iso(heap, read.enter(heap)?, value),
        Next::Prototype(lookup, time) => {
            let Some(prototype) = lookup.finish(host, budget, heap, value)? else {
                return Ok(TYPE_ERROR);
            };
            pin!(allocate(host, budget, heap, time, prototype)).await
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
            pin!(convert(host, budget, heap, conversion, value)).await
        }
    }
}

async fn convert<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut conversion: Conversion,
    mut value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let (target, time) = loop {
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
                    return step.try_map_resume(|()| {
                        heap.suspend_getter(*object)
                            .map(|read| Resume(Next::IsoGetter(read)))
                    });
                };
                return invoke_iso(heap, *object, method);
            }
            Conversion::Single(target) => {
                let time = if let Value::String(id) = value {
                    parse(heap.string(id)?)
                } else {
                    let Some(number) = to_number(host, budget, heap, value)? else {
                        return Ok(TYPE_ERROR);
                    };
                    Time::clip(number)
                };
                break (*target, time);
            }
            Conversion::Numbers(fields) => {
                let Some(number) = to_number(host, budget, heap, value)? else {
                    return Ok(TYPE_ERROR);
                };
                match fields.push(number) {
                    Update::Next(next, arg) => {
                        *fields = next;
                        value = arg;
                    }
                    Update::Construct(target, time) => break (target, time),
                    Update::Return(time) => {
                        return Ok(returned(Value::Number(time.map_or(f64::NAN, Time::number))));
                    }
                    Update::Set(receiver, time) => {
                        heap.date_write(host, budget, receiver)?
                            .set(DateValue::new(time))?;
                        return Ok(returned(Value::Number(time.map_or(f64::NAN, Time::number))));
                    }
                }
            }
        }
    };
    pin!(create(host, budget, heap, target, time)).await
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
    heap: &mut Heap<H>,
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
            resume: Resume(Next::IsoMethod(heap.suspend_getter(())?)),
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
    constructor: ObjectId,
    time: Option<Time>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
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
            pin!(allocate(host, budget, heap, time, prototype)).await
        }
        jillclimb_constructor_prototype::Step::Invoke(step) => {
            Ok(step.map_resume(|lookup| Resume(Next::Prototype(lookup, time))))
        }
    }
}

async fn allocate<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    time: Option<Time>,
    prototype: ObjectId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let id = heap.create_object(
        host,
        budget,
        ObjectKind::Date(DateValue::new(time)),
        Some(prototype),
    )?;
    Ok(returned(Value::Object(id)))
}
