//! Reflect number and plural options using ordered data properties.
#![no_std]
#![forbid(unsafe_code)]

use core::iter::once;
use core::pin::pin;

use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intl_record::{Data, Size};
use jillclimb_number_options::Name;
use jillclimb_number_style::{
    DigitOptions, Grouping, Notation, Options, PluralOptions, Precision, RoundingMode, Style,
    TrailingZero,
};
use jillclimb_number_unit::UNIT_WIDTH;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{StringId, Value};

type Field<'a> = (&'static str, Data<'a>);

/// Build ECMA-402 Table 28. Inactive precision and style fields
/// are omitted, including fractional bounds for significant precision.
pub async fn number<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locale: StringId,
    options: Options,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let grouping = match options.grouping {
        Grouping::Auto => Data::String("auto"),
        Grouping::Always => Data::String("always"),
        Grouping::Min2 => Data::String("min2"),
        Grouping::Off => Data::Value(Value::Boolean(false)),
    };

    let mut unit_name = [0; UNIT_WIDTH];
    let style = style(locale, &options, &mut unit_name).ok_or(Fault::InvalidState)?;
    let bounds = bounds(options.digits);
    let layout = [
        Some(("useGrouping", grouping)),
        Some(("notation", Data::String(options.notation.name()))),
        compact(options.notation),
        Some(("signDisplay", Data::String(options.sign.name()))),
    ];
    let rounding = rounding(options.digits, options.mode, options.trailing);
    let fields = || {
        style
            .iter()
            .chain(&bounds)
            .chain(&layout)
            .copied()
            .flatten()
            .chain(rounding.iter().copied())
    };
    let mut size = Size::default();
    size.record(fields())?;
    pin!(heap.reserve(host, budget, size.slots, size.units)).await?;
    let mut batch = heap.batch();
    let object = jillclimb_intl_record::record(host, budget, &mut batch, fields())?;
    budget.check(host)?;
    batch.commit();
    Ok(object)
}

/// Build Table 32 and its fresh category array in the same batch.
/// Neither object is published separately on failure.
pub async fn plural<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    options: PluralOptions,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let service = [
        Some(("locale", Data::String(options.locale.name()))),
        Some(("type", Data::String(options.kind.name()))),
        Some(("notation", Data::String(options.notation.name()))),
        compact(options.notation),
    ];
    let bounds = bounds(options.digits);
    let rounding = rounding(options.digits, options.mode, options.trailing);
    let fields = |categories| {
        service
            .iter()
            .chain(&bounds)
            .copied()
            .flatten()
            .chain(once(("pluralCategories", Data::Value(categories))))
            .chain(rounding.iter().copied())
    };
    let names = options
        .locale
        .categories(options.kind)
        .iter()
        .map(|name| name.name());
    let mut size = Size::strings(host, budget, names.clone())?;
    size.record(fields(Value::Undefined))?;
    pin!(heap.reserve(host, budget, size.slots, size.units)).await?;
    let mut batch = heap.batch();
    let categories = jillclimb_intl_record::strings(host, budget, &mut batch, names)?;
    let object = jillclimb_intl_record::record(host, budget, &mut batch, fields(categories))?;
    budget.check(host)?;
    batch.commit();
    Ok(object)
}

fn compact(notation: Notation) -> Option<Field<'static>> {
    if let Notation::Compact(display) = notation {
        Some(("compactDisplay", Data::String(display.name())))
    } else {
        None
    }
}

fn style<'a>(
    locale: StringId,
    options: &'a Options,
    unit_name: &'a mut [u8; UNIT_WIDTH],
) -> Option<[Option<Field<'a>>; 8]> {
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
    Some([
        Some(("locale", Data::Value(Value::String(locale)))),
        Some(("numberingSystem", Data::String(options.system.name()))),
        Some(("style", Data::String(options.style.name()))),
        currency.map(|s| ("currency", Data::String(s))),
        currency_display.map(|s| ("currencyDisplay", Data::String(s))),
        currency_sign.map(|s| ("currencySign", Data::String(s))),
        unit.map(|s| ("unit", Data::String(s))),
        unit_display.map(|s| ("unitDisplay", Data::String(s))),
    ])
}

fn bounds(digits: DigitOptions) -> [Option<Field<'static>>; 5] {
    let (fraction, significant) = match digits.precision() {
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
    let number = |n: u8| Data::Value(Value::Number(f64::from(n)));
    [
        Some(("minimumIntegerDigits", number(digits.integer()))),
        fraction.map(|r| ("minimumFractionDigits", number(r.min))),
        fraction.map(|r| ("maximumFractionDigits", number(r.max))),
        significant.map(|r| ("minimumSignificantDigits", number(r.min))),
        significant.map(|r| ("maximumSignificantDigits", number(r.max))),
    ]
}

fn rounding(
    digits: DigitOptions,
    mode: RoundingMode,
    trailing: TrailingZero,
) -> [Field<'static>; 4] {
    [
        (
            "roundingIncrement",
            Data::Value(Value::Number(f64::from(digits.increment()))),
        ),
        ("roundingMode", Data::String(mode.name())),
        ("roundingPriority", Data::String(digits.precision().name())),
        ("trailingZeroDisplay", Data::String(trailing.name())),
    ]
}
