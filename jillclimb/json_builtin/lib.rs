//! ECMAScript JSON built-ins. Finish parsing before constructing an
//! unpublished batch of guest values and ordinary own data properties.

#![no_std]
#![forbid(unsafe_code)]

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

pub use json_work::{JsonHost, JsonRecord, Work, WorkScope};

/// Conversion of the first argument can invoke a getter or a guest function.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    method: JsonMethod,
    input: primitive::Resume,
}

/// Reserve the upper bound before beginning the batch. Interned strings and
/// duplicate property names may share already existing slots.
#[derive(Default)]
struct Layout {
    slots: usize,
    units: usize,
}

impl Layout {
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
    let mut scope = WorkScope::new(budget);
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
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    method: JsonMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    }
    let mut guard = work.guard(budget, work.end())?;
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
        JsonMethod::Stringify => {
            let result = pin!(json_stringify::stringify(host, budget, heap, work, call)).await?;
            CallStep::Complete(result)
        }
        JsonMethod::Parse | JsonMethod::RawJson => {
            let input = pin!(primitive::begin(host, budget, heap, value, Hint::String)).await?;
            pin!(converted(
                host,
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
    budget.check(host)?;
    if !matches!(step, CallStep::Complete(_)) {
        guard.suspend();
    }
    Ok(step)
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    resume: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost,
{
    let mut guard = work.guard(budget, work.end())?;
    let (budget, work) = guard.split();
    let input = pin!(primitive::resume(host, budget, heap, resume.input, result)).await?;
    let step = pin!(converted(
        host,
        budget,
        heap,
        work,
        resume.method,
        call.arg(1),
        input
    ))
    .await?;
    budget.check(host)?;
    if !matches!(step, CallStep::Complete(_)) {
        guard.suspend();
    }
    Ok(step)
}

async fn converted<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    method: JsonMethod,
    reviver: Value,
    step: CallStep<primitive::Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(step.map_resume(|input| Resume { method, input }));
    };
    budget.charge(host, Resource::Fuel, 1)?;
    let Some(source) = Source::new(value)? else {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    };
    let outcome = if method == JsonMethod::Parse {
        pin!(parse(host, budget, heap, work, &source, reviver)).await?
    } else {
        let interned = matches!(value, Value::String(_));
        pin!(raw(host, budget, heap, &source, interned)).await?
    };
    Ok(CallStep::Complete(outcome))
}

async fn parse<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    source: &Source,
    reviver: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: JsonHost,
{
    let count = match json::measure(source.units(heap.strings()?)?, || {
        budget.charge(host, Resource::Fuel, 1)
    }) {
        Ok(count) => count,
        Err(error) => return parse_error(error),
    };
    let range = pin!(work.extend(host, budget, count)).await?;
    let records = work.records_mut(host, budget, range.clone())?;
    match json::parse(source.units(heap.strings()?)?, records, || {
        budget.charge(host, Resource::Fuel, 1)
    }) {
        Ok(parsed) if parsed == count => {}
        Ok(_) => return Err(Fault::InvalidState),
        Err(error) => return parse_error(error),
    }
    // TODO(anp) InternalizeJSONProperty needs resumable guest calls.
    if let Value::Object(object) = reviver
        && heap.kind(object)?.is_callable()
    {
        return Err(Fault::Unsupported);
    }
    let layout = Layout::measure(host, budget, records)?;
    heap.reserve(host, budget, layout.slots, layout.units)
        .await?;
    let mut batch = heap.batch();
    let records = work.records_mut(host, budget, range)?;
    let value = materialize(host, budget, &mut batch, source, records)?;
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(value))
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
        record.value = value;
        let (parent, key) = match record.member() {
            Member::Root => continue,
            Member::Property { parent, key } => (parent, decode(host, budget, heap, source, key)?),
            Member::Element { parent, index } => (parent, heap.intern_index(host, budget, index)?),
        };
        let Value::Object(object) = records
            .get(parent)
            .and_then(JsonRecord::parsed)
            .ok_or(Fault::InvalidState)?
            .value
        else {
            return Err(Fault::InvalidState);
        };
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
        .value)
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
    let name = "rawJSON";
    let mut layout = Layout {
        slots: 3,
        units: name.len(),
    };
    if !interned {
        layout.add(1, units.len())?;
    }
    heap.reserve(host, budget, layout.slots, layout.units)
        .await?;
    let mut batch = heap.batch();
    let source = source.intern(host, budget, &mut batch)?;
    let key = batch.intern_str(host, budget, name)?;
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
