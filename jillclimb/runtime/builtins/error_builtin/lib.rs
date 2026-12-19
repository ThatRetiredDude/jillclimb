//! Error constructors and generic, ordered error string conversion.
#![no_std]

use core::convert::Infallible;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_error_object::{Aggregate, Details};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter, Strings};
use jillclimb_intrinsic::{Builtin, ErrorMethod, Intrinsic, Role};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Ordinary calls carry an uninhabited collection marker. Only aggregate
/// options can carry the marker through guest calls to a collection request.
#[derive(Clone, Copy, Debug)]
pub struct Resume<A = Infallible>(PendingGetter<Next<A>>);

/// Only the aggregate constructor uses a metered collection frame.
#[derive(Clone, Copy, Debug)]
pub struct Collection(Value);

impl Collection {
    pub const fn iterable(self) -> Value {
        self.0
    }
}

/// A callback can provide a result only for the captured constructor.
pub enum AggregateInput<'a> {
    Start(Call<'a>),
    Reply(Resume<Collection>, Result<Value, Value>),
}

/// An aggregate needs an iterator and a variable-size native frame only
/// after all ordinary error option reads and conversions have finished.
pub enum Preparation<A: Copy = Collection> {
    Step(CallStep<Resume<A>>),
    Collect(A, Aggregate),
}

impl Preparation<Infallible> {
    const fn step(self) -> CallStep<Resume> {
        match self {
            Self::Step(step) => step,
            Self::Collect(never, _) => match never {},
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Next<A> {
    Prototype(jillclimb_constructor_prototype::Lookup, Flavor<A>, Value),
    Property(Read<A>),
    Convert(AfterText<A>, jillclimb_text_primitive::Resume),
}

impl<A: Copy> Next<A> {
    const fn received<E>(self, value: Value) -> Result<Work<A>, Fault<E>> {
        match self {
            Self::Prototype(lookup, flavor, message) => {
                Ok(Work::Received(lookup, flavor, message, value))
            }
            Self::Property(read) => read.received(value),
            Self::Convert(then, previous) => Ok(Work::Text(value, then, Some(previous))),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Constructor<A> {
    prototype: ObjectId,
    collection: Option<A>,
}

impl<A: Copy> Constructor<A> {
    const fn with_cause(self, message: Option<Value>, cause: Option<Value>) -> Work<A> {
        if let Some(marker) = self.collection {
            Work::Collect(marker, Aggregate::new(self.prototype, message, cause))
        } else {
            Work::Create(self.prototype, message, Details::Cause(cause))
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Flavor<A> {
    Options(Option<A>, Value),
    Suppressed(Value, Value),
}

#[derive(Clone, Copy, Debug)]
enum Read<A> {
    HasCause(ObjectId, Constructor<A>, Option<Value>),
    Cause(ObjectId, Constructor<A>, Option<Value>),
    Name(ObjectId),
    Message(ObjectId, Option<Value>),
}

impl<A: Copy> Read<A> {
    async fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let cause = b"cause".map(u16::from);
        let (object, name): (ObjectId, &[u16]) = match self {
            Self::HasCause(id, ..) => {
                return pin!(jillclimb_proxy_trap::has_named(
                    host, budget, heap, id, &cause
                ))
                .await;
            }
            Self::Cause(id, ..) => (id, &cause),
            Self::Name(id) => (id, &b"name".map(u16::from)),
            Self::Message(id, _) => (id, &b"message".map(u16::from)),
        };
        pin!(jillclimb_proxy_trap::read_named(
            host, budget, heap, object, name
        ))
        .await
    }

    const fn received<E>(self, value: Value) -> Result<Work<A>, Fault<E>> {
        let next = match self {
            Self::HasCause(id, constructor, message) => {
                let Value::Boolean(present) = value else {
                    return Err(Fault::InvalidState);
                };
                if present {
                    // A has trap can change the options or their prototype.
                    // Resolve the read again from the original receiver.
                    Work::Read(Self::Cause(id, constructor, message))
                } else {
                    constructor.with_cause(message, None)
                }
            }
            Self::Cause(_, constructor, message) => constructor.with_cause(message, Some(value)),
            Self::Name(id) => Work::Text(value, AfterText::Name(id), None),
            Self::Message(_, name) => Work::Text(value, AfterText::Message(name), None),
        };
        Ok(next)
    }
}

#[derive(Clone, Copy, Debug)]
enum AfterText<A> {
    Construct(ObjectId, Flavor<A>),
    Name(ObjectId),
    Message(Option<Value>),
}

impl<A: Copy> AfterText<A> {
    const fn received(self, value: Option<Value>) -> Work<A> {
        match self {
            Self::Construct(prototype, Flavor::Suppressed(error, suppressed)) => {
                Work::Create(prototype, value, Details::Suppressed { error, suppressed })
            }
            Self::Construct(prototype, Flavor::Options(collection, options)) => {
                let constructor = Constructor {
                    prototype,
                    collection,
                };
                if let Value::Object(options) = options {
                    Work::Read(Read::HasCause(options, constructor, value))
                } else {
                    constructor.with_cause(value, None)
                }
            }
            Self::Name(object) => Work::Read(Read::Message(object, value)),
            Self::Message(name) => Work::Render(name, value),
        }
    }
}

enum Work<A> {
    Prototype(Intrinsic, Flavor<A>, Value, Option<ObjectId>),
    Received(
        jillclimb_constructor_prototype::Lookup,
        Flavor<A>,
        Value,
        Value,
    ),
    Read(Read<A>),
    Text(
        Value,
        AfterText<A>,
        Option<jillclimb_text_primitive::Resume>,
    ),
    Create(ObjectId, Option<Value>, Details),
    Render(Option<Value>, Option<Value>),
    Collect(A, Aggregate),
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
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let work = if let Role::Constructor { prototype, .. } = Builtin::Error(method).definition().role
    {
        // The VM routes AggregateError through its metered frame window.
        if method == ErrorMethod::AggregateError {
            return Err(Fault::Unsupported);
        }
        let (flavor, message) = if method == ErrorMethod::SuppressedError {
            (Flavor::Suppressed(call.arg(0), call.arg(1)), call.arg(2))
        } else {
            (Flavor::Options(None, call.arg(1)), call.arg(0))
        };
        Work::Prototype(prototype, flavor, message, call.new_target)
    } else if call.new_target.is_some() {
        return Ok(CallStep::Complete(TYPE_ERROR));
    } else if method == ErrorMethod::IsError {
        let branded =
            matches!(call.arg(0), Value::Object(id) if heap.kind(id)? == ObjectKind::Error);
        budget.check(host)?;
        return Ok(CallStep::Complete(BuiltinStep::Return(Value::Boolean(
            branded,
        ))));
    } else if method == ErrorMethod::ToString {
        let Value::Object(object) = call.receiver else {
            return Ok(CallStep::Complete(TYPE_ERROR));
        };
        Work::Read(Read::Name(object))
    } else {
        return Err(Fault::InvalidState);
    };
    Ok(pin!(advance(host, budget, heap, work)).await?.step())
}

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
    let resume = resume.0.enter(heap)?;
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => return Ok(CallStep::Complete(BuiltinStep::Throw(thrown))),
    };
    let work = resume.received(value)?;
    Ok(pin!(advance(host, budget, heap, work)).await?.step())
}

/// Read the new target's prototype, convert the message and look up the
/// cause before the caller can consult the errors iterable.
pub async fn prepare_aggregate<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    input: AggregateInput<'_>,
) -> Result<Preparation, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let work = match input {
        AggregateInput::Start(call) => {
            budget.charge_fuel(host, 1).await?;
            Work::Prototype(
                Intrinsic::AggregateErrorPrototype,
                Flavor::Options(Some(Collection(call.arg(0))), call.arg(2)),
                call.arg(1),
                call.new_target,
            )
        }
        AggregateInput::Reply(next, result) => {
            let next = next.0.enter(heap)?;
            budget.check(host)?;
            let value = match result {
                Ok(value) => value,
                Err(error) => {
                    return Ok(Preparation::Step(CallStep::Complete(BuiltinStep::Throw(
                        error,
                    ))));
                }
            };
            budget.charge_fuel(host, 1).await?;
            next.received(value)?
        }
    };
    pin!(advance(host, budget, heap, work)).await
}

async fn advance<H, A>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut work: Work<A>,
) -> Result<Preparation<A>, Fault<H::Error>>
where
    H: HeapHost,
    A: Copy + Send,
{
    let step = loop {
        budget.charge_fuel(host, 1).await?;
        work = match work {
            Work::Prototype(default, flavor, message, target) => {
                let prototype = if let Some(target) = target {
                    match pin!(jillclimb_constructor_prototype::begin(
                        host, budget, heap, target, default
                    ))
                    .await?
                    {
                        jillclimb_constructor_prototype::Step::Ready(id) => id,
                        jillclimb_constructor_prototype::Step::Invoke(step) => {
                            break step
                                .map_resume(|lookup| Next::Prototype(lookup, flavor, message));
                        }
                    }
                } else {
                    // Without new, the active built-in has an immutable prototype.
                    heap.intrinsic(default)?
                };
                Work::Text(message, AfterText::Construct(prototype, flavor), None)
            }
            Work::Received(lookup, flavor, message, value) => {
                let Some(prototype) = lookup.finish(host, budget, heap, value)? else {
                    break CallStep::Complete(TYPE_ERROR);
                };
                Work::Text(message, AfterText::Construct(prototype, flavor), None)
            }
            Work::Read(read) => {
                let step = pin!(read.begin(host, budget, heap)).await?;
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    break step.map_resume(|()| Next::Property(read));
                };
                read.received(value)?
            }
            // An initially absent value selects a default. A conversion
            // method that returns undefined instead spells "undefined".
            Work::Text(Value::Undefined, then, None) => then.received(None),
            Work::Text(value, then, previous) => {
                let step = if let Some(previous) = previous {
                    pin!(jillclimb_text_primitive::resume(
                        host,
                        budget,
                        heap,
                        previous,
                        Ok(value)
                    ))
                    .await?
                } else {
                    pin!(jillclimb_text_primitive::begin(host, budget, heap, value)).await?
                };
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    break step.map_resume(|next| Next::Convert(then, next));
                };
                if Text::new(value)?.is_none() {
                    break CallStep::Complete(TYPE_ERROR);
                }
                then.received(Some(value))
            }
            Work::Create(prototype, message, fields) => {
                let id = pin!(fields.create(host, budget, heap, prototype, message)).await?;
                break CallStep::Complete(BuiltinStep::Return(Value::Object(id)));
            }
            Work::Render(name, message) => {
                let text = pin!(render(host, budget, heap, name, message)).await?;
                break CallStep::Complete(BuiltinStep::Return(Value::String(text)));
            }
            Work::Collect(marker, input) => return Ok(Preparation::Collect(marker, input)),
        };
    };
    let next = match step {
        CallStep::Complete(result) => return Ok(Preparation::Step(CallStep::Complete(result))),
        CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
    };
    let pending = heap.suspend_getter(next)?;
    Ok(Preparation::Step(step.map_resume(|_| Resume(pending))))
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
