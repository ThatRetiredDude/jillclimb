//! Read and reflect duration formatter options in ECMA-402 table order.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint_store::BigIntHost;
use call::ErrorKind;
use duration::Unit;
use duration_style::{Builder, Locale, Options, Style, UnitStyle, display_name};
use heap::HeapHost;
use intl_record::{Data, Size};
use locale_list::Number;
use numbering_system::System;
use policy::{Fault, Resource};
use temporal_object::{Context, Error};
use temporal_read::{Cast, Request};
use value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub struct Fields {
    object: ObjectId,
    field: Field,
}

impl Fields {
    pub const fn new(object: ObjectId, selected: Number) -> Self {
        Self {
            object,
            field: Field::Matcher(selected),
        }
    }

    pub const fn request(self) -> Request {
        let name = match self.field {
            Field::Matcher(_) => "localeMatcher",
            Field::System(_) => "numberingSystem",
            Field::Style(..) => "style",
            Field::Unit(_, unit) => unit.plural(),
            Field::Display(_, unit, _) => display_name(unit),
            Field::Digits(_) => {
                return Request::Property(self.object, "fractionalDigits", Cast::Number);
            }
        };
        Request::Property(self.object, name, Cast::Text)
    }

    /// A read, including any guest primitive conversion, has completed.
    /// Reject invalid unit spellings before reading the display option.
    pub fn accept<H>(
        &mut self,
        cx: &mut Context<'_, H>,
        value: Value,
    ) -> Result<Option<Options>, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let absent = matches!(value, Value::Undefined);
        self.field = match self.field {
            Field::Matcher(selected) => {
                locale_list::parse_matcher(
                    cx.host,
                    cx.budget,
                    cx.heap,
                    (!absent).then_some(value),
                )??;
                Field::System(selected)
            }
            Field::System(selected) => {
                let mut system = selected.extension.unwrap_or_default();
                if !absent {
                    let Value::String(id) = value else {
                        return Err(Fault::InvalidState.into());
                    };
                    let text = cx.heap.string(id)?;
                    if !language_tag::is_well_formed_type(text, || {
                        cx.budget.charge(cx.host, Resource::Fuel, 1)
                    })? {
                        return Err(ErrorKind::Range.into());
                    }
                    if let Some(request) = System::parse(text) {
                        system = request;
                    }
                }
                Field::Style(selected.locale, system, Some(system) == selected.extension)
            }
            Field::Style(locale, system, extension) => {
                let style = if absent {
                    Style::Short
                } else {
                    cx.keyword(value, &Style::ALL.map(|s| (s.name(), s)))?
                };
                Field::Unit(Builder::new(locale, system, extension, style), Unit::Year)
            }
            Field::Unit(builder, unit) => {
                let style = if absent {
                    None
                } else {
                    let style = cx.keyword(value, &UnitStyle::ALL.map(|s| (s.name(), s)))?;
                    if !style.allowed(unit) {
                        return Err(ErrorKind::Range.into());
                    }
                    Some(style)
                };
                Field::Display(builder, unit, style)
            }
            Field::Display(mut builder, _, style) => {
                let always = if absent {
                    None
                } else {
                    Some(cx.keyword(value, &[("auto", false), ("always", true)])?)
                };
                builder.push(style, always).ok_or(ErrorKind::Range)?;
                match builder.unit() {
                    Some(next) => Field::Unit(builder, next),
                    None => Field::Digits(builder),
                }
            }
            Field::Digits(builder) => {
                let digits = if absent {
                    None
                } else {
                    let n = coerce::to_number(cx.host, cx.budget, cx.heap, value)?
                        .ok_or(ErrorKind::Type)?;
                    if !(0.0..=9.0).contains(&n) {
                        return Err(ErrorKind::Range.into());
                    }
                    Some(u8::try_from(binary::to_int32(n)).map_err(|_| Fault::InvalidState)?)
                };
                return Ok(Some(builder.finish(digits).ok_or(Fault::InvalidState)?));
            }
        };
        Ok(None)
    }
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Matcher(Number),
    System(Number),
    Style(Locale, System, bool),
    Unit(Builder, Unit),
    Display(Builder, Unit, Option<UnitStyle>),
    Digits(Builder),
}

pub async fn resolved<H>(
    cx: &mut Context<'_, H>,
    options: Options,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let mut name = [0; Locale::WIDTH];
    let name = options
        .locale()
        .spell(options.extension(), &mut name)
        .ok_or(Fault::InvalidState)?;
    let mut size = Size::default();
    size.record(fields(options, name))?;
    pin!(cx.heap.reserve(cx.host, cx.budget, size.slots, size.units)).await?;
    let mut batch = cx.heap.batch();
    let value = intl_record::record(cx.host, cx.budget, &mut batch, fields(options, name))?;
    cx.budget.check(cx.host)?;
    batch.commit();
    Ok(value)
}

fn fields(options: Options, name: &[u16]) -> impl Iterator<Item = (&'static str, Data<'_>)> {
    let first = [
        ("locale", Data::Units(name)),
        ("numberingSystem", Data::String(options.system().name())),
        ("style", Data::String(options.style().name())),
    ];
    let units = Unit::ALL
        .into_iter()
        .zip(options.units())
        .flat_map(|(unit, field)| {
            let display = if field.always { "always" } else { "auto" };
            [
                (unit.plural(), Data::String(field.style.name())),
                (display_name(unit), Data::String(display)),
            ]
        });
    let last = options.digits().map(|digits| {
        (
            "fractionalDigits",
            Data::Value(Value::Number(f64::from(digits))),
        )
    });
    first.into_iter().chain(units).chain(last)
}
