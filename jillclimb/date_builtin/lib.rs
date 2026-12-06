//! Date built-ins. The deterministic local time zone is UTC.

#![no_std]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, ErrorKind};
use coerce::{Text, to_number};
use date::{Time, full_year};
use date_locale::Mode;
use date_string::{Format, FormatError, MAX_UNITS, parse};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{DateMethod, Intrinsic};
use policy::{Budget, Capability, Fault, Host, Resource};
use to_object::get_prototype_from_constructor;
use value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const EPOCH: [f64; 7] = [1970.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];

/// Operations which require a `[[DateValue]]` internal slot.
enum DateOperation {
    Get(fn(Time) -> f64),
    Set(Setter),
    Format(Format),
    Locale(Mode),
}

#[derive(Clone, Copy)]
enum Setter {
    Year,
    FullYear,
    Month,
    Day,
    Hour,
    Minute,
    Second,
    Millisecond,
    Time,
}

impl Setter {
    fn apply<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        id: ObjectId,
        time: Option<Time>,
        args: &[Value],
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut fields = if let Some(time) = time {
            let parts = time.components();
            [
                f64::from(parts.year),
                f64::from(parts.month),
                f64::from(parts.day),
                f64::from(parts.hour),
                f64::from(parts.minute),
                f64::from(parts.second),
                f64::from(parts.millisecond),
            ]
        } else {
            EPOCH
        };
        let range = match self {
            Self::Time | Self::Year => 0..1,
            Self::FullYear => 0..3,
            Self::Month => 1..3,
            Self::Day => 2..3,
            Self::Hour => 3..7,
            Self::Minute => 4..7,
            Self::Second => 5..7,
            Self::Millisecond => 6..7,
        };
        let update = fields.get_mut(range).ok_or(Fault::InvalidState)?;
        if !numbers(host, budget, heap, args, update)? {
            return Ok(TYPE_ERROR);
        }
        // Even for an invalid date, coercion (including optional arguments)
        // precedes the early return. Only these three setters can restore it.
        if time.is_none() && !matches!(self, Self::Time | Self::Year | Self::FullYear) {
            return Ok(BuiltinStep::Return(Value::Number(f64::NAN)));
        }
        let [year, month, day, hour, minute, second, millisecond] = fields;
        let result = if matches!(self, Self::Time) {
            Time::clip(year)
        } else {
            let year = if matches!(self, Self::Year) {
                full_year(year)
            } else {
                year
            };
            Time::make(year, month, day, hour, minute, second, millisecond)
        };
        let number = result.map_or(f64::NAN, Time::number);
        budget.check(host)?;
        heap.set_kind(id, ObjectKind::Date(number))?;
        Ok(BuiltinStep::Return(Value::Number(number)))
    }
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: DateMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() && method != DateMethod::Constructor {
        return Ok(TYPE_ERROR);
    }
    let operation = match method {
        DateMethod::Constructor | DateMethod::Utc => {
            return construct(host, budget, heap, method, call).await;
        }
        DateMethod::Parse => {
            let Some(text) = Text::new(call.arg(0))? else {
                return Ok(TYPE_ERROR);
            };
            let time = parse(text.units(heap.strings()?)?);
            return Ok(BuiltinStep::Return(Value::Number(
                time.map_or(f64::NAN, Time::number),
            )));
        }
        DateMethod::Now => {
            let time = now(host, budget).await?;
            return Ok(BuiltinStep::Return(Value::Number(time.number())));
        }
        DateMethod::ToPrimitive => {
            // This method is generic. No Date internal slot is required.
            let (Value::Object(_), Value::String(hint)) = (call.receiver, call.arg(0)) else {
                return Ok(TYPE_ERROR);
            };
            let hint = heap.string(hint)?;
            if !["number", "default", "string"]
                .into_iter()
                .any(|name| hint.iter().copied().eq(name.encode_utf16()))
            {
                return Ok(TYPE_ERROR);
            }
            // TODO(anp) Resume OrdinaryToPrimitive through the guest frame stack.
            return Err(Fault::Unsupported);
        }
        DateMethod::ToJson => {
            if matches!(call.receiver, Value::Undefined | Value::Null) {
                return Ok(TYPE_ERROR);
            }
            // TODO(anp) Resume ToPrimitive and Invoke through the guest frame stack.
            return Err(Fault::Unsupported);
        }
        DateMethod::GetTime | DateMethod::ValueOf => DateOperation::Get(Time::number),
        DateMethod::GetTimezoneOffset => DateOperation::Get(|_| 0.0),
        DateMethod::GetYear => DateOperation::Get(|t| f64::from(t.components().year) - 1900.0),
        DateMethod::GetFullYear | DateMethod::GetUtcFullYear => {
            DateOperation::Get(|t| f64::from(t.components().year))
        }
        DateMethod::GetMonth | DateMethod::GetUtcMonth => {
            DateOperation::Get(|t| f64::from(t.components().month))
        }
        DateMethod::GetDate | DateMethod::GetUtcDate => {
            DateOperation::Get(|t| f64::from(t.components().day))
        }
        DateMethod::GetDay | DateMethod::GetUtcDay => {
            DateOperation::Get(|t| f64::from(t.components().weekday))
        }
        DateMethod::GetHours | DateMethod::GetUtcHours => {
            DateOperation::Get(|t| f64::from(t.components().hour))
        }
        DateMethod::GetMinutes | DateMethod::GetUtcMinutes => {
            DateOperation::Get(|t| f64::from(t.components().minute))
        }
        DateMethod::GetSeconds | DateMethod::GetUtcSeconds => {
            DateOperation::Get(|t| f64::from(t.components().second))
        }
        DateMethod::GetMilliseconds | DateMethod::GetUtcMilliseconds => {
            DateOperation::Get(|t| f64::from(t.components().millisecond))
        }
        DateMethod::SetTime => DateOperation::Set(Setter::Time),
        DateMethod::SetYear => DateOperation::Set(Setter::Year),
        DateMethod::SetFullYear | DateMethod::SetUtcFullYear => {
            DateOperation::Set(Setter::FullYear)
        }
        DateMethod::SetMonth | DateMethod::SetUtcMonth => DateOperation::Set(Setter::Month),
        DateMethod::SetDate | DateMethod::SetUtcDate => DateOperation::Set(Setter::Day),
        DateMethod::SetHours | DateMethod::SetUtcHours => DateOperation::Set(Setter::Hour),
        DateMethod::SetMinutes | DateMethod::SetUtcMinutes => DateOperation::Set(Setter::Minute),
        DateMethod::SetSeconds | DateMethod::SetUtcSeconds => DateOperation::Set(Setter::Second),
        DateMethod::SetMilliseconds | DateMethod::SetUtcMilliseconds => {
            DateOperation::Set(Setter::Millisecond)
        }
        DateMethod::ToString => DateOperation::Format(Format::Local),
        DateMethod::ToIsoString => DateOperation::Format(Format::Iso),
        DateMethod::ToUtcString => DateOperation::Format(Format::Utc),
        DateMethod::ToDateString => DateOperation::Format(Format::Date),
        DateMethod::ToTimeString => DateOperation::Format(Format::Time),
        DateMethod::ToLocaleString => DateOperation::Locale(Mode::Both),
        DateMethod::ToLocaleDateString => DateOperation::Locale(Mode::Date),
        DateMethod::ToLocaleTimeString => DateOperation::Locale(Mode::Time),
    };
    let Value::Object(id) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    let ObjectKind::Date(number) = heap.kind(id)? else {
        return Ok(TYPE_ERROR);
    };
    let time = Time::clip(number);
    let format = match operation {
        DateOperation::Get(read) => {
            return Ok(BuiltinStep::Return(Value::Number(
                time.map_or(f64::NAN, read),
            )));
        }
        DateOperation::Set(setter) => return setter.apply(host, budget, heap, id, time, call.args),
        DateOperation::Format(format) => format,
        DateOperation::Locale(mode) => {
            // Invalid dates return without reading either argument.
            if let Some(time) = time {
                return locale_string(host, budget, heap, time, mode, call).await;
            }
            Format::Local
        }
    };
    render(host, budget, heap, format, time).await
}

async fn locale_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    time: Time,
    mode: Mode,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let resolved =
        match date_locale::resolve(host, budget, heap, call.arg(0), call.arg(1), mode).await? {
            Ok(resolved) => resolved,
            Err(error) => return Ok(BuiltinStep::Error(error)),
        };
    let text = date_locale::format(host, budget, heap, time, resolved.options).await?;
    Ok(BuiltinStep::Return(Value::String(text)))
}

/// Read the original clock service, including for Intl date formatting.
pub async fn now<H>(host: &H, budget: &mut Budget) -> Result<Time, Fault<H::Error>>
where
    H: Host,
{
    let value = budget
        .host_call(host, || host.utc_millis())
        .await?
        .ok_or(Fault::MissingCapability(Capability::Clock))?;
    Time::from_millis(value).ok_or(Fault::InvalidState)
}

async fn render<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    format: Format,
    time: Option<Time>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut scratch = [0; MAX_UNITS];
    let text = match format.write(time, &mut scratch) {
        Ok(text) => text,
        Err(FormatError::InvalidTime) => return Ok(BuiltinStep::Error(ErrorKind::Range)),
        Err(FormatError::InvalidRepresentation) => return Err(Fault::InvalidState),
    };
    heap.reserve(host, budget, 1, text.len()).await?;
    Ok(BuiltinStep::Return(Value::String(
        heap.intern(host, budget, text)?,
    )))
}

async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: DateMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    if method == DateMethod::Constructor && call.new_target.is_none() {
        // Date(...) as a function ignores all arguments and reads the clock.
        let time = now(host, budget).await?;
        return render(host, budget, heap, Format::Local, Some(time)).await;
    }
    let time = if method == DateMethod::Constructor && call.args.is_empty() {
        Some(now(host, budget).await?)
    } else if method == DateMethod::Constructor && call.args.len() == 1 {
        match call.arg(0) {
            Value::Object(id) => {
                // Copy a Date without invoking any user-defined conversions.
                let ObjectKind::Date(number) = heap.kind(id)? else {
                    // TODO(anp) ToPrimitive with the default hint must resume guest code.
                    return Err(Fault::Unsupported);
                };
                Time::clip(number)
            }
            Value::String(id) => parse(heap.string(id)?),
            value @ (Value::Number(_)
            | Value::Boolean(_)
            | Value::Undefined
            | Value::Null
            | Value::BigInt(_)
            | Value::Symbol(_)) => {
                let Some(number) = to_number(host, budget, heap, value)? else {
                    return Ok(TYPE_ERROR);
                };
                Time::clip(number)
            }
        }
    } else {
        let mut fields = EPOCH;
        if !numbers(host, budget, heap, call.args, &mut fields)? {
            return Ok(TYPE_ERROR);
        }
        let [year, month, day, hour, minute, second, millisecond] = fields;
        Time::make(
            full_year(year),
            month,
            day,
            hour,
            minute,
            second,
            millisecond,
        )
    };
    let number = time.map_or(f64::NAN, Time::number);
    if method == DateMethod::Utc {
        return Ok(BuiltinStep::Return(Value::Number(number)));
    }
    let constructor = call.new_target.ok_or(Fault::InvalidState)?;
    let prototype =
        get_prototype_from_constructor(host, budget, heap, constructor, Intrinsic::DatePrototype)?;
    heap.reserve(host, budget, 1, 0).await?;
    let id = heap.create_object(host, budget, ObjectKind::Date(number), Some(prototype))?;
    Ok(BuiltinStep::Return(Value::Object(id)))
}

// The first argument is required. Omitted optional fields retain their
// defaults, but explicit undefined converts to NaN. Extra arguments are ignored.
fn numbers<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    args: &[Value],
    fields: &mut [f64],
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    if args.is_empty() {
        *fields.first_mut().ok_or(Fault::InvalidState)? = f64::NAN;
    }
    for (field, arg) in fields.iter_mut().zip(args) {
        let Some(number) = to_number(host, budget, heap, *arg)? else {
            return Ok(false);
        };
        *field = number;
    }
    Ok(true)
}
