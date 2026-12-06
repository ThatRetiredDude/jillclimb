//! Error constructors and generic, ordered error string conversion.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use coerce::Text;
use error_object::{Aggregate, Details};
use heap::{Heap, HeapHost, ObjectKind, Strings};
use intrinsic::{Builtin, ErrorMethod, Intrinsic, Role};
use policy::{Budget, Fault, Resource};
use value::{ObjectId, StringId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

/// Only values and the next operation are saved across guest execution.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

impl Resume {
    fn received(self, call: Call<'_>, value: Value) -> Work {
        match self.0 {
            Next::Getter(read) => read.received(call, Some(value)),
            Next::Convert(then, previous) => Work::Text(value, then, Some(previous)),
        }
    }
}

/// An aggregate needs an iterator and a variable-size native frame only
/// after all ordinary error option reads and conversions have finished.
pub enum Preparation {
    Step(CallStep<Resume>),
    Collect(Aggregate),
}

impl Preparation {
    const fn step<E>(self) -> Result<CallStep<Resume>, Fault<E>> {
        match self {
            Self::Step(step) => Ok(step),
            Self::Collect(_) => Err(Fault::InvalidState),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Getter(Read),
    Convert(AfterText, text_primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Constructor {
    prototype: ObjectId,
    flavor: Flavor,
}

impl Constructor {
    fn begin(self, call: Call<'_>) -> Work {
        if let Some(target) = call.new_target {
            Work::Read(target, Read::Prototype(self))
        } else {
            self.start(call)
        }
    }

    fn start(self, call: Call<'_>) -> Work {
        let message = match self.flavor {
            Flavor::Native => call.arg(0),
            Flavor::Aggregate => call.arg(1),
            Flavor::Suppressed => call.arg(2),
        };
        Work::Text(message, AfterText::Construct(self), None)
    }

    const fn with_cause(self, message: Option<Value>, cause: Option<Value>) -> Work {
        if matches!(self.flavor, Flavor::Aggregate) {
            Work::Collect(Aggregate::new(self.prototype, message, cause))
        } else {
            Work::Create(self.prototype, message, Details::Cause(cause))
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Flavor {
    Native,
    Suppressed,
    Aggregate,
}

#[derive(Clone, Copy, Debug)]
enum Read {
    Prototype(Constructor),
    Cause(Constructor, Option<Value>),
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
            Self::Cause(constructor, message) => constructor.with_cause(message, value),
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
            Self::Construct(constructor) => {
                let options = match constructor.flavor {
                    Flavor::Native => call.arg(1),
                    Flavor::Aggregate => call.arg(2),
                    Flavor::Suppressed => {
                        let fields = Details::Suppressed {
                            error: call.arg(0),
                            suppressed: call.arg(1),
                        };
                        return Work::Create(constructor.prototype, value, fields);
                    }
                };
                if let Value::Object(options) = options {
                    Work::Read(options, Read::Cause(constructor, value))
                } else {
                    constructor.with_cause(value, None)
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
    Collect(Aggregate),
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
        // The VM routes AggregateError through its metered frame window.
        if method == ErrorMethod::AggregateError {
            return Err(Fault::Unsupported);
        }
        Constructor {
            prototype: heap.intrinsic(prototype)?,
            flavor: if method == ErrorMethod::SuppressedError {
                Flavor::Suppressed
            } else {
                Flavor::Native
            },
        }
        .begin(call)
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
    pin!(advance(host, budget, heap, call, work)).await?.step()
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
    let work = resume.received(call, value);
    pin!(advance(host, budget, heap, call, work)).await?.step()
}

/// Read the new target's prototype, convert the message and look up the
/// cause before the caller can consult the errors iterable.
pub async fn prepare_aggregate<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    previous: Option<(Resume, Value)>,
) -> Result<Preparation, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let work = if let Some((resume, value)) = previous {
        resume.received(call, value)
    } else {
        Constructor {
            prototype: heap.intrinsic(Intrinsic::AggregateErrorPrototype)?,
            flavor: Flavor::Aggregate,
        }
        .begin(call)
    };
    pin!(advance(host, budget, heap, call, work)).await
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    mut work: Work,
) -> Result<Preparation, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = loop {
        budget.charge(host, Resource::Fuel, 1)?;
        work = match work {
            Work::Read(object, read) => {
                let value = match read.lookup(host, budget, heap, object)? {
                    Some(Get::Getter(callee)) => {
                        break CallStep::Call {
                            callee,
                            receiver: Value::Object(object),
                            args: Arguments::None,
                            resume: Resume(Next::Getter(read)),
                        };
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
                    break step.map_resume(|next| Resume(Next::Convert(then, next)));
                };
                if Text::new(value)?.is_none() {
                    break TYPE_ERROR;
                }
                then.received(call, Some(value))
            }
            Work::Create(prototype, message, fields) => {
                let id = pin!(fields.create(host, budget, heap, prototype, message)).await?;
                break CallStep::Complete(BuiltinStep::Return(Value::Object(id)));
            }
            Work::Render(name, message) => {
                let text = pin!(render(host, budget, heap, name, message)).await?;
                break CallStep::Complete(BuiltinStep::Return(Value::String(text)));
            }
            Work::Collect(input) => return Ok(Preparation::Collect(input)),
        };
    };
    Ok(Preparation::Step(step))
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
