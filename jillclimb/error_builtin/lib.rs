//! Error constructors and generic, ordered error string conversion.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use coerce::Text;
use error_object::Details;
use heap::{Heap, HeapHost, ObjectKind, Strings};
use intrinsic::{Builtin, ErrorMethod, Role};
use policy::{Budget, Fault, Resource};
use value::{ObjectId, StringId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

/// Only values and the next operation are saved across guest execution.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Getter(Read),
    Convert(AfterText, text_primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Constructor {
    prototype: ObjectId,
    suppressed: bool,
}

impl Constructor {
    fn start(self, call: Call<'_>) -> Work {
        let message = call.arg(if self.suppressed { 2 } else { 0 });
        Work::Text(message, AfterText::Construct(self), None)
    }
}

#[derive(Clone, Copy, Debug)]
enum Read {
    Prototype(Constructor),
    Cause(ObjectId, Option<Value>),
    Name(ObjectId),
    Message(Option<Value>),
}

impl Read {
    fn lookup<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        object: ObjectId,
    ) -> Result<Option<Get>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let key: &[u16] = match self {
            Self::Prototype(_) => &b"prototype".map(u16::from),
            Self::Cause(..) => &b"cause".map(u16::from),
            Self::Name(_) => &b"name".map(u16::from),
            Self::Message(_) => &b"message".map(u16::from),
        };
        access::lookup_named(host, budget, heap, object, key)
    }

    fn received(self, call: Call<'_>, value: Option<Value>) -> Work {
        match self {
            Self::Prototype(mut constructor) => {
                if let Some(Value::Object(prototype)) = value {
                    constructor.prototype = prototype;
                }
                constructor.start(call)
            }
            Self::Cause(prototype, message) => {
                Work::Create(prototype, message, Details::Cause(value))
            }
            Self::Name(object) => Work::Text(
                value.unwrap_or(Value::Undefined),
                AfterText::Name(object),
                None,
            ),
            Self::Message(name) => Work::Text(
                value.unwrap_or(Value::Undefined),
                AfterText::Message(name),
                None,
            ),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum AfterText {
    Construct(Constructor),
    Name(ObjectId),
    Message(Option<Value>),
}

impl AfterText {
    fn received(self, call: Call<'_>, value: Option<Value>) -> Work {
        match self {
            Self::Construct(Constructor {
                prototype,
                suppressed,
            }) => {
                if suppressed {
                    let fields = Details::Suppressed {
                        error: call.arg(0),
                        suppressed: call.arg(1),
                    };
                    Work::Create(prototype, value, fields)
                } else if let Value::Object(options) = call.arg(1) {
                    Work::Read(options, Read::Cause(prototype, value))
                } else {
                    Work::Create(prototype, value, Details::Cause(None))
                }
            }
            Self::Name(object) => Work::Read(object, Read::Message(value)),
            Self::Message(name) => Work::Render(name, value),
        }
    }
}

enum Work {
    Read(ObjectId, Read),
    Text(Value, AfterText, Option<text_primitive::Resume>),
    Create(ObjectId, Option<Value>, Details),
    Render(Option<Value>, Option<Value>),
}

/// Dispatch on internal identity. All ordinary and native error constructors
/// are also callable without `new`. The VM checks the new target's eligibility.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ErrorMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let work = if let Role::Constructor { prototype, .. } = Builtin::Error(method).definition().role
    {
        // TODO(anp) Collect AggregateError inputs using the shared iterator protocol.
        if method == ErrorMethod::AggregateError {
            return Err(Fault::Unsupported);
        }
        let constructor = Constructor {
            prototype: heap.intrinsic(prototype)?,
            suppressed: method == ErrorMethod::SuppressedError,
        };
        if let Some(target) = call.new_target {
            Work::Read(target, Read::Prototype(constructor))
        } else {
            constructor.start(call)
        }
    } else if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    } else if method == ErrorMethod::IsError {
        let branded =
            matches!(call.arg(0), Value::Object(id) if heap.kind(id)? == ObjectKind::Error);
        budget.check(host)?;
        return Ok(CallStep::Complete(BuiltinStep::Return(Value::Boolean(
            branded,
        ))));
    } else if method == ErrorMethod::ToString {
        let Value::Object(object) = call.receiver else {
            return Ok(TYPE_ERROR);
        };
        Work::Read(object, Read::Name(object))
    } else {
        return Err(Fault::InvalidState);
    };
    pin!(advance(host, budget, heap, call, work)).await
}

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
        Err(thrown) => return Ok(CallStep::Complete(BuiltinStep::Throw(thrown))),
    };
    let work = match resume.0 {
        Next::Getter(read) => read.received(call, Some(value)),
        Next::Convert(then, previous) => Work::Text(value, then, Some(previous)),
    };
    pin!(advance(host, budget, heap, call, work)).await
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    mut work: Work,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
        work = match work {
            Work::Read(object, read) => {
                let value = match read.lookup(host, budget, heap, object)? {
                    Some(Get::Getter(callee)) => {
                        return Ok(CallStep::Call {
                            callee,
                            receiver: Value::Object(object),
                            args: Arguments::None,
                            resume: Resume(Next::Getter(read)),
                        });
                    }
                    Some(Get::Value(value)) => Some(value),
                    None => None,
                };
                read.received(call, value)
            }
            // An initially absent value selects a default. A conversion
            // method that returns undefined instead spells "undefined".
            Work::Text(Value::Undefined, then, None) => then.received(call, None),
            Work::Text(value, then, previous) => {
                let step = if let Some(previous) = previous {
                    pin!(text_primitive::resume(
                        host,
                        budget,
                        heap,
                        previous,
                        Ok(value)
                    ))
                    .await?
                } else {
                    pin!(text_primitive::begin(host, budget, heap, value)).await?
                };
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    return Ok(step.map_resume(|next| Resume(Next::Convert(then, next))));
                };
                if Text::new(value)?.is_none() {
                    return Ok(TYPE_ERROR);
                }
                then.received(call, Some(value))
            }
            Work::Create(prototype, message, fields) => {
                let id = pin!(fields.create(host, budget, heap, prototype, message)).await?;
                return Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(id))));
            }
            Work::Render(name, message) => {
                let text = pin!(render(host, budget, heap, name, message)).await?;
                return Ok(CallStep::Complete(BuiltinStep::Return(Value::String(text))));
            }
        };
    }
}

fn spelling<E>(value: Option<Value>) -> Result<Option<Text>, Fault<E>> {
    if let Some(value) = value {
        return Ok(Some(Text::new(value)?.ok_or(Fault::InvalidState)?));
    }
    Ok(None)
}

fn units<'a, E>(
    text: Option<&'a Text>,
    strings: Strings<'a>,
    fallback: &'a [u16],
) -> Result<&'a [u16], Fault<E>> {
    if let Some(text) = text {
        return text.units(strings);
    }
    Ok(fallback)
}

async fn render<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    name: Option<Value>,
    message: Option<Value>,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    let first = spelling(name)?;
    let second = spelling(message)?;
    let default = b"Error".map(u16::from);
    let strings = heap.strings()?;
    let n = units(first.as_ref(), strings, &default)?.len();
    let m = units(second.as_ref(), strings, &[])?.len();
    budget.check(host)?;
    if n == 0
        && let Some(Value::String(id)) = message
    {
        return Ok(id);
    }
    if m == 0
        && let Some(Value::String(id)) = name
    {
        return Ok(id);
    }
    let separator: &[u16] = if n == 0 || m == 0 { &[] } else { &[58, 32] };
    let total = n
        .checked_add(m)
        .and_then(|size| size.checked_add(separator.len()))
        .ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, 1, total)).await?;
    let mut batch = heap.batch();
    let id = batch.create_string(host, budget, total, |strings, output, budget| {
        let name = units(first.as_ref(), strings, &default)?;
        let msg = units(second.as_ref(), strings, &[])?;
        let mut at = output.iter_mut();
        for text in [name, separator, msg] {
            for &unit in text {
                budget.charge(host, Resource::Fuel, 1)?;
                *at.next().ok_or(Fault::Capacity)? = unit;
            }
        }
        if at.next().is_some() {
            return Err(Fault::InvalidState);
        }
        Ok(total)
    })?;
    budget.check(host)?;
    batch.commit();
    Ok(id)
}
