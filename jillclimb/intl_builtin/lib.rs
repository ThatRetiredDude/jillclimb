//! ECMAScript string normalization and default Unicode text segmentation.

#![forbid(unsafe_code)]
#![no_std]

use array_like::{array_from_list, create_index, list_capacity};
use call::{BuiltinStep, Call, ErrorKind};
use coerce::{Text, to_number};
use heap::{Heap, HeapHost, ObjectKind};
use intl_record::{Size, record};
use intrinsic::{IntlMethod, Intrinsic};
use length::Length;
use locale_list::Locales;
use normalize::{Error, Form};
use policy::{Budget, Fault, Resource};
use segment::{Granularity, Segment, Segments};
use to_object::get_prototype_from_constructor;
use value::{ObjectId, StringId, Value};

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
    async fn construct(&mut self, call: Call<'_>) -> Result<Action, Fault<H::Error>> {
        let Some(target) = call.new_target else {
            return Ok(Action::Complete(TYPE_ERROR));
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
            locale_list::validate(self.host, self.budget, self.heap, call.arg(0)).await?
        {
            return Ok(Action::Complete(BuiltinStep::Error(error)));
        }
        let mut granularity = None;
        let options = call.arg(1);
        if let Value::Object(options) = options {
            if let Err(error) = locale_list::matcher(self.host, self.budget, self.heap, options)? {
                return Ok(Action::Complete(BuiltinStep::Error(error)));
            }
            let option = locale_list::get_option(
                self.host,
                self.budget,
                self.heap,
                options,
                &b"granularity".map(u16::from),
            )?;
            if !matches!(option, Value::Undefined) {
                self.budget.charge(self.host, Resource::Fuel, 1)?;
                let Some(name) = Text::new(option)? else {
                    return Ok(Action::Complete(TYPE_ERROR));
                };
                if Granularity::parse(name.units(self.heap.strings()?)?).is_none() {
                    return Ok(Action::Complete(RANGE_ERROR));
                }
                granularity = Some(name);
            }
        } else if !matches!(options, Value::Undefined) {
            return Ok(Action::Complete(TYPE_ERROR));
        }
        Ok(Action::Allocate(ResultObject::Segmenter {
            prototype,
            granularity,
        }))
    }

    fn prepare(&mut self, method: IntlMethod, call: Call<'_>) -> Result<Action, Fault<H::Error>> {
        if method == IntlMethod::SupportedValuesOf {
            return self.values(call.arg(0));
        }
        let Value::Object(id) = call.receiver else {
            return Ok(Action::Complete(TYPE_ERROR));
        };
        let kind = self.heap.kind(id)?;
        let result = match method {
            IntlMethod::ResolvedOptions => {
                let ObjectKind::Segmenter {
                    locale,
                    granularity,
                } = kind
                else {
                    return Ok(Action::Complete(TYPE_ERROR));
                };
                ResultObject::Options([
                    ("locale", Value::String(locale)),
                    ("granularity", Value::String(granularity)),
                ])
            }
            IntlMethod::Segment => {
                if !matches!(kind, ObjectKind::Segmenter { .. }) {
                    return Ok(Action::Complete(TYPE_ERROR));
                }
                let value = call.arg(0);
                self.budget.charge(self.host, Resource::Fuel, 1)?;
                let Some(text) = Text::new(value)? else {
                    return Ok(Action::Complete(TYPE_ERROR));
                };
                let units = text.units(self.heap.strings()?)?.len();
                let additional = if matches!(value, Value::String(_)) {
                    None
                } else {
                    Some(units)
                };
                ResultObject::Segments {
                    segmenter: id,
                    text,
                    additional,
                }
            }
            IntlMethod::Iterator => {
                if !matches!(kind, ObjectKind::Segments { .. }) {
                    return Ok(Action::Complete(TYPE_ERROR));
                }
                ResultObject::Iterator(id)
            }
            IntlMethod::Containing => {
                let ObjectKind::Segments { segmenter, input } = kind else {
                    return Ok(Action::Complete(TYPE_ERROR));
                };
                let Some(number) = to_number(self.host, self.budget, self.heap, call.arg(0))?
                else {
                    return Ok(Action::Complete(TYPE_ERROR));
                };
                let length = self.heap.string(input)?.len();
                let Some(index) = Length::from_index(number).filter(|i| i.get() < length) else {
                    return Ok(Action::Complete(BuiltinStep::Return(Value::Undefined)));
                };
                ResultObject::Containing(self.find(segmenter, input, index.get())?)
            }
            IntlMethod::Next => {
                let ObjectKind::SegmentIterator { segments, index } = kind else {
                    return Ok(Action::Complete(TYPE_ERROR));
                };
                let ObjectKind::Segments { segmenter, input } = self.heap.kind(segments)? else {
                    return Err(Fault::InvalidState);
                };
                if index == self.heap.string(input)?.len() {
                    ResultObject::Done
                } else {
                    let data = self.find(segmenter, input, index)?;
                    if data.segment.start() != index {
                        return Err(Fault::InvalidState);
                    }
                    ResultObject::Next {
                        iterator: id,
                        segments,
                        data,
                    }
                }
            }
            IntlMethod::Segmenter
            | IntlMethod::SupportedLocalesOf
            | IntlMethod::SupportedValuesOf
            | IntlMethod::GetCanonicalLocales => {
                return Err(Fault::InvalidState);
            }
        };
        Ok(Action::Allocate(result))
    }

    fn values(&mut self, key: Value) -> Result<Action, Fault<H::Error>> {
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        let Some(text) = Text::new(key)? else {
            return Ok(Action::Complete(TYPE_ERROR));
        };
        let name = text.units(self.heap.strings()?)?;
        let values = if name == b"unit".map(u16::from) {
            Inventory::Unit
        } else if name == b"currency".map(u16::from) {
            Inventory::Currency
        } else if name == b"calendar".map(u16::from) {
            Inventory::Fixed(&["gregory", "iso8601"])
        } else if name == b"numberingSystem".map(u16::from) {
            // TODO(anp) advertise additional systems as the formatters support them.
            Inventory::Fixed(&["latn"])
        } else if name == b"timeZone".map(u16::from) {
            // TODO(anp) integrate the primary identifiers from pinned IANA data.
            Inventory::Fixed(&["UTC"])
        } else if name == b"collation".map(u16::from) {
            // TODO(anp) use the available collations from Intl.Collator.
            return Err(Fault::Unsupported);
        } else {
            return Ok(Action::Complete(RANGE_ERROR));
        };
        let names = values.names();
        let (slots, units) = list_capacity(names.len()).ok_or(Fault::Overflow)?;
        let mut size = Size {
            slots: slots.checked_add(names.len()).ok_or(Fault::Overflow)?,
            units,
        };
        for text in names {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            size.units = size.units.checked_add(text.len()).ok_or(Fault::Overflow)?;
        }
        Ok(Action::Allocate(ResultObject::Values { values, size }))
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
            Granularity::parse(self.heap.string(granularity)?).ok_or(Fault::InvalidState)?;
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
}

/// Prepare the entire result before suspension. All prototype methods
/// share one storage request and publish only after the last write.
enum Action {
    Complete(BuiltinStep),
    Allocate(ResultObject),
}

enum ResultObject {
    Values {
        values: Inventory,
        size: Size,
    },
    Segmenter {
        prototype: ObjectId,
        granularity: Option<Text>,
    },
    Options([Field; 2]),
    Segments {
        segmenter: ObjectId,
        text: Text,
        additional: Option<usize>,
    },
    Iterator(ObjectId),
    Containing(Data),
    Next {
        iterator: ObjectId,
        segments: ObjectId,
        data: Data,
    },
    Done,
}

impl ResultObject {
    fn size<E>(&self) -> Result<Size, Fault<E>> {
        let mut size = Size::default();
        match self {
            Self::Values { size, .. } => return Ok(*size),
            Self::Segmenter { granularity, .. } => {
                size.slots = 2;
                size.units = LOCALE.len();
                if granularity.is_none() {
                    size.slots = 3;
                    size.units = size
                        .units
                        .checked_add(DEFAULT_GRANULARITY.len())
                        .ok_or(Fault::Overflow)?;
                }
            }
            Self::Options(fields) => size.record(*fields)?,
            Self::Segments {
                additional: Some(units),
                ..
            } => {
                size.slots = 2;
                size.units = *units;
            }
            Self::Segments {
                additional: None, ..
            }
            | Self::Iterator(_) => size.slots = 1,
            Self::Containing(_) => {}
            Self::Next { .. } | Self::Done => {
                size.slots = iterator_result::SLOTS;
                size.units = iterator_result::UNITS;
            }
        }
        if let Self::Containing(data) | Self::Next { data, .. } = self {
            size.slots = size.slots.checked_add(1).ok_or(Fault::Overflow)?;
            size.units = size.units.checked_add(data.len()?).ok_or(Fault::Overflow)?;
            size.record(data.fields(Value::Undefined))?;
        }
        Ok(size)
    }

    fn build<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut batch = heap.batch();
        let value = match self {
            Self::Values { values, .. } => {
                let array = array_from_list(host, budget, &mut batch, &[])?;
                for (index, name) in values.names().enumerate() {
                    let index = u32::try_from(index).map_err(|_| Fault::Overflow)?;
                    let text = batch.intern_str(host, budget, name)?;
                    create_index(host, budget, &mut batch, array, index, Value::String(text))?;
                }
                Value::Object(array)
            }
            Self::Segmenter {
                prototype,
                granularity,
            } => {
                let locale = batch.intern_str(host, budget, LOCALE)?;
                let granularity = match granularity {
                    Some(name) => name.intern(host, budget, &mut batch)?,
                    None => batch.intern_str(host, budget, DEFAULT_GRANULARITY)?,
                };
                Value::Object(batch.create_object(
                    host,
                    budget,
                    ObjectKind::Segmenter {
                        locale,
                        granularity,
                    },
                    Some(prototype),
                )?)
            }
            Self::Options(fields) => record(host, budget, &mut batch, fields)?,
            Self::Segments {
                segmenter, text, ..
            } => {
                let input = text.intern(host, budget, &mut batch)?;
                let prototype = batch.intrinsic(Intrinsic::SegmentsPrototype)?;
                Value::Object(batch.create_object(
                    host,
                    budget,
                    ObjectKind::Segments { segmenter, input },
                    Some(prototype),
                )?)
            }
            Self::Iterator(segments) => {
                let prototype = batch.intrinsic(Intrinsic::SegmentIteratorPrototype)?;
                Value::Object(batch.create_object(
                    host,
                    budget,
                    ObjectKind::SegmentIterator { segments, index: 0 },
                    Some(prototype),
                )?)
            }
            Self::Containing(data) => data.create(host, budget, &mut batch)?,
            Self::Next { data, .. } => {
                let item = data.create(host, budget, &mut batch)?;
                Value::Object(iterator_result::create(
                    host, budget, &mut batch, item, false,
                )?)
            }
            Self::Done => Value::Object(iterator_result::create(
                host,
                budget,
                &mut batch,
                Value::Undefined,
                true,
            )?),
        };
        if let Self::Next {
            iterator,
            segments,
            data,
        } = self
        {
            batch.commit_kind(
                host,
                budget,
                iterator,
                ObjectKind::SegmentIterator {
                    segments,
                    index: data.segment.end(),
                },
            )?;
        } else {
            budget.check(host)?;
            batch.commit();
        }
        Ok(BuiltinStep::Return(value))
    }
}

/// Lexicographic, duplicate-free values from the same data as the formatters.
#[derive(Clone, Copy)]
enum Inventory {
    Unit,
    Currency,
    Fixed(&'static [&'static str]),
}

impl Inventory {
    fn names(self) -> impl ExactSizeIterator<Item = &'static str> {
        match self {
            Self::Unit => number_unit::available_units(),
            Self::Currency => number_data::available_currencies(),
            Self::Fixed(names) => names.iter().copied(),
        }
    }
}

#[derive(Clone, Copy)]
struct Data {
    input: StringId,
    segment: Segment,
    start: Length,
}

impl Data {
    fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let piece = heap.create_string(host, budget, self.len()?, |strings, units, budget| {
            let input = strings.get(self.input).ok_or(Fault::InvalidState)?;
            let source = input
                .get(self.segment.start()..self.segment.end())
                .ok_or(Fault::InvalidState)?;
            heap::copy(host, budget, source, units)?;
            Ok(source.len())
        })?;
        record(host, budget, heap, self.fields(Value::String(piece)))
    }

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
    if matches!(
        method,
        IntlMethod::SupportedLocalesOf | IntlMethod::GetCanonicalLocales
    ) {
        let kind = if method == IntlMethod::SupportedLocalesOf {
            Locales::Supported(call.arg(1))
        } else {
            Locales::Canonical
        };
        return locale_list::array(host, budget, heap, call.arg(0), kind).await;
    }
    let mut context = Context { host, budget, heap };
    let action = if method == IntlMethod::Segmenter {
        context.construct(call).await?
    } else {
        context.prepare(method, call)?
    };
    let result = match action {
        Action::Complete(step) => return Ok(step),
        Action::Allocate(result) => result,
    };
    let size = result.size()?;
    heap.reserve(host, budget, size.slots, size.units).await?;
    result.build(host, budget, heap)
}
