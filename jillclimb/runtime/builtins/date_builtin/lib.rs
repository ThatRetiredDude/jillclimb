//! Date built-ins. The deterministic local time zone is UTC.

#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_clock::ClockHost;
use jillclimb_date::Time;
use jillclimb_date_call::{Input, Setter};
use jillclimb_date_locale::Mode;
use jillclimb_date_string::{Format, FormatError, MAX_UNITS};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::DateMethod;
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_value::{ObjectId, Value};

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
    Clock(ClockUse),
    Done(BuiltinStep),
    Convert(Input),
    Format(Format, Option<Time>),
    Locale(Mode, Time),
}

enum ClockUse {
    Now,
    Construct(ObjectId),
    Format,
}

/// Operations which require a `[[DateValue]]` internal slot.
enum DateOperation {
    Get(fn(Time) -> f64),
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
    H: HeapHost + ClockHost<<H as Host>::Error>,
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
    H: HeapHost + ClockHost<<H as Host>::Error>,
{
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() && method != DateMethod::Constructor {
        return Ok(CallStep::Complete(TYPE_ERROR));
    }
    let action = select(heap, method, call)?;
    budget.check(host)?;
    let input = match action {
        Action::Clock(operation) => {
            let time = pin!(jillclimb_clock::now(host, budget)).await?;
            match operation {
                ClockUse::Now => {
                    return Ok(CallStep::Complete(BuiltinStep::Return(Value::Number(
                        time.number(),
                    ))));
                }
                ClockUse::Construct(target) => Input::Create(target, time),
                ClockUse::Format => {
                    let result =
                        pin!(render(host, budget, heap, Format::Local, Some(time))).await?;
                    return Ok(CallStep::Complete(result));
                }
            }
        }
        Action::Done(result) => return Ok(CallStep::Complete(result)),
        Action::Format(format, time) => {
            let result = pin!(render(host, budget, heap, format, time)).await?;
            return Ok(CallStep::Complete(result));
        }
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
        Action::Convert(input) => input,
    };
    let step = pin!(input.begin(host, budget, heap, call)).await?;
    Ok(step.map_resume(|next| Resume(Next::Date(next))))
}

/// Complete a nested invocation from the original Date frame.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    match resume.0 {
        Next::Date(next) => {
            let step = pin!(jillclimb_date_call::resume(
                host, budget, heap, next, result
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
    let set = |setter| Ok(Action::Convert(Input::Set(setter)));
    let operation = match method {
        DateMethod::Now => return Ok(Action::Clock(ClockUse::Now)),
        DateMethod::Constructor => {
            return Ok(match call.new_target {
                Some(target) if !call.args.is_empty() => Action::Convert(Input::Construct(target)),
                Some(target) => Action::Clock(ClockUse::Construct(target)),
                // Date(...) ignores its arguments.
                None => Action::Clock(ClockUse::Format),
            });
        }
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
        DateMethod::SetTime => return set(Setter::Time),
        DateMethod::SetYear => return set(Setter::Year),
        DateMethod::SetFullYear | DateMethod::SetUtcFullYear => return set(Setter::FullYear),
        DateMethod::SetMonth | DateMethod::SetUtcMonth => return set(Setter::Month),
        DateMethod::SetDate | DateMethod::SetUtcDate => return set(Setter::Day),
        DateMethod::SetHours | DateMethod::SetUtcHours => return set(Setter::Hour),
        DateMethod::SetMinutes | DateMethod::SetUtcMinutes => return set(Setter::Minute),
        DateMethod::SetSeconds | DateMethod::SetUtcSeconds => return set(Setter::Second),
        DateMethod::SetMilliseconds | DateMethod::SetUtcMilliseconds => {
            return set(Setter::Millisecond);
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
    let ObjectKind::Date(date) = heap.kind(id)? else {
        return Ok(Action::Done(TYPE_ERROR));
    };
    let time = date.time();
    Ok(match operation {
        DateOperation::Get(read) => Action::Done(BuiltinStep::Return(Value::Number(
            time.map_or(f64::NAN, read),
        ))),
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
                resolved.options()
            ))
            .await?;
            Ok(CallStep::Complete(BuiltinStep::Return(Value::String(text))))
        }
    }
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
    pin!(heap.reserve(host, budget, 1, text.len())).await?;
    Ok(BuiltinStep::Return(Value::String(
        heap.intern(host, budget, text)?,
    )))
}
