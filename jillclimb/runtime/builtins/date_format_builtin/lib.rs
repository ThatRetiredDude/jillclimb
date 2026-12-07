//! `Intl.DateTimeFormat` built-ins for deterministic date patterns.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt::{Display, Write};

use jillclimb_date_locale::{Locale, Resolved};
use jillclimb_date_style::{Options, TimeZone};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intl_record::{Data, Size, record};
use jillclimb_policy::{Budget, Fault};
use jillclimb_utf16::Writer;
use jillclimb_value::{ObjectId, StringId, Value};

/// Install resolved slots only after all observable constructor steps.
pub async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prototype: ObjectId,
    resolved: Resolved,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut buffer = [0; Locale::MAX_UNITS];
    let spelling = spelling(&mut buffer, resolved.locale)?;
    heap.reserve(host, budget, 2, spelling.len()).await?;
    let mut batch = heap.batch();
    let locale = batch.intern(host, budget, spelling)?;
    let kind = ObjectKind::DateTimeFormat {
        locale,
        options: resolved.options,
        bound: None,
    };
    let id = batch.create_object(host, budget, kind, Some(prototype))?;
    budget.check(host)?;
    batch.commit();
    Ok(id)
}

/// Return a fresh, ordered record from the immutable internal slots.
pub async fn resolved_options<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locale: StringId,
    options: Options,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut buffer = [0; TimeZone::WIDTH];
    let zone = spelling(&mut buffer, options.settings().time_zone)?;
    let mut size = Size::default();
    size.record(fields(locale, options, zone))?;
    heap.reserve(host, budget, size.slots, size.units).await?;
    let mut batch = heap.batch();
    let value = record(host, budget, &mut batch, fields(locale, options, zone))?;
    budget.check(host)?;
    batch.commit();
    Ok(value)
}

// ECMA-402 Table 15. A time style exposes its hour cycle, but keeps
// component options absent, so reusing the result cannot conflict.
fn fields(
    locale: StringId,
    options: Options,
    zone: &[u16],
) -> impl Iterator<Item = (&'static str, Data<'_>)> {
    let settings = options.settings();
    let f = settings.fields;
    let has_hour = options.fields().hour.is_some();
    [
        Some(("locale", Data::Value(Value::String(locale)))),
        Some(("calendar", Data::String(settings.calendar.name()))),
        Some((
            "numberingSystem",
            Data::String(settings.numbering_system.name()),
        )),
        Some(("timeZone", Data::Units(zone))),
        has_hour.then_some(("hourCycle", Data::String(settings.hour_cycle.name()))),
        has_hour.then_some((
            "hour12",
            Data::Value(Value::Boolean(settings.hour_cycle.is_twelve_hour())),
        )),
        f.weekday.map(|v| ("weekday", Data::String(v.name()))),
        f.era.map(|v| ("era", Data::String(v.name()))),
        f.year.map(|v| ("year", Data::String(v.name()))),
        f.month.map(|v| ("month", Data::String(v.name()))),
        f.day.map(|v| ("day", Data::String(v.name()))),
        f.day_period.map(|v| ("dayPeriod", Data::String(v.name()))),
        f.hour.map(|v| ("hour", Data::String(v.name()))),
        f.minute.map(|v| ("minute", Data::String(v.name()))),
        f.second.map(|v| ("second", Data::String(v.name()))),
        f.fraction.map(|v| {
            (
                "fractionalSecondDigits",
                Data::Value(Value::Number(f64::from(v.digits()))),
            )
        }),
        f.zone_name
            .map(|v| ("timeZoneName", Data::String(v.name()))),
        settings
            .date_style
            .map(|v| ("dateStyle", Data::String(v.name()))),
        settings
            .time_style
            .map(|v| ("timeStyle", Data::String(v.name()))),
    ]
    .into_iter()
    .flatten()
}

fn spelling<E>(buffer: &mut [u16], value: impl Display) -> Result<&[u16], Fault<E>> {
    let len = buffer.len();
    let mut writer = Writer::new(buffer);
    write!(writer, "{value}").map_err(|_| Fault::InvalidState)?;
    let used = len
        .checked_sub(writer.remaining())
        .ok_or(Fault::InvalidState)?;
    buffer.get(..used).ok_or(Fault::InvalidState)
}
