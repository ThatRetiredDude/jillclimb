//! Realm storage and locale resolution for ECMA-402 number formatting.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intl_record::{Data, Parts, Size, Source};
use intrinsic::{Intrinsic, NumberFormatMethod};
use number_localize::Localized;
use number_options::Name;
use number_parse::Intl;
use number_round::{Magnitude, WIDTH};
use number_style::{Grouping, Notation, Options, Precision, Style};
use number_unit::UNIT_WIDTH;
use policy::{Budget, Fault, Resource};
use to_object::get_prototype_from_constructor;
use value::{BigIntId, ObjectId, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

enum Pattern<'a> {
    Single(Localized<'a>),
    Approximate(Localized<'a>),
    Range(Localized<'a>, Localized<'a>),
}

impl Pattern<'_> {
    fn visit<E>(
        &self,
        mut emit: impl FnMut(&'static str, &str, Option<Source>) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        match self {
            Self::Single(amount) => amount.parts(|kind, text| emit(kind, text, None)),
            Self::Approximate(amount) => {
                emit("approximatelySign", "~", Some(Source::Shared))?;
                amount.parts(|kind, text| emit(kind, text, Some(Source::Shared)))
            }
            Self::Range(start, end) => {
                // CollapseNumberRange permits keeping both complete patterns.
                start.parts(|kind, text| emit(kind, text, Some(Source::Start)))?;
                emit("literal", "–", Some(Source::Shared))?;
                end.parts(|kind, text| emit(kind, text, Some(Source::End)))
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Output {
    Text,
    Parts,
}

/// `NumberFormat` methods use the receiver's internal slots.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: NumberFormatMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if method == NumberFormatMethod::Constructor {
        return pin!(construct(host, budget, heap, call)).await;
    }
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    if method == NumberFormatMethod::SupportedLocalesOf {
        return pin!(locale_list::supported(
            host,
            budget,
            heap,
            call.arg(0),
            call.arg(1)
        ))
        .await;
    }
    let Value::Object(id) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    let ObjectKind::NumberFormat {
        locale, options, ..
    } = heap.kind(id)?
    else {
        return Ok(TYPE_ERROR);
    };
    let (end, output) = match method {
        NumberFormatMethod::ResolvedOptions => {
            return pin!(resolved(host, budget, heap, locale, options)).await;
        }
        NumberFormatMethod::Format => {
            let function = pin!(format_object::bound(host, budget, heap, id)).await?;
            return Ok(BuiltinStep::Return(Value::Object(function)));
        }
        NumberFormatMethod::FormatToParts => (None, Output::Parts),
        NumberFormatMethod::FormatRange => (Some(call.arg(1)), Output::Text),
        NumberFormatMethod::FormatRangeToParts => (Some(call.arg(1)), Output::Parts),
        NumberFormatMethod::Constructor | NumberFormatMethod::SupportedLocalesOf => {
            return Err(Fault::InvalidState);
        }
    };
    pin!(format(
        host,
        budget,
        heap,
        options,
        call.arg(0),
        end,
        output
    ))
    .await
}

/// Invoke a cached format function regardless of the caller's receiver.
pub async fn invoke<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    formatter: ObjectId,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    let ObjectKind::NumberFormat { options, .. } = heap.kind(formatter)? else {
        return Err(Fault::InvalidState);
    };
    pin!(format(
        host,
        budget,
        heap,
        options,
        call.arg(0),
        None,
        Output::Text
    ))
    .await
}

async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let target = match call.new_target {
        Some(id) => id,
        None => heap.intrinsic(Intrinsic::NumberFormat)?,
    };
    let prototype = get_prototype_from_constructor(
        host,
        budget,
        heap,
        target,
        Intrinsic::NumberFormatPrototype,
    )?;
    let resolved = match pin!(number_options::resolve(
        host,
        budget,
        heap,
        call.arg(0),
        call.arg(1)
    ))
    .await?
    {
        Ok(resolved) => resolved,
        Err(error) => return Ok(BuiltinStep::Error(error)),
    };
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
    let mut digits = [0; WIDTH];
    let formatted = Localized::number(number, resolved.options, &mut digits)
        .map_err(|_| Fault::InvalidState)?;
    pin!(render(
        host,
        budget,
        heap,
        &Pattern::Single(formatted),
        Output::Text
    ))
    .await
}

async fn format<H>(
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
    if let Some(last) = end
        && (matches!(start, Value::Undefined) || matches!(last, Value::Undefined))
    {
        return Ok(TYPE_ERROR);
    }
    let mut first = [0; WIDTH];
    let mut last = [0; WIDTH];
    let Some(start) = amount(host, budget, heap, start, options, &mut first)? else {
        return Ok(TYPE_ERROR);
    };
    let pattern = if let Some(end) = end {
        let Some(end) = amount(host, budget, heap, end, options, &mut last)? else {
            return Ok(TYPE_ERROR);
        };
        if start.is_nan() || end.is_nan() {
            return Ok(BuiltinStep::Error(ErrorKind::Range));
        }
        if start.same_display(&end) {
            Pattern::Approximate(start)
        } else {
            Pattern::Range(start, end)
        }
    } else {
        Pattern::Single(start)
    };
    pin!(render(host, budget, heap, &pattern, output)).await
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
        // TODO(anp) Obtain nonzero values from the integer store.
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

async fn render<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    pattern: &Pattern<'_>,
    output: Output,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut size = match output {
        Output::Text => Size { slots: 1, units: 0 },
        Output::Parts => Size::array(),
    };
    pattern.visit(|kind, text, source| {
        budget.charge(host, Resource::Fuel, 1)?;
        match output {
            Output::Text => {
                size.units = size
                    .units
                    .checked_add(text.encode_utf16().count())
                    .ok_or(Fault::Overflow)?;
            }
            Output::Parts => size.part(kind, Data::String(text), source)?,
        }
        Ok(())
    })?;
    heap.reserve(host, budget, size.slots, size.units).await?;
    if matches!(output, Output::Parts) {
        let mut batch = heap.batch();
        let parts = Parts::new(host, budget, &mut batch)?;
        pattern.visit(|kind, text, source| {
            parts.push(host, budget, &mut batch, kind, Data::String(text), source)
        })?;
        budget.check(host)?;
        batch.commit();
        return Ok(BuiltinStep::Return(parts.value()));
    }
    let id = heap.create_string(host, budget, size.units, |_, dest, budget| {
        let mut units = dest.iter_mut();
        pattern.visit(|_, text, _| {
            for code in text.encode_utf16() {
                budget.charge(host, Resource::Fuel, 1)?;
                *units.next().ok_or(Fault::Capacity)? = code;
            }
            Ok(())
        })?;
        if units.len() != 0 {
            return Err(Fault::InvalidState);
        }
        Ok(size.units)
    })?;
    Ok(BuiltinStep::Return(Value::String(id)))
}

async fn resolved<H>(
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
