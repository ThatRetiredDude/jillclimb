//! ECMA-262 `GetTemplateObject` for a verified site in retained code.

#![no_std]
#![forbid(unsafe_code)]

use bytecode::{Constant, ConstantId, Instruction, Program, Target, Text};
use heap::{Heap, HeapHost, ObjectKind, TemplateSite};
use intrinsic::Intrinsic;
use policy::{Budget, Fault, Host, Resource};
use programs::CodeId;
use property::Partial;
use value::{ObjectId, PropertyKey, Value};

struct Parts<'a, B> {
    program: &'a Program<B>,
    first: ConstantId,
    count: u32,
}

impl<B: AsRef<[u8]>> Parts<'_, B> {
    fn pair<E>(&self, index: u32) -> Result<(Option<Text>, Text), Fault<E>> {
        let offset = index.checked_mul(2).ok_or(Fault::Overflow)?;
        let first = self.first.0.checked_add(offset).ok_or(Fault::Overflow)?;
        let second = first.checked_add(1).ok_or(Fault::Overflow)?;
        let cooked = match self.program.constant(ConstantId(first)) {
            Some(Constant::String(text)) => Some(text),
            Some(Constant::Undefined) => None,
            _ => return Err(Fault::InvalidState),
        };
        let Some(Constant::String(raw)) = self.program.constant(ConstantId(second)) else {
            return Err(Fault::InvalidState);
        };
        Ok((cooked, raw))
    }

    fn capacity<H>(&self, host: &H, budget: &mut Budget) -> Result<(usize, usize), Fault<H::Error>>
    where
        H: Host,
    {
        // Two arrays, the raw property and key, and the template map entry.
        let mut slots = 5usize;
        let mut units = "raw".len();
        for index in 0..self.count {
            budget.charge(host, Resource::Fuel, 1)?;
            let (cooked, raw) = self.pair(index)?;
            slots = slots.checked_add(2).ok_or(Fault::Overflow)?;
            for text in cooked.into_iter().chain([raw]) {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
                let len = usize::try_from(text.len).map_err(|_| Fault::Overflow)?;
                units = units.checked_add(len).ok_or(Fault::Overflow)?;
            }
            // Single UTF-16 units already have implicit string handles.
            if index >= 10 {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
                let digits = index.checked_ilog10().ok_or(Fault::InvalidState)?;
                let digits = usize::try_from(digits).map_err(|_| Fault::Overflow)?;
                units = units.checked_add(digits).ok_or(Fault::Overflow)?;
                units = units.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        Ok((slots, units))
    }

    fn publish<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        site: TemplateSite,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let prototype = Some(heap.intrinsic(Intrinsic::ArrayPrototype)?);
        let kind = ObjectKind::Array {
            length: self.count,
            writable: false,
        };
        let mut batch = heap.batch();
        let cooked = batch.create_object(host, budget, kind, prototype)?;
        let raw = batch.create_object(host, budget, kind, prototype)?;
        for index in 0..self.count {
            let key = PropertyKey::String(batch.intern_index(host, budget, index)?);
            let (value, source) = self.pair(index)?;
            for (object, text) in [(cooked, value), (raw, Some(source))] {
                let value = if let Some(text) = text {
                    let units = self.program.text(text).ok_or(Fault::InvalidState)?;
                    Value::String(batch.intern_iter(host, budget, units)?)
                } else {
                    Value::Undefined
                };
                let descriptor = Partial {
                    enumerable: Some(true),
                    ..Partial::value(value)
                };
                if !batch.define(host, budget, object, key, descriptor)? {
                    return Err(Fault::InvalidState);
                }
            }
        }
        let key = PropertyKey::String(batch.intern_str(host, budget, "raw")?);
        if !batch.define(
            host,
            budget,
            cooked,
            key,
            Partial::value(Value::Object(raw)),
        )? {
            return Err(Fault::InvalidState);
        }
        // All own properties, including length, are non-writable and non-configurable.
        batch.prevent_extensions(host, budget, raw)?;
        batch.prevent_extensions(host, budget, cooked)?;
        batch.commit_template(host, budget, site, cooked)?;
        Ok(cooked)
    }
}

/// The caller supplies the realm's retained id for this exact program.
/// Identical text at separate sites never shares a template object.
pub async fn get<H, B>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    program: &Program<B>,
    id: CodeId,
    target: Target,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
    B: AsRef<[u8]>,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let Some(Instruction::Template { first, count, .. }) = program.instruction(target) else {
        return Err(Fault::InvalidState);
    };
    let site = TemplateSite {
        program: id.0,
        target: target.0,
    };
    if let Some(object) = heap.template(host, budget, site)? {
        return Ok(object);
    }
    let parts = Parts {
        program,
        first,
        count,
    };
    let (slots, units) = parts.capacity(host, budget)?;
    heap.reserve(host, budget, slots, units).await?;
    parts.publish(host, budget, heap, site)
}
