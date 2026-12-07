//! ECMAScript string normalization and default Unicode text segmentation.

#![no_std]

use core::convert::Infallible;
use core::pin::pin;

use jillclimb_calendar::Calendar;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::{Text, to_number};
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind};
use jillclimb_intl_record::{Size, record};
use jillclimb_intrinsic::{IntlMethod, Intrinsic};
use jillclimb_length::Length;
use jillclimb_locale_list::Locales;
use jillclimb_normalize::{Error, Form};
use jillclimb_policy::{Budget, Fault, Resource, Stop};
use jillclimb_segment::{Locale, Segment, Segments};
use jillclimb_value::{ObjectId, StringId, Value};

pub use jillclimb_inputs::Resume;

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const RANGE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Range);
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
    fn prepare(
        &mut self,
        method: IntlMethod,
        receiver: Value,
        value: Value,
    ) -> Result<Action, Fault<H::Error>> {
        if method == IntlMethod::SupportedValuesOf {
            return self.values(value);
        }
        let Value::Object(id) = receiver else {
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
                let Some(number) = to_number(self.host, self.budget, self.heap, value)? else {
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
                let advance = if index == self.heap.string(input)?.len() {
                    None
                } else {
                    let data = self.find(segmenter, input, index)?;
                    if data.segment.start() != index {
                        return Err(Fault::InvalidState);
                    }
                    Some(Advance {
                        iterator: id,
                        segments,
                        data,
                    })
                };
                ResultObject::Iteration(advance)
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
            Inventory::Fixed(Calendar::NAMES)
        } else if name == b"numberingSystem".map(u16::from) {
            Inventory::NumberingSystem
        } else if name == b"timeZone".map(u16::from) {
            Inventory::Fixed(jillclimb_time_zone::primary_names())
        } else if name == b"collation".map(u16::from) {
            Inventory::Fixed(jillclimb_collator_style::COLLATIONS)
        } else {
            return Ok(Action::Complete(RANGE_ERROR));
        };
        let size = Size::strings(self.host, self.budget, values.names())?;
        Ok(Action::Allocate(ResultObject::Values { values, size }))
    }

    fn find(
        &mut self,
        segmenter: ObjectId,
        input: StringId,
        index: usize,
    ) -> Result<Data, Fault<H::Error>> {
        let ObjectKind::Segmenter {
            locale,
            granularity,
        } = self.heap.kind(segmenter)?
        else {
            return Err(Fault::InvalidState);
        };
        let text = self.heap.string(input)?;
        // Rebuild the boundary context from the immutable input. Only the
        // UTF-16 cursor needs to survive suspension or a snapshot.
        let mut cursor =
            Segments::from_slots(self.heap.string(locale)?, self.heap.string(granularity)?)
                .ok_or(Fault::InvalidState)?;
        loop {
            let segment = match cursor
                .next_segment(text, || self.budget.spend(self.host, Resource::Fuel, 1))
            {
                Ok(Some(segment)) => segment,
                Ok(None) => return Err(Fault::InvalidState),
                Err(stop) => return Err(stop.fault()),
            };
            if index < segment.end() {
                let start = Length::new(segment.start()).ok_or(Fault::Overflow)?;
                return Ok(Data {
                    input,
                    segment,
                    start,
                });
            }
        }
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
        locale: Locale,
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
    Iteration(Option<Advance>),
}

impl ResultObject {
    fn size(&self) -> Result<Size, Fault<Infallible>> {
        let mut size = Size::default();
        match self {
            Self::Values { size, .. } => return Ok(*size),
            Self::Segmenter {
                locale,
                granularity,
                ..
            } => {
                size.slots = 2;
                size.units = locale.name().len();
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
            Self::Iteration(_) => {
                size.slots = jillclimb_iterator_result::SLOTS;
                size.units = jillclimb_iterator_result::UNITS;
            }
        }
        if let Self::Containing(data) | Self::Iteration(Some(Advance { data, .. })) = self {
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
        let value = self.stage(host, budget, &mut batch)?;
        if let Self::Iteration(Some(advance)) = self {
            batch.commit_kind(
                host,
                budget,
                advance.iterator,
                ObjectKind::SegmentIterator {
                    segments: advance.segments,
                    index: advance.data.segment.end(),
                },
            )?;
        } else {
            if let Err(stop) = budget.poll(host) {
                return Err(stop.fault());
            }
            batch.commit();
        }
        Ok(BuiltinStep::Return(value))
    }

    fn stage<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
    ) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (kind, prototype) = match *self {
            Self::Values { values, .. } => {
                return jillclimb_intl_record::strings(host, budget, batch, values.names());
            }
            Self::Options(fields) => return record(host, budget, batch, fields),
            Self::Containing(data) => return data.create(host, budget, batch),
            Self::Iteration(ref advance) => {
                let item = if let Some(next) = advance {
                    next.data.create(host, budget, batch)?
                } else {
                    Value::Undefined
                };
                return jillclimb_iterator_result::create(
                    host,
                    budget,
                    batch,
                    item,
                    advance.is_none(),
                )
                .map(Value::Object);
            }
            Self::Segmenter {
                locale,
                prototype,
                granularity,
            } => {
                let locale = batch.intern_str(host, budget, locale.name())?;
                let granularity = match granularity {
                    Some(name) => name.intern(host, budget, batch),
                    None => batch.intern_str(host, budget, DEFAULT_GRANULARITY),
                }?;
                (
                    ObjectKind::Segmenter {
                        locale,
                        granularity,
                    },
                    prototype,
                )
            }
            Self::Segments {
                segmenter, text, ..
            } => {
                let input = text.intern(host, budget, batch)?;
                let prototype = batch.intrinsic(Intrinsic::SegmentsPrototype)?;
                (ObjectKind::Segments { segmenter, input }, prototype)
            }
            Self::Iterator(segments) => {
                let prototype = batch.intrinsic(Intrinsic::SegmentIteratorPrototype)?;
                (
                    ObjectKind::SegmentIterator { segments, index: 0 },
                    prototype,
                )
            }
        };
        batch
            .create_object(host, budget, kind, Some(prototype))
            .map(Value::Object)
    }
}

/// A nonterminal result and the cursor movement committed with it.
struct Advance {
    iterator: ObjectId,
    segments: ObjectId,
    data: Data,
}

/// Lexicographic, duplicate-free values from the same data as the formatters.
#[derive(Clone, Copy)]
enum Inventory {
    Unit,
    Currency,
    NumberingSystem,
    Fixed(&'static [&'static str]),
}

impl Inventory {
    fn names(self) -> impl ExactSizeIterator<Item = &'static str> {
        match self {
            Self::Unit => jillclimb_number_unit::available_units(),
            Self::Currency => jillclimb_number_data::available_currencies(),
            Self::NumberingSystem => jillclimb_numbering_system::available(),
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
        batch: &mut Batch<'_, H>,
    ) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let piece = batch.create_string(host, budget, self.len()?, |strings, units, budget| {
            let input = strings.get(self.input).ok_or(Fault::InvalidState)?;
            let source = input
                .get(self.segment.start()..self.segment.end())
                .ok_or(Fault::InvalidState)?;
            jillclimb_heap::copy(host, budget, source, units)?;
            Ok(source.len())
        })?;
        record(host, budget, batch, self.fields(Value::String(piece)))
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
    let arg = call.arg(0);
    let form = (!matches!(arg, Value::Undefined)).then_some(arg);
    pin!(normalize_text(host, budget, heap, input, form)).await
}

/// Normalize a converted subject. Only an originally undefined form
/// selects NFC. An object can instead supply the string "undefined".
pub async fn normalize_text<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    input: Text,
    form: Option<Value>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let source = input.units(heap.strings()?)?;
    let form = if let Some(arg) = form {
        budget.charge(host, Resource::Fuel, 1)?;
        let Some(name) = Text::new(arg)? else {
            return Ok(TYPE_ERROR);
        };
        let Some(form) = Form::parse(name.units(heap.strings()?)?) else {
            return Ok(RANGE_ERROR);
        };
        form
    } else {
        Form::Nfc
    };
    let length = match form.length(source, || budget.spend(host, Resource::Fuel, 1)) {
        Ok(length) => length,
        Err(error) => return Err(normalization_fault(&error)),
    };
    heap.reserve(host, budget, 1, length).await?;
    let result = heap.create_string(host, budget, length, |strings, output, budget| {
        let source = input.units(strings)?;
        let used = match form.write(source, output, || budget.spend(host, Resource::Fuel, 1)) {
            Ok(used) => used,
            Err(error) => return Err(normalization_fault(&error)),
        };
        if used != length {
            return Err(Fault::InvalidState);
        }
        Ok(used)
    })?;
    Ok(BuiltinStep::Return(Value::String(result)))
}

const fn normalization_fault<E>(error: &Error<Stop>) -> Fault<E> {
    match error {
        Error::Overflow => Fault::Overflow,
        Error::Capacity => Fault::Capacity,
        Error::Step(stop) => stop.fault(),
    }
}

/// Single-step adapter for callers without a guest callback stack.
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
    let step = pin!(begin(host, budget, heap, method, call)).await?;
    match step {
        CallStep::Complete(value) => Ok(value),
        CallStep::Call { .. } | CallStep::Forward { .. } => Err(Fault::Unsupported),
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: IntlMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(jillclimb_inputs::begin(host, budget, heap, method, call)).await?;
    pin!(finish(host, budget, heap, call, step)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(jillclimb_inputs::resume(
        host, budget, heap, next, call, result
    ))
    .await?;
    pin!(finish(host, budget, heap, call, step)).await
}

async fn finish<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    step: jillclimb_inputs::Step,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let action = match step {
        jillclimb_inputs::Step::Invoke(call) => return Ok(call),
        jillclimb_inputs::Step::Segmenter {
            locale,
            prototype,
            granularity,
        } => Action::Allocate(ResultObject::Segmenter {
            locale,
            prototype,
            granularity,
        }),
        jillclimb_inputs::Step::Method(method, value) => {
            if matches!(
                method,
                IntlMethod::SupportedLocalesOf | IntlMethod::GetCanonicalLocales
            ) {
                let kind = if method == IntlMethod::SupportedLocalesOf {
                    Locales::Supported(jillclimb_locale_list::Available::Segmenter, call.arg(1))
                } else {
                    Locales::Canonical
                };
                let value = pin!(jillclimb_locale_list::array(
                    host, budget, heap, value, kind
                ))
                .await?;
                return Ok(CallStep::Complete(value));
            }
            let mut context = Context { host, budget, heap };
            context.prepare(method, call.receiver, value)?
        }
    };
    let result = match action {
        Action::Complete(step) => return Ok(CallStep::Complete(step)),
        Action::Allocate(result) => result,
    };
    let size = match result.size() {
        Ok(size) => size,
        Err(error) => return Err(error.widen()),
    };
    pin!(heap.reserve(host, budget, size.slots, size.units)).await?;
    Ok(CallStep::Complete(result.build(host, budget, heap)?))
}
