//! Atomic creation of ECMAScript error objects after all guest callbacks.
#![no_std]

use core::pin::pin;

use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, Render};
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
        pin!(self.publish(
            host,
            budget,
            heap,
            prototype,
            message.map(Message::Guest),
            None
        ))
        .await
    }

    async fn publish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        prototype: ObjectId,
        message: Option<Message<'_, Value>>,
        errors: Option<&[Value]>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let plan = Plan::new(host, budget, heap, prototype, message, self, errors)?;
        let (slots, units) = plan.capacity(host, budget, heap)?;
        pin!(heap.reserve(host, budget, slots, units)).await?;
        plan.commit(host, budget, heap)
    }
}

/// Keep the prepared object and message sizes with their properties.
/// Only handles and private spellings survive a heap reservation.
struct Plan<'a> {
    prototype: ObjectId,
    text: Option<Message<'a, Text>>,
    fields: [Option<(&'static str, Value)>; 2],
    errors: Option<&'a [Value]>,
    base_slots: usize,
    base_units: usize,
}

impl<'a> Plan<'a> {
    fn new<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        prototype: ObjectId,
        message: Option<Message<'a, Value>>,
        details: Details,
        errors: Option<&'a [Value]>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        heap.kind(prototype)?;
        let mut slots = 1usize;
        let mut units = 0usize;
        let mut text = None;
        if let Some(message) = message {
            let (prepared, length) = match message {
                Message::Guest(value) => {
                    heap.check_value(value)?;
                    let spelling = Text::new(value)?.ok_or(Fault::InvalidState)?;
                    let length = if matches!(value, Value::String(_)) {
                        None
                    } else {
                        Some(spelling.units(heap.strings()?)?.len())
                    };
                    (Message::Guest(spelling), length)
                }
                Message::Diagnostic(detail) => (Message::Diagnostic(detail), Some(detail.len())),
            };
            slots = 3;
            units = "message".len();
            if let Some(length) = length {
                slots = 4;
                units = units.checked_add(length).ok_or(Fault::Overflow)?;
            }
            text = Some(prepared);
        }
        let fields = match details {
            Details::Cause(cause) => [cause.map(|value| ("cause", value)), None],
            Details::Suppressed { error, suppressed } => {
                [Some(("error", error)), Some(("suppressed", suppressed))]
            }
        };
        Ok(Self {
            prototype,
            text,
            fields,
            errors,
            base_slots: slots,
            base_units: units,
        })
    }

    /// Count the remaining properties after message conversion returns.
    /// The two phases can reuse native stack space for typed host errors.
    fn capacity<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<(usize, usize), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut slots = self.base_slots;
        let mut units = self.base_units;
        for (key, value) in self.fields.into_iter().flatten() {
            heap.check_value(value)?;
            slots = slots.checked_add(2).ok_or(Fault::Overflow)?;
            units = units.checked_add(key.len()).ok_or(Fault::Overflow)?;
        }
        if let Some(errors) = self.errors {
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
        Ok((slots, units))
    }

    fn commit<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut batch = heap.batch();
        let object = batch.create_object(host, budget, ObjectKind::Error, Some(self.prototype))?;
        if let Some(text) = &self.text {
            let message = match text {
                Message::Guest(text) => text.intern(host, budget, &mut batch)?,
                Message::Diagnostic(detail) => batch.intern_str(host, budget, detail)?,
            };
            define(
                host,
                budget,
                &mut batch,
                object,
                "message",
                Value::String(message),
            )?;
        }
        for (key, value) in self.fields.into_iter().flatten() {
            define(host, budget, &mut batch, object, key, value)?;
        }
        if let Some(errors) = self.errors {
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
            self.message.map(Message::Guest),
            Some(errors)
        ))
        .await
    }
}

/// A prepared guest diagnostic. The message is retained with the error
/// in one batch without property access or guest conversion.
#[derive(Clone, Copy)]
pub enum Diagnostic<'a> {
    Type(&'a str),
    Range(&'a str),
    Syntax(&'a str),
}

impl<'a> Diagnostic<'a> {
    /// Commit a fresh intrinsic error and its own message atomically.
    pub async fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        let (intrinsic, detail) = self.parts();
        let prototype = heap.intrinsic(intrinsic)?;
        pin!(Details::Cause(None).publish(
            host,
            budget,
            heap,
            prototype,
            Some(Message::Diagnostic(detail)),
            None
        ))
        .await
    }
    /// Preserve code units from immutable source or a bytecode literal.
    /// No intermediate guest string or observable conversion is needed.
    pub async fn with_units<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        middle: impl Iterator<Item = u16> + Clone,
        after: &str,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (intrinsic, before) = self.parts();
        let prototype = heap.intrinsic(intrinsic)?;
        let units = before
            .encode_utf16()
            .chain(middle)
            .chain(after.encode_utf16());
        let mut length = 0usize;
        for _ in units.clone() {
            budget.charge_fuel(host, 1).await?;
            length = length.checked_add(1).ok_or(Fault::Overflow)?;
        }
        pin!(publish_text(
            host,
            budget,
            heap,
            prototype,
            length,
            |_, output, budget| { copy_text(host, budget, output, units) }
        ))
        .await
    }

    /// Retain only a validated handle and offsets across the reservation.
    /// The guest source may move when the underlying string storage grows.
    pub async fn with_slice<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        source: jillclimb_value::StringId,
        range: core::ops::Range<usize>,
        after: &str,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (intrinsic, before) = self.parts();
        let prototype = heap.intrinsic(intrinsic)?;
        let mut length = heap
            .string(source)?
            .get(range.clone())
            .ok_or(Fault::InvalidState)?
            .len();
        for _ in before.encode_utf16().chain(after.encode_utf16()) {
            length = length.checked_add(1).ok_or(Fault::Overflow)?;
        }
        pin!(publish_text(
            host,
            budget,
            heap,
            prototype,
            length,
            |strings, output, budget| {
                let middle = strings
                    .get(source)
                    .and_then(|s| s.get(range))
                    .ok_or(Fault::InvalidState)?;
                let units = before
                    .encode_utf16()
                    .chain(middle.iter().copied())
                    .chain(after.encode_utf16());
                copy_text(host, budget, output, units)
            }
        ))
        .await
    }

    const fn parts(self) -> (Intrinsic, &'a str) {
        match self {
            Self::Type(detail) => (Intrinsic::TypeErrorPrototype, detail),
            Self::Range(detail) => (Intrinsic::RangeErrorPrototype, detail),
            Self::Syntax(detail) => (Intrinsic::SyntaxErrorPrototype, detail),
        }
    }
}

/// A diagnostic names a key or primitive without invoking user code.
/// Keep handles across reservation. Keys retain every UTF-16 code unit.
pub struct TypeMessage {
    pub before: &'static str,
    pub value: Value,
    pub after: &'static str,
}

impl TypeMessage {
    pub async fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_value(self.value)?;
        let (open, text, close) = match self.value {
            Value::Symbol(id) => {
                let description = heap
                    .symbol(id)?
                    .map(|id| Text::converted(Value::String(id)))
                    .transpose()?;
                ("Symbol(", description, ")")
            }
            Value::Object(_) => ("object", None, ""),
            Value::BigInt(_) => ("BigInt", None, ""),
            Value::Null
            | Value::Undefined
            | Value::Boolean(_)
            | Value::String(_)
            | Value::Number(_) => ("", Some(Text::converted(self.value)?), ""),
        };
        let mut length = match &text {
            Some(text) => text.units(heap.strings()?)?.len(),
            None => 0,
        };
        for part in [self.before, open, close, self.after] {
            for _ in part.encode_utf16() {
                length = length.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        let prototype = heap.intrinsic(Intrinsic::TypeErrorPrototype)?;
        pin!(publish_text(
            host,
            budget,
            heap,
            prototype,
            length,
            |strings, output, budget| {
                let middle = match &text {
                    Some(text) => text.units(strings)?,
                    None => &[],
                };
                let units = self
                    .before
                    .encode_utf16()
                    .chain(open.encode_utf16())
                    .chain(middle.iter().copied())
                    .chain(close.encode_utf16())
                    .chain(self.after.encode_utf16());
                copy_text(host, budget, output, units)
            }
        ))
        .await
    }
}

enum Message<'a, T> {
    Guest(T),
    Diagnostic(&'a str),
}

/// Use a resumable producer for unbounded diagnostics. Measure before
/// reserving, then reacquire the heap view and publish in one transaction.
pub async fn rendered<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    intrinsic: Intrinsic,
    source: impl Render<H> + Copy,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(intrinsic)?;
    let length = pin!(source.render(host, budget, heap.strings()?, None)).await?;
    let units = length.checked_add("message".len()).ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, 4, units)).await?;
    let mut batch = heap.batch();
    let message = pin!(batch.create_string_async(host, budget, length, source)).await?;
    let object = finish_text(host, budget, &mut batch, prototype, message)?;
    batch.commit();
    Ok(object)
}

async fn publish_text<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prototype: ObjectId,
    length: usize,
    write: impl FnOnce(
        jillclimb_heap::Strings<'_>,
        &mut [u16],
        &mut Budget,
    ) -> Result<usize, Fault<H::Error>>,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let units = length.checked_add("message".len()).ok_or(Fault::Overflow)?;
    budget.charge_fuel(host, length).await?;
    pin!(heap.reserve(host, budget, 4, units)).await?;
    let mut batch = heap.batch();
    let message = batch.create_string(host, budget, length, write)?;
    let object = finish_text(host, budget, &mut batch, prototype, message)?;
    batch.commit();
    Ok(object)
}

fn finish_text<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prototype: ObjectId,
    message: jillclimb_value::StringId,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let object = heap.create_object(host, budget, ObjectKind::Error, Some(prototype))?;
    define(
        host,
        budget,
        heap,
        object,
        "message",
        Value::String(message),
    )?;
    budget.check(host)?;
    Ok(object)
}

fn copy_text<H>(
    host: &H,
    budget: &mut Budget,
    output: &mut [u16],
    units: impl Iterator<Item = u16>,
) -> Result<usize, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut slots = output.iter_mut();
    for unit in units {
        budget.check(host)?;
        *slots.next().ok_or(Fault::Capacity)? = unit;
    }
    if slots.len() != 0 {
        return Err(Fault::InvalidState);
    }
    Ok(output.len())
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
