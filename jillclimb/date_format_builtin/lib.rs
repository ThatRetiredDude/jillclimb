//! `Intl.DateTimeFormat` built-ins for deterministic English date patterns.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt::{Display, Write};

use call::{BuiltinStep, Call, ErrorKind};
use coerce::to_number;
use date::Time;
use date_locale::{Locale, Mode};
use date_parts::Request;
use date_style::{Options, TimeZone};
use heap::{Heap, HeapHost, ObjectKind};
use intl_record::{Data, Size, record};
use intrinsic::{DateTimeFormatMethod, Intrinsic};
use policy::{Budget, Fault, Resource};
use to_object::get_prototype_from_constructor;
use utf16::Writer;
use value::{ObjectId, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// The constructor works with or without `new`. Legacy construction on
/// an existing receiver is optional and deliberately left disabled.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: DateTimeFormatMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() && method != DateTimeFormatMethod::Constructor {
        return Ok(TYPE_ERROR);
    }
    match method {
        DateTimeFormatMethod::Constructor => construct(host, budget, heap, call).await,
        DateTimeFormatMethod::SupportedLocalesOf => {
            locale_list::supported(host, budget, heap, call.arg(0), call.arg(1)).await
        }
        DateTimeFormatMethod::Format
        | DateTimeFormatMethod::ResolvedOptions
        | DateTimeFormatMethod::FormatToParts
        | DateTimeFormatMethod::FormatRange
        | DateTimeFormatMethod::FormatRangeToParts => {
            prototype(host, budget, heap, method, call).await
        }
    }
}

/// Invoke a cached format function. Its receiver is ignored.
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
    let ObjectKind::DateTimeFormat { options, .. } = heap.kind(formatter)? else {
        return Err(Fault::InvalidState);
    };
    let time = match instant(host, budget, heap, call.arg(0)).await? {
        Ok(time) => time,
        Err(error) => return Ok(BuiltinStep::Error(error)),
    };
    let id = date_locale::format(host, budget, heap, time, options).await?;
    Ok(BuiltinStep::Return(Value::String(id)))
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
    let target = call
        .new_target
        .unwrap_or(heap.intrinsic(Intrinsic::DateTimeFormat)?);
    let prototype = get_prototype_from_constructor(
        host,
        budget,
        heap,
        target,
        Intrinsic::DateTimeFormatPrototype,
    )?;
    let resolved = match date_locale::resolve(
        host,
        budget,
        heap,
        call.arg(0),
        call.arg(1),
        Mode::Constructor,
    )
    .await?
    {
        Ok(resolved) => resolved,
        Err(error) => return Ok(BuiltinStep::Error(error)),
    };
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
    Ok(BuiltinStep::Return(Value::Object(id)))
}

async fn prototype<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: DateTimeFormatMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(id) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    let ObjectKind::DateTimeFormat {
        locale, options, ..
    } = heap.kind(id)?
    else {
        return Ok(TYPE_ERROR);
    };
    let request = match method {
        DateTimeFormatMethod::Format => {
            let function = format_object::bound(host, budget, heap, id).await?;
            return Ok(BuiltinStep::Return(Value::Object(function)));
        }
        DateTimeFormatMethod::ResolvedOptions => {
            let value = resolved_options(host, budget, heap, locale, options).await?;
            return Ok(BuiltinStep::Return(value));
        }
        DateTimeFormatMethod::FormatToParts => {
            match instant(host, budget, heap, call.arg(0)).await? {
                Ok(time) => Request::Parts(time),
                Err(error) => return Ok(BuiltinStep::Error(error)),
            }
        }
        DateTimeFormatMethod::FormatRange | DateTimeFormatMethod::FormatRangeToParts => {
            match range(host, budget, heap, method, call)? {
                Ok(request) => request,
                Err(error) => return Ok(BuiltinStep::Error(error)),
            }
        }
        DateTimeFormatMethod::SupportedLocalesOf | DateTimeFormatMethod::Constructor => {
            return Err(Fault::InvalidState);
        }
    };
    Ok(BuiltinStep::Return(
        request.render(host, budget, heap, options).await?,
    ))
}

async fn instant<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
) -> Result<Result<Time, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(value, Value::Undefined) {
        return Ok(Ok(date_builtin::now(host, budget).await?));
    }
    // TODO(anp) Resume object-to-number conversions in a guest frame.
    let Some(number) = to_number(host, budget, heap, value)? else {
        return Ok(Err(ErrorKind::Type));
    };
    Ok(Time::clip(number).ok_or(ErrorKind::Range))
}

fn range<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    method: DateTimeFormatMethod,
    call: Call<'_>,
) -> Result<Result<Request, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    let x = call.arg(0);
    let y = call.arg(1);
    if matches!(x, Value::Undefined) || matches!(y, Value::Undefined) {
        return Ok(Err(ErrorKind::Type));
    }
    let Some(x) = to_number(host, budget, heap, x)? else {
        return Ok(Err(ErrorKind::Type));
    };
    let Some(y) = to_number(host, budget, heap, y)? else {
        return Ok(Err(ErrorKind::Type));
    };
    // Both conversions precede TimeClip. The two dates need not be ordered.
    let (Some(start), Some(end)) = (Time::clip(x), Time::clip(y)) else {
        return Ok(Err(ErrorKind::Range));
    };
    let request = if method == DateTimeFormatMethod::FormatRange {
        Request::Range(start, end)
    } else {
        Request::RangeParts(start, end)
    };
    Ok(Ok(request))
}

async fn resolved_options<H>(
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
