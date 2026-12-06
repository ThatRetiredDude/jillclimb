//! Atomic creation of ECMAScript error objects after all guest callbacks.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use coerce::Text;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use policy::{Budget, Fault, Resource};
use property::Descriptor;
use value::{ObjectId, PropertyKey, Value};

/// Extra, non-enumerable data properties in their creation order.
#[derive(Clone, Copy, Debug)]
pub enum Details {
    Cause(Option<Value>),
    Suppressed { error: Value, suppressed: Value },
}

impl Details {
    /// `message` is absent or a primitive eligible for `ToString`.
    /// A previously stored string does not require another copy.
    pub async fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        prototype: ObjectId,
        message: Option<Value>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        heap.kind(prototype)?;
        let mut slots = 1usize;
        let mut units = 0usize;
        let mut text = None;
        if let Some(value) = message {
            heap.check_value(value)?;
            let spelling = Text::new(value)?.ok_or(Fault::InvalidState)?;
            slots = 3;
            units = "message".len();
            if !matches!(value, Value::String(_)) {
                slots = 4;
                units = units
                    .checked_add(spelling.units(heap.strings()?)?.len())
                    .ok_or(Fault::Overflow)?;
            }
            text = Some(spelling);
        }
        let fields = match self {
            Self::Cause(cause) => [cause.map(|value| ("cause", value)), None],
            Self::Suppressed { error, suppressed } => {
                [Some(("error", error)), Some(("suppressed", suppressed))]
            }
        };
        for (key, value) in fields.into_iter().flatten() {
            heap.check_value(value)?;
            slots = slots.checked_add(2).ok_or(Fault::Overflow)?;
            units = units.checked_add(key.len()).ok_or(Fault::Overflow)?;
        }
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let object = batch.create_object(host, budget, ObjectKind::Error, Some(prototype))?;
        if let Some(text) = text {
            let message = text.intern(host, budget, &mut batch)?;
            define(
                host,
                budget,
                &mut batch,
                object,
                "message",
                Value::String(message),
            )?;
        }
        for (key, value) in fields.into_iter().flatten() {
            define(host, budget, &mut batch, object, key, value)?;
        }
        budget.check(host)?;
        batch.commit();
        Ok(object)
    }
}

/// Disposal may combine two throws even if guest code replaced the
/// global `SuppressedError` constructor. No guest property is consulted.
pub async fn suppressed<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    error: Value,
    suppressed: Value,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(Intrinsic::SuppressedErrorPrototype)?;
    let details = Details::Suppressed { error, suppressed };
    pin!(details.create(host, budget, heap, prototype, None)).await
}

fn define<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    key: &str,
    value: Value,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    let key = PropertyKey::String(heap.intern_str(host, budget, key)?);
    let property = Descriptor {
        enumerable: false,
        ..Descriptor::data(value)
    };
    if !heap.define(host, budget, object, key, property.into())? {
        return Err(Fault::InvalidState);
    }
    Ok(())
}
