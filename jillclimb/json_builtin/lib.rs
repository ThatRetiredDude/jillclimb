//! ECMAScript JSON built-ins. Finish parsing before constructing an
//! unpublished batch of guest values and ordinary own data properties.

#![no_std]
#![forbid(unsafe_code)]

use core::num::NonZeroUsize;
use core::pin::pin;

use call::{BuiltinStep, Call, CallStep, ErrorKind};
use coerce::Text as Source;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, JsonMethod};
use json::{Kind, Member, ParseError, Slot, Text};
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use property::Descriptor;
use value::{PropertyKey, StringId, Value};

pub use json_work::{Context, JsonHost, JsonRecord, Work, WorkScope};

const RAW: &str = "rawJSON";

/// Only the topmost active JSON call can resume using these records.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    base: usize,
    end: usize,
    next: Next,
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Input(JsonMethod, primitive::Resume),
    Revive(json_revive::Resume),
    Stringify(json_stringify::Resume),
}

/// Reserve the upper bound before beginning the batch. Interned strings and
/// duplicate property names may share already existing slots.
#[derive(Default)]
struct Layout {
    slots: usize,
    units: usize,
    longest_token: usize,
}

impl Layout {
    const fn raw() -> Self {
        Self {
            slots: 3,
            units: RAW.len(),
            longest_token: 0,
        }
    }

    fn add<E>(&mut self, slots: usize, units: usize) -> Result<(), Fault<E>> {
        self.slots = self.slots.checked_add(slots).ok_or(Fault::Overflow)?;
        self.units = self.units.checked_add(units).ok_or(Fault::Overflow)?;
        Ok(())
    }

    fn measure<H>(
        host: &H,
        budget: &mut Budget,
        records: &[JsonRecord],
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut layout = Self::default();
        for slot in records {
            let record = slot.parsed().ok_or(Fault::InvalidState)?;
            budget.charge(host, Resource::Fuel, 1)?;
            if !matches!(record.kind(), Kind::Array(_) | Kind::Object) {
                layout.longest_token = layout.longest_token.max(record.span().len());
            }
            match record.kind() {
                Kind::Array(_) | Kind::Object => layout.add(1, 0)?,
                Kind::String(text) => layout.add(1, text.units())?,
                Kind::Boolean(_) | Kind::Null | Kind::Number => {}
            }
            // One property and its key. A decimal u32 has at most ten digits.
            match record.member() {
                Member::Root => {}
                Member::Property { key, .. } => layout.add(2, key.units())?,
                Member::Element { .. } => layout.add(2, 10)?,
            }
        }
        Ok(layout)
    }
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: JsonMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: JsonHost,
{
    let mut scope = WorkScope::direct(budget);
    let (budget, work) = scope.split();
    let step = pin!(begin(host, budget, heap, work, method, call)).await?;
    if let CallStep::Complete(outcome) = step {
        Ok(outcome)
    } else {
        // The direct embedder path has no guest frame to service a callback.
        Err(Fault::Unsupported)
    }
}

/// Enter a JSON method from a guest frame.
pub async fn begin<'a, H, C>(
    context: C,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    method: JsonMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost + 'a,
    C: Into<Context<'a, H>>,
{
    let context = context.into();
    let host = context.host();
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    }
    let base = work.end();
    let mut guard = work.guard(budget, base)?;
    let (budget, work) = guard.split();
    let value = call.arg(0);
    let step = match method {
        JsonMethod::IsRawJson => {
            let raw = if let Value::Object(object) = value {
                matches!(heap.kind(object)?, ObjectKind::RawJson)
            } else {
                false
            };
            CallStep::Complete(BuiltinStep::Return(Value::Boolean(raw)))
        }
        JsonMethod::Stringify => pin!(json_stringify::stringify(
            &context, budget, heap, work, call, None
        ))
        .await?
        .map_resume(Next::Stringify),
        JsonMethod::Parse | JsonMethod::RawJson => {
            if !work.callbacks() && matches!(value, Value::Object(_)) {
                return Err(Fault::Unsupported);
            }
            let input = pin!(primitive::begin(host, budget, heap, value, Hint::String)).await?;
            pin!(converted(
                &context,
                budget,
                heap,
                work,
                method,
                call.arg(1),
                input
            ))
            .await?
        }
    };
    finish(host, guard, base, step)
}

pub async fn resume<'a, H, C>(
    context: C,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    resume: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost + 'a,
    C: Into<Context<'a, H>>,
{
    let context = context.into();
    let host = context.host();
    if work.end() != resume.end {
        return Err(Fault::InvalidState);
    }
    let mut guard = work.guard(budget, resume.base)?;
    let (budget, work) = guard.split();
    let step = match resume.next {
        Next::Input(method, next) => {
            let input = pin!(primitive::resume(host, budget, heap, next, result)).await?;
            pin!(converted(
                &context,
                budget,
                heap,
                work,
                method,
                call.arg(1),
                input
            ))
            .await?
        }
        Next::Stringify(next) => pin!(json_stringify::stringify(
            &context,
            budget,
            heap,
            work,
            call,
            Some((next, result))
        ))
        .await?
        .map_resume(Next::Stringify),
        Next::Revive(next) => pin!(json_revive::resume(host, budget, heap, work, next, result))
            .await?
            .map_resume(Next::Revive),
    };
    finish(host, guard, resume.base, step)
}

fn finish<H>(
    host: &H,
    mut guard: json_work::Guard<'_, H>,
    base: usize,
    step: CallStep<Next>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost,
{
    let (budget, work) = guard.split();
    if let CallStep::Complete(outcome) = step {
        // The host can cancel when its buffer is destroyed.
        work.truncate(budget, base)?;
        budget.check(host)?;
        return Ok(CallStep::Complete(outcome));
    }
    budget.check(host)?;
    let end = work.end();
    guard.suspend();
    Ok(step.map_resume(|next| Resume { base, end, next }))
}

async fn converted<H>(
    context: &Context<'_, H>,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    method: JsonMethod,
    reviver: Value,
    step: CallStep<primitive::Resume>,
) -> Result<CallStep<Next>, Fault<H::Error>>
where
    H: JsonHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(step.map_resume(|input| Next::Input(method, input)));
    };
    let host = context.host();
    budget.charge(host, Resource::Fuel, 1)?;
    let mut batch = None;
    let (heap, value) = if let Some(integer) = context.integer(value)? {
        // A decimal integer parses as a single number. Reserve its text
        // and the possible raw object or first reviver context together.
        let capacity = bigint_format::capacity(integer, 10)?;
        let mut layout = Layout::default();
        if method == JsonMethod::RawJson {
            layout = Layout::raw();
        } else if let Value::Object(id) = reviver
            && heap.kind(id)?.is_callable()
        {
            let (slots, units) = json_revive::capacity(capacity).ok_or(Fault::Overflow)?;
            layout.add(slots, units)?;
        }
        layout.add(1, capacity)?;
        pin!(heap.reserve(host, budget, layout.slots, layout.units)).await?;
        let heap = &mut **batch.insert(heap.batch());
        let text = bigint_format::format_in(host, budget, heap, integer, 10)?;
        (heap, Value::String(text))
    } else {
        (heap, value)
    };
    let Some(source) = Source::new(value)? else {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    };
    let interned = matches!(value, Value::String(_));
    let step = if method == JsonMethod::Parse {
        pin!(parse(host, budget, heap, work, &source, interned, reviver)).await?
    } else {
        CallStep::Complete(pin!(raw(host, budget, heap, &source, interned)).await?)
    };
    budget.check(host)?;
    // Numeric completion can discard the temporary spelling. A reviver
    // or a raw object retains the exact digits.
    if let Some(batch) = batch
        && matches!(
            step,
            CallStep::Call { .. }
                | CallStep::Forward { .. }
                | CallStep::Complete(BuiltinStep::Return(Value::Object(_)))
        )
    {
        batch.commit();
    }
    Ok(step)
}

async fn parse<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    source: &Source,
    interned: bool,
    reviver: Value,
) -> Result<CallStep<Next>, Fault<H::Error>>
where
    H: JsonHost,
{
    let count = match json::measure(source.units(heap.strings()?)?, || {
        budget.charge(host, Resource::Fuel, 1)
    }) {
        Ok(count) => count,
        Err(error) => return Ok(CallStep::Complete(parse_error(error)?)),
    };
    let range = pin!(work.extend(host, budget, count)).await?;
    let records = work.records_mut(host, budget, range.clone())?;
    match json::parse(source.units(heap.strings()?)?, records, || {
        budget.charge(host, Resource::Fuel, 1)
    }) {
        Ok(parsed) if parsed == count => {}
        Ok(_) => return Err(Fault::InvalidState),
        Err(error) => return Ok(CallStep::Complete(parse_error(error)?)),
    }
    let mut layout = Layout::measure(host, budget, records)?;
    let callback = if let Value::Object(object) = reviver
        && heap.kind(object)?.is_callable()
    {
        if !work.callbacks() {
            return Err(Fault::Unsupported);
        }
        let (slots, units) = json_revive::capacity(layout.longest_token).ok_or(Fault::Overflow)?;
        layout.add(slots, units)?;
        if !interned {
            layout.add(1, source.units(heap.strings()?)?.len())?;
        }
        Some(object)
    } else {
        None
    };
    pin!(heap.reserve(host, budget, layout.slots, layout.units)).await?;
    let mut batch = heap.batch();
    let base = range.start;
    let records = work.records_mut(host, budget, range)?;
    let value = materialize(host, budget, &mut batch, source, records)?;
    let step = if let Some(reviver) = callback {
        let text = source.intern(host, budget, &mut batch)?;
        pin!(json_revive::begin(
            host, budget, &mut batch, work, base, text, reviver
        ))
        .await?
        .map_resume(Next::Revive)
    } else {
        work.truncate(budget, base)?;
        CallStep::Complete(BuiltinStep::Return(value))
    };
    budget.check(host)?;
    batch.commit();
    Ok(step)
}

fn materialize<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: &Source,
    records: &mut [JsonRecord],
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    for position in 0..records.len() {
        budget.charge(host, Resource::Fuel, 1)?;
        let record = records
            .get_mut(position)
            .and_then(Slot::parsed_mut)
            .ok_or(Fault::InvalidState)?;
        let value = match record.kind() {
            Kind::Null => Value::Null,
            Kind::Boolean(boolean) => Value::Boolean(boolean),
            Kind::Number => {
                let input = source
                    .units(heap.strings()?)?
                    .get(record.span())
                    .ok_or(Fault::InvalidState)?;
                let number =
                    number_parse::decimal(input, || budget.charge(host, Resource::Fuel, 1))?
                        .ok_or(Fault::InvalidState)?;
                Value::Number(number)
            }
            Kind::String(text) => Value::String(decode(host, budget, heap, source, text)?),
            Kind::Array(length) => {
                let prototype = heap.intrinsic(Intrinsic::ArrayPrototype)?;
                let kind = ObjectKind::Array {
                    length,
                    writable: true,
                };
                Value::Object(heap.create_object(host, budget, kind, Some(prototype))?)
            }
            Kind::Object => {
                let prototype = heap.intrinsic(Intrinsic::ObjectPrototype)?;
                Value::Object(heap.create_object(
                    host,
                    budget,
                    ObjectKind::Ordinary,
                    Some(prototype),
                )?)
            }
        };
        record.value.initial = value;
        let (parent, key) = match record.member() {
            Member::Root => continue,
            Member::Property { parent, key } => (parent, decode(host, budget, heap, source, key)?),
            Member::Element { parent, index } => (parent, heap.intern_index(host, budget, index)?),
        };
        record.value.name = Some(key);
        if parent >= position {
            return Err(Fault::InvalidState);
        }
        let parent = records
            .get_mut(parent)
            .and_then(Slot::parsed_mut)
            .ok_or(Fault::InvalidState)?;
        let Value::Object(object) = parent.value.initial else {
            return Err(Fault::InvalidState);
        };
        let child = NonZeroUsize::new(position).ok_or(Fault::InvalidState)?;
        let previous = parent.value.last.replace(child);
        let record = records
            .get_mut(position)
            .and_then(Slot::parsed_mut)
            .ok_or(Fault::InvalidState)?;
        record.value.previous = previous;
        // Even "__proto__" denotes an own data property. Redefinition keeps
        // the first insertion position and replaces the value of a duplicate.
        if !heap.define(
            host,
            budget,
            object,
            PropertyKey::String(key),
            Descriptor::data(value).into(),
        )? {
            return Err(Fault::InvalidState);
        }
    }
    Ok(records
        .first()
        .and_then(JsonRecord::parsed)
        .ok_or(Fault::InvalidState)?
        .value
        .initial)
}

fn decode<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: &Source,
    text: Text,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.create_string(host, budget, text.units(), |strings, units, budget| {
        let source = source.units(strings)?;
        if let Err(error) = text.decode(source, units, || budget.charge(host, Resource::Fuel, 1)) {
            parse_error(error)?;
            // Syntax was already checked using the same immutable string.
            return Err(Fault::InvalidState);
        }
        Ok(text.units())
    })
}

async fn raw<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: &Source,
    interned: bool,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let units = source.units(heap.strings()?)?;
    if let Err(error) = json::raw(units, || budget.charge(host, Resource::Fuel, 1)) {
        return parse_error(error);
    }
    let mut layout = Layout::raw();
    if !interned {
        layout.add(1, units.len())?;
    }
    heap.reserve(host, budget, layout.slots, layout.units)
        .await?;
    let mut batch = heap.batch();
    let source = source.intern(host, budget, &mut batch)?;
    let key = batch.intern_str(host, budget, RAW)?;
    let object = batch.create_object(host, budget, ObjectKind::RawJson, None)?;
    let property = Descriptor {
        configurable: false,
        enumerable: true,
        kind: property::Kind::Data {
            value: Value::String(source),
            writable: false,
        },
    };
    if !batch.define(
        host,
        budget,
        object,
        PropertyKey::String(key),
        property.into(),
    )? {
        return Err(Fault::InvalidState);
    }
    batch.prevent_extensions(host, budget, object)?;
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(object)))
}

fn parse_error<E>(error: ParseError<Fault<E>>) -> Result<BuiltinStep, Fault<E>> {
    match error {
        ParseError::Syntax(_) => Ok(BuiltinStep::Error(ErrorKind::Syntax)),
        ParseError::Overflow => Err(Fault::Overflow),
        ParseError::Capacity => Err(Fault::Capacity),
        ParseError::Interrupted(fault) => Err(fault),
    }
}
