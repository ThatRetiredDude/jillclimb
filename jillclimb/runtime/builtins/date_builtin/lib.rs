//! Date built-ins. The deterministic local time zone is UTC.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_date::Time;
use jillclimb_date_call::{Input, Setter};
use jillclimb_date_locale::Mode;
use jillclimb_date_string::{Format, FormatError, MAX_UNITS};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::DateMethod;
use jillclimb_policy::{Budget, Capability, Fault, Host, Resource};
use jillclimb_value::Value;

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Retains the original instant even if a getter changes the Date.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Date(jillclimb_date_call::Resume),
    Locale(Time, jillclimb_date_locale::Resume),
}

enum Action {
    Clock,
    Done(BuiltinStep),
    Convert(Input),
    Format(Format, Option<Time>),
    Locale(Mode, Time),
}

/// Operations which require a `[[DateValue]]` internal slot.
enum DateOperation {
    Get(fn(Time) -> f64),
    Set(Setter),
    Format(Format),
    Locale(Mode),
}

/// A single-step adapter for callers without an interpreter frame stack.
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
    match pin!(begin(host, budget, heap, method, call)).await? {
        CallStep::Complete(value) => Ok(value),
        CallStep::Call { .. } | CallStep::Forward { .. } => Err(Fault::Unsupported),
    }
}

/// Select a date operation. Guest code is always issued through a frame.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: DateMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() && method != DateMethod::Constructor {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
    let mut action = select(heap, method, call)?;
    budget.check(host)?;
    if matches!(action, Action::Clock) {
        let time = pin!(now(host, budget)).await?;
        action = if method == DateMethod::Now {
            Action::Done(BuiltinStep::Return(Value::Number(time.number())))
        } else if call.new_target.is_some() {
            Action::Convert(Input::Create(time))
        } else {
            // Date(...) ignores its arguments.
            Action::Format(Format::Local, Some(time))
        };
    }
    let result = match action {
        Action::Done(result) => result,
        Action::Format(format, time) => pin!(render(host, budget, heap, format, time)).await?,
        Action::Locale(mode, time) => {
            let step = pin!(jillclimb_date_locale::begin(
                host,
                budget,
                heap,
                call.arg(0),
                call.arg(1),
                mode
            ))
            .await?;
            return pin!(locale_string(host, budget, heap, time, step)).await;
        }
        Action::Convert(input) => {
            let step = pin!(input.begin(host, budget, heap, call)).await?;
            return Ok(step.map_resume(|next| Resume(Next::Date(next))));
        }
        Action::Clock => return Err(Fault::InvalidState),
    };
    Ok(CallStep::Complete(result))
}

/// Complete a nested invocation from the original Date frame.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    match resume.0 {
        Next::Date(next) => {
            let step = pin!(jillclimb_date_call::resume(
                host, budget, heap, next, call, result
            ))
            .await?;
            Ok(step.map_resume(|next| Resume(Next::Date(next))))
        }
        Next::Locale(time, next) => {
            let step = pin!(jillclimb_date_locale::resume(
                host, budget, heap, next, result
            ))
            .await?;
            pin!(locale_string(host, budget, heap, time, step)).await
        }
    }
}

fn select<H>(heap: &Heap<H>, method: DateMethod, call: Call<'_>) -> Result<Action, Fault<H::Error>>
where
    H: HeapHost,
{
    let operation = match method {
        DateMethod::Now => return Ok(Action::Clock),
        DateMethod::Constructor if call.new_target.is_none() || call.args.is_empty() => {
            return Ok(Action::Clock);
        }
        DateMethod::Constructor => return Ok(Action::Convert(Input::Construct)),
        DateMethod::Utc => return Ok(Action::Convert(Input::Utc)),
        DateMethod::Parse => return Ok(Action::Convert(Input::Parse)),
        DateMethod::ToJson => return Ok(Action::Convert(Input::Json)),
        DateMethod::ToPrimitive => return Ok(Action::Convert(Input::Primitive)),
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
        return Ok(Action::Done(TYPE_ERROR));
    };
    let ObjectKind::Date(number) = heap.kind(id)? else {
        return Ok(Action::Done(TYPE_ERROR));
    };
    let time = Time::clip(number);
    Ok(match operation {
        DateOperation::Get(read) => Action::Done(BuiltinStep::Return(Value::Number(
            time.map_or(f64::NAN, read),
        ))),
        DateOperation::Set(setter) => Action::Convert(Input::Set(setter, time)),
        DateOperation::Format(format) => Action::Format(format, time),
        DateOperation::Locale(mode) => match time {
            Some(time) => Action::Locale(mode, time),
            // Invalid dates never read locale or option arguments.
            None => Action::Format(Format::Local, None),
        },
    })
}

async fn locale_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    time: Time,
    step: jillclimb_date_locale::Step,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    match step {
        jillclimb_date_locale::Step::Invoke(call) => {
            Ok(call.map_resume(|next| Resume(Next::Locale(time, next))))
        }
        jillclimb_date_locale::Step::Ready(resolved) => {
            let text = pin!(jillclimb_date_locale::format(
                host,
                budget,
                heap,
                time,
                resolved.options
            ))
            .await?;
            Ok(CallStep::Complete(BuiltinStep::Return(Value::String(text))))
        }
    }
}

/// Read the original clock service, including for Intl date formatting.
pub async fn now<H>(host: &H, budget: &mut Budget) -> Result<Time, Fault<H::Error>>
where
    H: Host,
{
    let value = pin!(budget.host_call(host, || host.utc_millis()))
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
