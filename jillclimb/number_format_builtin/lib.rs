//! Realm storage and locale resolution for ECMA-402 number formatting.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint::BigInt;
use bigint_store::{BigIntHost, BigInts};
use call::{BuiltinStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intl_record::{Data, Parts, Size, Source};
use number_localize::{Localized, Part};
use number_options::{Name, Resolved};
use number_parse::Intl;
use number_round::{Magnitude, WIDTH};
use number_style::{Grouping, Notation, Options, PluralKind, Precision, Style};
use number_unit::UNIT_WIDTH;
use policy::{Budget, Fault, Resource};
use value::{BigIntId, ObjectId, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

enum Pattern<'a> {
    Single(&'a Localized<'a>),
    Approximate(&'a Localized<'a>),
    Range(&'a Localized<'a>, &'a Localized<'a>),
}

impl Pattern<'_> {
    fn category(&self, kind: PluralKind) -> &'static str {
        match self {
            // ResolvePluralRange gives the first result when the rounded
            // strings match. All distinct English ranges use "other".
            Self::Single(value) | Self::Approximate(value) => value.category(kind),
            Self::Range(..) => "other",
        }
    }

    fn visit<E>(
        &self,
        mut emit: impl FnMut(&'static str, Part<'_>, Option<Source>) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        match self {
            Self::Single(amount) => amount.parts(|kind, text| emit(kind, text, None)),
            Self::Approximate(amount) => {
                emit("approximatelySign", Part::Text("~"), Some(Source::Shared))?;
                amount.parts(|kind, text| emit(kind, text, Some(Source::Shared)))
            }
            Self::Range(start, end) => {
                // CollapseNumberRange permits keeping both complete patterns.
                start.parts(|kind, text| emit(kind, text, Some(Source::Start)))?;
                emit("literal", Part::Text("–"), Some(Source::Shared))?;
                end.parts(|kind, text| emit(kind, text, Some(Source::End)))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Output {
    Text,
    Parts,
    Plural(PluralKind),
}

/// Primitive operands after all guest conversion hooks have finished.
#[derive(Clone, Copy, Debug)]
pub enum Values {
    Single(Value),
    Range(Value, Value),
}

#[derive(Clone, Copy)]
enum Endpoint<'a> {
    Primitive(Value),
    Integer(BigInt<'a>),
}

impl<'a> Endpoint<'a> {
    fn new<H>(integers: &'a BigInts<H>, input: Value) -> Result<Self, Fault<H::Error>>
    where
        H: BigIntHost,
    {
        if let Value::BigInt(id) = input {
            Ok(Self::Integer(integers.get(id)?))
        } else {
            Ok(Self::Primitive(input))
        }
    }

    fn capacity<E>(self, options: Options) -> Result<usize, Fault<E>> {
        let Self::Integer(value) = self else {
            return Ok(0);
        };
        let digits = bigint_format::capacity(value, 10)?;
        let workspace = number_localize::integer_capacity(digits, options)?;
        digits.checked_add(workspace).ok_or(Fault::Overflow)
    }

    fn localized<'b, H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        options: Options,
        bounded: &'b mut [u8; WIDTH],
        scratch: &'b mut [u16],
    ) -> Result<Option<Localized<'b>>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Primitive(value) => amount(host, budget, heap, value, options, bounded),
            Self::Integer(value) => {
                let capacity = bigint_format::capacity(value, 10)?;
                let (spelling, output) = scratch
                    .split_at_mut_checked(capacity)
                    .ok_or(Fault::Capacity)?;
                let text = bigint_format::decimal(host, budget, value, spelling)?;
                let digits = if value.negative() {
                    text.strip_prefix(&[u16::from(b'-')])
                        .ok_or(Fault::InvalidState)?
                } else {
                    text
                };
                let localized =
                    Localized::integer(digits, value.negative(), options, output, || {
                        budget.charge(host, Resource::Fuel, 1)
                    })?;
                Ok(Some(localized))
            }
        }
    }
}

/// Install immutable slots after observing the target prototype and options.
pub async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prototype: ObjectId,
    resolved: Resolved,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.reserve(host, budget, 2, resolved.locale.len()).await?;
    let mut batch = heap.batch();
    let locale = batch.intern_str(host, budget, resolved.locale)?;
    let kind = ObjectKind::NumberFormat {
        locale,
        options: resolved.options,
        bound: None,
    };
    let object = batch.create_object(host, budget, kind, Some(prototype))?;
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(object)))
}

/// `Number.prototype.toLocaleString` after `ThisNumberValue`.
pub async fn locale_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    number: f64,
    locales: Value,
    options: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let resolved = match pin!(number_options::resolve(
        host, budget, heap, locales, options
    ))
    .await?
    {
        Ok(resolved) => resolved,
        Err(error) => return Ok(BuiltinStep::Error(error)),
    };
    pin!(format(
        host,
        budget,
        heap,
        resolved.options,
        Value::Number(number),
        None,
        Output::Text
    ))
    .await
}

/// Single-step formatting for callers without an integer store.
pub async fn format<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    options: Options,
    start: Value,
    end: Option<Value>,
    output: Output,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(present(
        host,
        budget,
        heap,
        options,
        Endpoint::Primitive(start),
        end.map(Endpoint::Primitive),
        output
    ))
    .await
}

/// Preserve the exact mathematical value of each `BigInt` independently
/// of the finite decimal range for Number and String inputs.
pub async fn format_with_integers<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    options: Options,
    values: Values,
    output: Output,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.check(host)?;
    let (start, end) = match values {
        Values::Single(value) => (Endpoint::new(integers, value)?, None),
        Values::Range(a, b) => (
            Endpoint::new(integers, a)?,
            Some(Endpoint::new(integers, b)?),
        ),
    };
    pin!(present(host, budget, heap, options, start, end, output)).await
}

async fn present<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    options: Options,
    start: Endpoint<'_>,
    end: Option<Endpoint<'_>>,
    output: Output,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let first_len = start.capacity(options)?;
    let last_len = if let Some(v) = end {
        v.capacity(options)?
    } else {
        0
    };
    let len = first_len.checked_add(last_len).ok_or(Fault::Overflow)?;
    let mut guard = budget.reserve(host, Resource::MemoryBytes, 0)?;
    let mut storage = if len == 0 {
        None
    } else {
        Some(pin!(guard.extend_storage(host, len, || host.string_units(len))).await?)
    };
    let scratch = if let Some(buffer) = &mut storage {
        buffer.as_mut()
    } else {
        &mut []
    };
    guard.check(host)?;
    if scratch.len() != len {
        return Err(Fault::Capacity);
    }
    let (left, right) = scratch
        .split_at_mut_checked(first_len)
        .ok_or(Fault::Capacity)?;
    let mut first = [0; WIDTH];
    let mut last = [0; WIDTH];
    let Some(start) = start.localized(host, &mut guard, heap, options, &mut first, left)? else {
        return Ok(TYPE_ERROR);
    };
    let other;
    let pattern = if let Some(end) = end {
        let Some(value) = end.localized(host, &mut guard, heap, options, &mut last, right)? else {
            return Ok(TYPE_ERROR);
        };
        other = value;
        if start.is_nan() || other.is_nan() {
            return Ok(BuiltinStep::Error(ErrorKind::Range));
        }
        if start.same_display(&other, || guard.charge(host, Resource::Fuel, 1))? {
            Pattern::Approximate(&start)
        } else {
            Pattern::Range(&start, &other)
        }
    } else {
        Pattern::Single(&start)
    };
    let size = measure(host, &mut guard, &pattern, output)?;
    pin!(heap.reserve(host, &mut guard, size.slots, size.units)).await?;
    let mut batch = heap.batch();
    let value = render(host, &mut guard, &mut batch, &pattern, output, size)?;
    // Drop caller storage before the last cancellation check and publication.
    drop(storage);
    guard.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(value))
}

fn amount<'a, H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
    options: Options,
    digits: &'a mut [u8; WIDTH],
) -> Result<Option<Localized<'a>>, Fault<H::Error>>
where
    H: HeapHost,
{
    let number = match value {
        Value::String(id) => {
            let mut prefix = [0; WIDTH];
            let parsed = number_parse::intl(heap.string(id)?, &mut prefix, || {
                budget.charge(host, Resource::Fuel, 1)
            })?
            .ok_or(Fault::InvalidState)?;
            match parsed {
                Intl::Special(value) => value,
                Intl::Exact {
                    digits: input,
                    exponent,
                    negative,
                    sticky,
                } => {
                    let value =
                        Magnitude::new(input, exponent, sticky).map_err(|_| Fault::InvalidState)?;
                    let amount = Localized::decimal(value, negative, options, digits)
                        .map_err(|_| Fault::InvalidState)?;
                    return Ok(Some(amount));
                }
            }
        }
        Value::BigInt(id) if id == BigIntId::new(0) => 0.0,
        // The caller must supply the integer store to resolve a nonzero ID.
        Value::BigInt(_) => return Err(Fault::Unsupported),
        Value::Undefined
        | Value::Null
        | Value::Boolean(_)
        | Value::Number(_)
        | Value::Object(_)
        | Value::Symbol(_) => {
            let Some(number) = coerce::to_number(host, budget, heap, value)? else {
                return Ok(None);
            };
            number
        }
    };
    let amount = Localized::number(number, options, digits).map_err(|_| Fault::InvalidState)?;
    Ok(Some(amount))
}

const fn data(part: Part<'_>) -> Data<'_> {
    match part {
        Part::Text(text) => Data::String(text),
        Part::Digits(units) => Data::Units(units),
    }
}

fn measure<H>(
    host: &H,
    budget: &mut Budget,
    pattern: &Pattern<'_>,
    output: Output,
) -> Result<Size, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut size = match output {
        Output::Text => Size { slots: 1, units: 0 },
        Output::Parts => Size::array(),
        Output::Plural(kind) => {
            return Ok(Size {
                slots: 1,
                units: pattern.category(kind).len(),
            });
        }
    };
    pattern.visit(|kind, part, source| {
        budget.charge(host, Resource::Fuel, 1)?;
        if matches!(output, Output::Parts) {
            return size.part(kind, data(part), source);
        }
        let len = match part {
            Part::Text(text) => text.encode_utf16().count(),
            Part::Digits(units) => units.len(),
        };
        size.units = size.units.checked_add(len).ok_or(Fault::Overflow)?;
        Ok(())
    })?;
    Ok(size)
}

fn render<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    pattern: &Pattern<'_>,
    output: Output,
    size: Size,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Output::Plural(kind) = output {
        let id = heap.intern_str(host, budget, pattern.category(kind))?;
        return Ok(Value::String(id));
    }
    if matches!(output, Output::Parts) {
        let parts = Parts::new(host, budget, heap)?;
        pattern
            .visit(|kind, part, source| parts.push(host, budget, heap, kind, data(part), source))?;
        return Ok(parts.value());
    }
    let id = heap.create_string(host, budget, size.units, |_, dest, budget| {
        let mut units = dest.iter_mut();
        pattern.visit(|_, part, _| {
            let mut write = |code| {
                budget.charge(host, Resource::Fuel, 1)?;
                *units.next().ok_or(Fault::Capacity)? = code;
                Ok(())
            };
            match part {
                Part::Text(text) => {
                    for code in text.encode_utf16() {
                        write(code)?;
                    }
                }
                Part::Digits(text) => {
                    for &code in text {
                        write(code)?;
                    }
                }
            }
            Ok(())
        })?;
        if units.len() != 0 {
            return Err(Fault::InvalidState);
        }
        Ok(size.units)
    })?;
    Ok(Value::String(id))
}

/// Build a fresh reflection of the formatter's resolved internal slots.
pub async fn resolved<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locale: StringId,
    options: Options,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut unit_name = [0; UNIT_WIDTH];
    let fields = fields(locale, &options, &mut unit_name).ok_or(Fault::InvalidState)?;
    let iter = || fields.iter().copied().flatten();
    let mut size = Size::default();
    size.record(iter())?;
    heap.reserve(host, budget, size.slots, size.units).await?;
    let mut batch = heap.batch();
    let value = intl_record::record(host, budget, &mut batch, iter())?;
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(value))
}

/// Build ECMA-402 Table 28 in property creation order. Inactive fields
/// are omitted, including both fraction bounds for significant precision.
fn fields<'a>(
    locale: StringId,
    options: &'a Options,
    unit_name: &'a mut [u8; UNIT_WIDTH],
) -> Option<[Option<(&'static str, Data<'a>)>; 21]> {
    let (currency, currency_display, currency_sign) = if let Style::Currency {
        code,
        display,
        sign,
    } = &options.style
    {
        (Some(code.code()?), Some(display.name()), Some(sign.name()))
    } else {
        (None, None, None)
    };
    let (unit, unit_display) = if let Style::Unit { unit, display } = options.style {
        (Some(unit.identifier(unit_name)?), Some(display.name()))
    } else {
        (None, None)
    };
    let precision = options.digits.precision();
    let (fraction, significant) = match precision {
        Precision::Fraction(range) => (Some(range), None),
        Precision::Significant(range) => (None, Some(range)),
        Precision::More {
            fraction,
            significant,
        }
        | Precision::Less {
            fraction,
            significant,
        } => (Some(fraction), Some(significant)),
    };
    let grouping = match options.grouping {
        Grouping::Auto => Data::String("auto"),
        Grouping::Always => Data::String("always"),
        Grouping::Min2 => Data::String("min2"),
        Grouping::Off => Data::Value(Value::Boolean(false)),
    };
    let compact = if let Notation::Compact(display) = options.notation {
        Some(display.name())
    } else {
        None
    };
    let number = |n: u8| Data::Value(Value::Number(f64::from(n)));
    Some([
        Some(("locale", Data::Value(Value::String(locale)))),
        Some(("numberingSystem", Data::String(options.system.name()))),
        Some(("style", Data::String(options.style.name()))),
        currency.map(|s| ("currency", Data::String(s))),
        currency_display.map(|s| ("currencyDisplay", Data::String(s))),
        currency_sign.map(|s| ("currencySign", Data::String(s))),
        unit.map(|s| ("unit", Data::String(s))),
        unit_display.map(|s| ("unitDisplay", Data::String(s))),
        Some(("minimumIntegerDigits", number(options.digits.integer()))),
        fraction.map(|r| ("minimumFractionDigits", number(r.min))),
        fraction.map(|r| ("maximumFractionDigits", number(r.max))),
        significant.map(|r| ("minimumSignificantDigits", number(r.min))),
        significant.map(|r| ("maximumSignificantDigits", number(r.max))),
        Some(("useGrouping", grouping)),
        Some(("notation", Data::String(options.notation.name()))),
        compact.map(|s| ("compactDisplay", Data::String(s))),
        Some(("signDisplay", Data::String(options.sign.name()))),
        Some((
            "roundingIncrement",
            Data::Value(Value::Number(f64::from(options.digits.increment()))),
        )),
        Some(("roundingMode", Data::String(options.mode.name()))),
        Some(("roundingPriority", Data::String(precision.name()))),
        Some(("trailingZeroDisplay", Data::String(options.trailing.name()))),
    ])
}
