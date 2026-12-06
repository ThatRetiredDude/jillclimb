//! ECMAScript string normalization and default Unicode text segmentation.

#![forbid(unsafe_code)]
#![no_std]

use call::{BuiltinStep, Call, ErrorKind};
use coerce::{Text, to_number, to_string};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{IntlMethod, Intrinsic};
use length::Length;
use normalize::{Error, Form};
use policy::{Budget, Fault, Resource};
use property::Descriptor;
use segment::{Granularity, Segment, Segments};
use to_object::get_prototype_from_constructor;
use value::{ObjectId, PropertyKey, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const RANGE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Range);
const LOCALE: &str = "en";
const DEFAULT_GRANULARITY: &str = "grapheme";

struct Context<'a, H>
where
    H: HeapHost,
{
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
}

impl<H> Context<'_, H>
where
    H: HeapHost,
{
    async fn construct(&mut self, call: Call<'_>) -> Result<BuiltinStep, Fault<H::Error>> {
        let Some(target) = call.new_target else {
            return Ok(TYPE_ERROR);
        };
        let prototype = get_prototype_from_constructor(
            self.host,
            self.budget,
            self.heap,
            target,
            Intrinsic::SegmenterPrototype,
        )?;
        // One available locale and no relevant extension keys. Validate
        // every requested tag even though resolution always selects en.
        if let Err(error) =
            locale_list::first(self.host, self.budget, self.heap, call.arg(0)).await?
        {
            return Ok(BuiltinStep::Error(error));
        }
        let mut granularity = None;
        let options = call.arg(1);
        if let Value::Object(options) = options {
            let matcher =
                locale_list::get(self.host, self.budget, self.heap, options, "localeMatcher")
                    .await?;
            if !matches!(matcher, Value::Undefined) {
                let Some(name) = to_string(self.host, self.budget, self.heap, matcher).await?
                else {
                    return Ok(TYPE_ERROR);
                };
                let units = self.heap.string(name)?;
                if !is_name(units, "lookup") && !is_name(units, "best fit") {
                    return Ok(RANGE_ERROR);
                }
            }
            let option =
                locale_list::get(self.host, self.budget, self.heap, options, "granularity").await?;
            if !matches!(option, Value::Undefined) {
                let Some(name) = to_string(self.host, self.budget, self.heap, option).await? else {
                    return Ok(TYPE_ERROR);
                };
                if parse_granularity(self.heap.string(name)?).is_none() {
                    return Ok(RANGE_ERROR);
                }
                granularity = Some(name);
            }
        } else if !matches!(options, Value::Undefined) {
            return Ok(TYPE_ERROR);
        }
        let (slots, units) = if granularity.is_some() {
            (2, LOCALE.len())
        } else {
            (
                3,
                LOCALE
                    .len()
                    .checked_add(DEFAULT_GRANULARITY.len())
                    .ok_or(Fault::Overflow)?,
            )
        };
        self.heap
            .reserve(self.host, self.budget, slots, units)
            .await?;
        let mut batch = self.heap.batch();
        let locale = batch.intern_str(self.host, self.budget, LOCALE)?;
        let granularity = match granularity {
            Some(id) => id,
            None => batch.intern_str(self.host, self.budget, DEFAULT_GRANULARITY)?,
        };
        let id = batch.create_object(
            self.host,
            self.budget,
            ObjectKind::Segmenter {
                granularity,
                locale,
            },
            Some(prototype),
        )?;
        batch.commit();
        Ok(BuiltinStep::Return(Value::Object(id)))
    }

    async fn options(&mut self, receiver: Value) -> Result<BuiltinStep, Fault<H::Error>> {
        let Value::Object(id) = receiver else {
            return Ok(TYPE_ERROR);
        };
        let ObjectKind::Segmenter {
            granularity,
            locale,
        } = self.heap.kind(id)?
        else {
            return Ok(TYPE_ERROR);
        };
        let fields = [
            ("locale", Value::String(locale)),
            ("granularity", Value::String(granularity)),
        ];
        let mut size = Size::default();
        size.record(fields)?;
        self.heap
            .reserve(self.host, self.budget, size.slots, size.units)
            .await?;
        let mut batch = self.heap.batch();
        let value = record(self.host, self.budget, &mut batch, fields)?;
        batch.commit();
        Ok(BuiltinStep::Return(value))
    }

    async fn segments(&mut self, call: Call<'_>) -> Result<BuiltinStep, Fault<H::Error>> {
        let Value::Object(segmenter) = call.receiver else {
            return Ok(TYPE_ERROR);
        };
        if !matches!(self.heap.kind(segmenter)?, ObjectKind::Segmenter { .. }) {
            return Ok(TYPE_ERROR);
        }
        let Some(input) = to_string(self.host, self.budget, self.heap, call.arg(0)).await? else {
            return Ok(TYPE_ERROR);
        };
        self.object(
            ObjectKind::Segments { segmenter, input },
            Intrinsic::SegmentsPrototype,
        )
        .await
    }

    async fn iterator(&mut self, receiver: Value) -> Result<BuiltinStep, Fault<H::Error>> {
        let Value::Object(segments) = receiver else {
            return Ok(TYPE_ERROR);
        };
        if !matches!(self.heap.kind(segments)?, ObjectKind::Segments { .. }) {
            return Ok(TYPE_ERROR);
        }
        self.object(
            ObjectKind::SegmentIterator { segments, index: 0 },
            Intrinsic::SegmentIteratorPrototype,
        )
        .await
    }

    async fn object(
        &mut self,
        kind: ObjectKind,
        proto: Intrinsic,
    ) -> Result<BuiltinStep, Fault<H::Error>> {
        let prototype = self.heap.intrinsic(proto)?;
        self.heap.reserve(self.host, self.budget, 1, 0).await?;
        let id = self
            .heap
            .create_object(self.host, self.budget, kind, Some(prototype))?;
        Ok(BuiltinStep::Return(Value::Object(id)))
    }

    async fn containing(&mut self, call: Call<'_>) -> Result<BuiltinStep, Fault<H::Error>> {
        let Value::Object(id) = call.receiver else {
            return Ok(TYPE_ERROR);
        };
        let ObjectKind::Segments { segmenter, input } = self.heap.kind(id)? else {
            return Ok(TYPE_ERROR);
        };
        let Some(number) = to_number(self.host, self.budget, self.heap, call.arg(0))? else {
            return Ok(TYPE_ERROR);
        };
        let Some(index) = Length::from_index(number) else {
            return Ok(BuiltinStep::Return(Value::Undefined));
        };
        if index.get() >= self.heap.string(input)?.len() {
            return Ok(BuiltinStep::Return(Value::Undefined));
        }
        let data = self.find(segmenter, input, index.get())?;
        self.result(ResultObject::Containing(data)).await
    }

    async fn next(&mut self, receiver: Value) -> Result<BuiltinStep, Fault<H::Error>> {
        let Value::Object(id) = receiver else {
            return Ok(TYPE_ERROR);
        };
        let ObjectKind::SegmentIterator { segments, index } = self.heap.kind(id)? else {
            return Ok(TYPE_ERROR);
        };
        let ObjectKind::Segments { segmenter, input } = self.heap.kind(segments)? else {
            return Err(Fault::InvalidState);
        };
        if index == self.heap.string(input)?.len() {
            return self.result(ResultObject::Iterator(None)).await;
        }
        let data = self.find(segmenter, input, index)?;
        if data.segment.start() != index {
            return Err(Fault::InvalidState);
        }
        let index = data.segment.end();
        let result = self.result(ResultObject::Iterator(Some(data))).await?;
        self.heap
            .set_kind(id, ObjectKind::SegmentIterator { segments, index })?;
        Ok(result)
    }

    fn find(
        &mut self,
        segmenter: ObjectId,
        input: StringId,
        index: usize,
    ) -> Result<Data, Fault<H::Error>> {
        let ObjectKind::Segmenter { granularity, .. } = self.heap.kind(segmenter)? else {
            return Err(Fault::InvalidState);
        };
        let granularity =
            parse_granularity(self.heap.string(granularity)?).ok_or(Fault::InvalidState)?;
        let text = self.heap.string(input)?;
        // Rebuild the boundary context from the immutable input. Only the
        // UTF-16 cursor needs to survive suspension or a snapshot.
        let mut cursor = Segments::new(granularity);
        while let Some(segment) =
            cursor.next_segment(text, || self.budget.charge(self.host, Resource::Fuel, 1))?
        {
            if index < segment.end() {
                let start = Length::new(segment.start()).ok_or(Fault::Overflow)?;
                return Ok(Data {
                    input,
                    segment,
                    start,
                });
            }
        }
        Err(Fault::InvalidState)
    }

    async fn result(&mut self, result: ResultObject) -> Result<BuiltinStep, Fault<H::Error>> {
        let (mut size, data) = match result {
            ResultObject::Containing(data) => (Size::default(), Some(data)),
            ResultObject::Iterator(data) => (
                Size {
                    slots: iterator_result::SLOTS,
                    units: iterator_result::UNITS,
                },
                data,
            ),
        };
        if let Some(data) = data {
            size.slots = size.slots.checked_add(1).ok_or(Fault::Overflow)?;
            size.units = size.units.checked_add(data.len()?).ok_or(Fault::Overflow)?;
            size.record(data.fields(Value::Undefined))?;
        }
        self.heap
            .reserve(self.host, self.budget, size.slots, size.units)
            .await?;
        let mut batch = self.heap.batch();
        let mut value = Value::Undefined;
        if let Some(data) = data {
            let piece = batch.create_string(
                self.host,
                self.budget,
                data.len()?,
                |strings, units, budget| {
                    let input = strings.get(data.input).ok_or(Fault::InvalidState)?;
                    let source = input
                        .get(data.segment.start()..data.segment.end())
                        .ok_or(Fault::InvalidState)?;
                    let target = units.get_mut(..source.len()).ok_or(Fault::Capacity)?;
                    for (slot, unit) in target.iter_mut().zip(source) {
                        budget.charge(self.host, Resource::Fuel, 1)?;
                        *slot = *unit;
                    }
                    Ok(source.len())
                },
            )?;
            value = record(
                self.host,
                self.budget,
                &mut batch,
                data.fields(Value::String(piece)),
            )?;
        }
        if let ResultObject::Iterator(data) = result {
            value = Value::Object(iterator_result::create(
                self.host,
                self.budget,
                &mut batch,
                value,
                data.is_none(),
            )?);
        }
        batch.commit();
        Ok(BuiltinStep::Return(value))
    }
}

enum ResultObject {
    Containing(Data),
    Iterator(Option<Data>),
}

#[derive(Clone, Copy)]
struct Data {
    input: StringId,
    segment: Segment,
    start: Length,
}

impl Data {
    fn len<E>(self) -> Result<usize, Fault<E>> {
        self.segment
            .end()
            .checked_sub(self.segment.start())
            .ok_or(Fault::InvalidState)
    }

    fn fields(self, piece: Value) -> impl Iterator<Item = Field> {
        let fields = [
            ("segment", piece),
            ("index", Value::Number(self.start.number())),
            ("input", Value::String(self.input)),
        ];
        let word = self
            .segment
            .is_word_like()
            .map(|flag| ("isWordLike", Value::Boolean(flag)));
        fields.into_iter().chain(word)
    }
}

type Field = (&'static str, Value);

/// Capacity for fresh ordinary objects, including their names and properties.
#[derive(Default)]
struct Size {
    slots: usize,
    units: usize,
}

impl Size {
    fn record<E>(&mut self, fields: impl IntoIterator<Item = Field>) -> Result<(), Fault<E>> {
        self.slots = self.slots.checked_add(1).ok_or(Fault::Overflow)?;
        for (key, _) in fields {
            self.slots = self.slots.checked_add(2).ok_or(Fault::Overflow)?;
            self.units = self.units.checked_add(key.len()).ok_or(Fault::Overflow)?;
        }
        Ok(())
    }
}

/// ECMA-262 §22.1.3.15. Convert the receiver before examining the form.
pub async fn normalize<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if matches!(call.receiver, Value::Undefined | Value::Null) {
        return Ok(TYPE_ERROR);
    }
    budget.charge(host, Resource::Fuel, 1)?;
    let Some(input) = Text::new(call.receiver)? else {
        return Ok(TYPE_ERROR);
    };
    let source = input.units(heap.strings()?)?;
    let arg = call.arg(0);
    let form = if matches!(arg, Value::Undefined) {
        Form::Nfc
    } else {
        budget.charge(host, Resource::Fuel, 1)?;
        let Some(name) = Text::new(arg)? else {
            return Ok(TYPE_ERROR);
        };
        let Some(form) = Form::parse(name.units(heap.strings()?)?) else {
            return Ok(RANGE_ERROR);
        };
        form
    };
    let length = form
        .length(source, || budget.charge(host, Resource::Fuel, 1))
        .map_err(normalization_fault)?;
    heap.reserve(host, budget, 1, length).await?;
    let result = heap.create_string(host, budget, length, |strings, output, budget| {
        let source = input.units(strings)?;
        let used = form
            .write(source, output, || budget.charge(host, Resource::Fuel, 1))
            .map_err(normalization_fault)?;
        if used != length {
            return Err(Fault::InvalidState);
        }
        Ok(used)
    })?;
    Ok(BuiltinStep::Return(Value::String(result)))
}

fn normalization_fault<E>(error: Error<Fault<E>>) -> Fault<E> {
    match error {
        Error::Overflow => Fault::Overflow,
        Error::Capacity => Fault::Capacity,
        Error::Step(error) => error,
    }
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: IntlMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let mut context = Context { host, budget, heap };
    match method {
        IntlMethod::Segmenter => context.construct(call).await,
        // TODO(anp) filter and return canonical locales once alias resolution lands.
        IntlMethod::SupportedLocalesOf => Err(Fault::Unsupported),
        IntlMethod::ResolvedOptions => context.options(call.receiver).await,
        IntlMethod::Segment => context.segments(call).await,
        IntlMethod::Iterator => context.iterator(call.receiver).await,
        IntlMethod::Next => context.next(call.receiver).await,
        IntlMethod::Containing => context.containing(call).await,
    }
}

fn record<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    fields: impl IntoIterator<Item = Field>,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(Intrinsic::ObjectPrototype)?;
    let object = heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    for (key, value) in fields {
        let name = heap.intern_str(host, budget, key)?;
        if !heap.define(
            host,
            budget,
            object,
            PropertyKey::String(name),
            Descriptor::data(value).into(),
        )? {
            return Err(Fault::InvalidState);
        }
    }
    Ok(Value::Object(object))
}

fn is_name(units: &[u16], name: &str) -> bool {
    units.iter().copied().eq(name.encode_utf16())
}

fn parse_granularity(units: &[u16]) -> Option<Granularity> {
    if is_name(units, DEFAULT_GRANULARITY) {
        Some(Granularity::Grapheme)
    } else if is_name(units, "word") {
        Some(Granularity::Word)
    } else if is_name(units, "sentence") {
        Some(Granularity::Sentence)
    } else {
        None
    }
}
