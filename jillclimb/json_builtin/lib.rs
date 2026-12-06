//! ECMAScript JSON built-ins. Finish parsing before constructing an
//! unpublished batch of guest values and ordinary own data properties.

#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, JsonMethod};
use json::{Kind, Member, ParseError, Record, Text};
use policy::{Budget, Fault, Resource};
use property::Descriptor;
use value::{PropertyKey, StringId, Value};

/// Storage for JSON parse records, live only for the duration of the call.
pub trait JsonHost: HeapHost {
    type JsonBuffer: AsRef<[JsonRecord]> + AsMut<[JsonRecord]>;

    fn json_buffer(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::JsonBuffer, Self::Error>>;
}

pub type JsonRecord = Record<Value>;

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
        for record in records {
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
    budget.check(host)?;
    let value = call.arg(0);
    match method {
        JsonMethod::IsRawJson => {
            let raw = if let Value::Object(object) = value {
                matches!(heap.kind(object)?, ObjectKind::RawJson)
            } else {
                false
            };
            Ok(BuiltinStep::Return(Value::Boolean(raw)))
        }
        JsonMethod::Parse | JsonMethod::RawJson => {
            // TODO(anp) Use shared ToString when primitive coercion is available.
            let Value::String(source) = value else {
                return Err(Fault::Unsupported);
            };
            if method == JsonMethod::Parse {
                parse(host, budget, heap, source, call.arg(1)).await
            } else {
                raw(host, budget, heap, source).await
            }
        }
        // TODO(anp) Route serialization through the resumable built-in protocol.
        JsonMethod::Stringify => Err(Fault::Unsupported),
    }
}

async fn parse<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: StringId,
    reviver: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: JsonHost,
{
    let count = match json::measure(heap.string(source)?, || {
        budget.charge(host, Resource::Fuel, 1)
    }) {
        Ok(count) => count,
        Err(error) => return parse_error(error),
    };
    let (mut buffer, mut reserved) = budget
        .storage(host, count, || host.json_buffer(count))
        .await?;
    let records = buffer.as_mut();
    if records.len() != count {
        return Err(Fault::Capacity);
    }
    match json::parse(heap.string(source)?, records, || {
        reserved.charge(host, Resource::Fuel, 1)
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
    let layout = Layout::measure(host, &mut reserved, records)?;
    heap.reserve(host, &mut reserved, layout.slots, layout.units)
        .await?;
    let mut batch = heap.batch();
    let records = buffer.as_mut();
    if records.len() != count {
        return Err(Fault::Capacity);
    }
    let value = materialize(host, &mut reserved, &mut batch, source, records)?;
    reserved.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(value))
}

fn materialize<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: StringId,
    records: &mut [JsonRecord],
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    for position in 0..records.len() {
        budget.charge(host, Resource::Fuel, 1)?;
        let record = records.get_mut(position).ok_or(Fault::InvalidState)?;
        let value = match record.kind() {
            Kind::Null => Value::Null,
            Kind::Boolean(boolean) => Value::Boolean(boolean),
            Kind::Number => {
                let input = heap
                    .string(source)?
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
        let Value::Object(object) = records.get(parent).ok_or(Fault::InvalidState)?.value else {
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
    Ok(records.first().ok_or(Fault::InvalidState)?.value)
}

fn decode<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: StringId,
    text: Text,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.create_string(host, budget, text.units(), |strings, units, budget| {
        let source = strings.get(source).ok_or(Fault::InvalidState)?;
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
    source: StringId,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Err(error) = json::raw(heap.string(source)?, || {
        budget.charge(host, Resource::Fuel, 1)
    }) {
        return parse_error(error);
    }
    let name = "rawJSON";
    heap.reserve(host, budget, 3, name.len()).await?;
    let mut batch = heap.batch();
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
