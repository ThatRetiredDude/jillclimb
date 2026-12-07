//! Atomic creation of ECMAScript error objects after all guest callbacks.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, Value};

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
        pin!(self.publish(host, budget, heap, prototype, message, None)).await
    }

    async fn publish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        prototype: ObjectId,
        message: Option<Value>,
        errors: Option<&[Value]>,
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
        if let Some(errors) = errors {
            let (items, digits) =
                jillclimb_array_like::list_capacity(errors.len()).ok_or(Fault::Overflow)?;
            slots = slots
                .checked_add(items)
                .and_then(|size| size.checked_add(2))
                .ok_or(Fault::Overflow)?;
            units = units
                .checked_add(digits)
                .and_then(|size| size.checked_add("errors".len()))
                .ok_or(Fault::Overflow)?;
            for &error in errors {
                budget.charge(host, Resource::Fuel, 1)?;
                heap.check_value(error)?;
            }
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
        if let Some(errors) = errors {
            let list = jillclimb_array_like::array_from_list(host, budget, &mut batch, errors)?;
            define(
                host,
                budget,
                &mut batch,
                object,
                "errors",
                Value::Object(list),
            )?;
        }
        budget.check(host)?;
        batch.commit();
        Ok(object)
    }
}

/// Properties captured before the errors iterable is opened.
#[derive(Clone, Copy, Debug)]
pub struct Aggregate {
    prototype: ObjectId,
    message: Option<Value>,
    cause: Option<Value>,
}

impl Aggregate {
    pub const fn new(prototype: ObjectId, message: Option<Value>, cause: Option<Value>) -> Self {
        Self {
            prototype,
            message,
            cause,
        }
    }

    /// Copy the collected values from the native frame into a fresh guest
    /// array in the same transaction as the error and its own properties.
    pub async fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        errors: &[Value],
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        pin!(Details::Cause(self.cause).publish(
            host,
            budget,
            heap,
            self.prototype,
            self.message,
            Some(errors)
        ))
        .await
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
