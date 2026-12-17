//! Observable construction and invocation of `Intl.DateTimeFormat`.
//! Arguments and callbacks belong to the current VM frame.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_clock::ClockHost;
use jillclimb_coerce::to_number;
use jillclimb_constructor_prototype::Step as Prototype;
use jillclimb_date_locale::Mode;
use jillclimb_date_operand::{Operand, Selection};
use jillclimb_date_parts::Request;
use jillclimb_date_style::Options;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intl_legacy::{Access, Formatter, Request as Legacy};
use jillclimb_intrinsic::{DateTimeFormatMethod, Intrinsic};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_primitive::Hint;
use jillclimb_temporal_object::Instance;
use jillclimb_value::{ObjectId, Value};

pub use jillclimb_temporal_object::Class as TemporalClass;

const TYPE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Legacy(jillclimb_intl_legacy::Resume),
    Prototype(ObjectId),
    Options(Target, jillclimb_date_locale::Resume),
    Number(Display, jillclimb_primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Target {
    Construct(ObjectId),
    Locale(ObjectId),
}

#[derive(Clone, Copy, Debug)]
struct Display {
    options: Options,
    endpoint: Endpoint,
    output: Output,
}

impl Display {
    async fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + ClockHost<<H as Host>::Error>,
    {
        let mut value = call.arg(0);
        if matches!(self.endpoint, Endpoint::Start) {
            // Both arguments are required before either conversion.
            if matches!(value, Value::Undefined) || matches!(call.arg(1), Value::Undefined) {
                return Ok(TYPE);
            }
        } else if matches!(value, Value::Undefined) {
            // A supplied object's conversion to undefined still goes
            // through ToNumber and never authorizes a clock read.
            value = Value::Number(pin!(jillclimb_clock::now(host, budget)).await?.number());
        }
        let step = pin!(Input::begin(host, budget, heap, value)).await?;
        pin!(self.advance(host, budget, heap, call, step)).await
    }

    async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        mut step: Input,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (first, second) = loop {
            let operand = match step {
                Input::Ready(operand) => operand,
                Input::Number(CallStep::Complete(BuiltinStep::Return(value))) => {
                    let Some(number) = to_number(host, budget, heap, value)? else {
                        return Ok(TYPE);
                    };
                    Operand::Number(number)
                }
                Input::Number(step) => {
                    return Ok(step.map_resume(|next| Resume(Next::Number(self, next))));
                }
            };
            match self.endpoint {
                Endpoint::Single => break (operand, None),
                Endpoint::Start => {
                    // Both conversions precede brand, calendar and TimeClip checks.
                    self.endpoint = Endpoint::End(operand);
                    step = pin!(Input::begin(host, budget, heap, call.arg(1))).await?;
                }
                Endpoint::End(first) => {
                    if !first.same_type(operand) {
                        return Ok(TYPE);
                    }
                    break (first, Some(operand));
                }
            }
        };
        let first = match first.select(self.options) {
            Ok(selected) => selected,
            Err(kind) => return Ok(CallStep::Complete(BuiltinStep::Error(kind))),
        };
        let request = if let Some(second) = second {
            let second = match second.select(self.options) {
                Ok(selected) => selected,
                Err(kind) => return Ok(CallStep::Complete(BuiltinStep::Error(kind))),
            };
            match self.output {
                Output::Text => Request::Range(first.moment, second.moment),
                Output::Parts => Request::RangeParts(first.moment, second.moment),
            }
        } else if matches!(self.output, Output::Text) {
            return pin!(text(host, budget, heap, first)).await;
        } else {
            Request::Parts(first.moment)
        };
        let value = pin!(request.render(host, budget, heap, first.options)).await?;
        Ok(returned(value))
    }
}

enum Input {
    Ready(Operand),
    Number(CallStep<jillclimb_primitive::Resume>),
}

impl Input {
    async fn begin<H>(
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Value::Object(id) = value
            && let ObjectKind::Temporal(data) = heap.kind(id)?
        {
            return Ok(Self::Ready(Operand::Temporal(data)));
        }
        // Duration has its own brand and takes the ordinary numeric path.
        let step = pin!(jillclimb_primitive::begin(
            host,
            budget,
            heap,
            value,
            Hint::Number
        ))
        .await?;
        Ok(Self::Number(step))
    }
}

#[derive(Clone, Copy, Debug)]
enum Endpoint {
    Single,
    Start,
    End(Operand),
}

#[derive(Clone, Copy, Debug)]
enum Output {
    Text,
    Parts,
}

/// Read the new target's prototype before locales or options. Check
/// for optional constructor chaining only after initialization.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: DateTimeFormatMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + ClockHost<<H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
    if method == DateTimeFormatMethod::Constructor {
        let target = match call.new_target {
            Some(target) => target,
            None => heap.intrinsic(Intrinsic::DateTimeFormat)?,
        };
        let prototype = pin!(jillclimb_constructor_prototype::begin(
            host,
            budget,
            heap,
            target,
            Intrinsic::DateTimeFormatPrototype
        ))
        .await?;
        return match prototype {
            Prototype::Ready(id) => pin!(options(host, budget, heap, id, call)).await,
            Prototype::Invoke(step) => Ok(step.map_resume(|()| Resume(Next::Prototype(target)))),
        };
    }
    if call.new_target.is_some() {
        return Ok(TYPE);
    }
    if method == DateTimeFormatMethod::SupportedLocalesOf {
        let step = pin!(jillclimb_locale_list::array(
            host,
            budget,
            heap,
            call.arg(0),
            jillclimb_locale_list::Locales::Supported(
                jillclimb_locale_list::Available::DateTime,
                call.arg(1)
            )
        ))
        .await?;
        return Ok(CallStep::Complete(step));
    }
    let Value::Object(id) = call.receiver else {
        return Ok(TYPE);
    };
    let (endpoint, output) = match method {
        DateTimeFormatMethod::Format | DateTimeFormatMethod::ResolvedOptions => {
            let access = if method == DateTimeFormatMethod::Format {
                Access::Format
            } else {
                Access::ResolvedOptions
            };
            let step = pin!(jillclimb_intl_legacy::begin(
                host,
                budget,
                heap,
                Formatter::DateTime,
                call,
                Legacy::Unwrap(access),
            ))
            .await?;
            return pin!(legacy(host, budget, heap, step)).await;
        }
        DateTimeFormatMethod::FormatToParts => (Endpoint::Single, Output::Parts),
        DateTimeFormatMethod::FormatRange => (Endpoint::Start, Output::Text),
        DateTimeFormatMethod::FormatRangeToParts => (Endpoint::Start, Output::Parts),
        DateTimeFormatMethod::Constructor | DateTimeFormatMethod::SupportedLocalesOf => {
            return Err(Fault::InvalidState);
        }
    };
    let ObjectKind::DateTimeFormat { options, .. } = heap.kind(id)? else {
        return Ok(TYPE);
    };
    pin!(
        Display {
            options,
            endpoint,
            output
        }
        .begin(host, budget, heap, call)
    )
    .await
}

/// A cached format function always uses its original formatter.
pub async fn invoke<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    formatter: ObjectId,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + ClockHost<<H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() {
        return Ok(TYPE);
    }
    let ObjectKind::DateTimeFormat { options, .. } = heap.kind(formatter)? else {
        return Err(Fault::InvalidState);
    };
    let display = Display {
        options,
        endpoint: Endpoint::Single,
        output: Output::Text,
    };
    pin!(display.begin(host, budget, heap, call)).await
}

/// Check the receiver's internal slot before any locale or option access.
pub async fn locale<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    class: TemporalClass,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let Value::Object(id) = call.receiver else {
        return Ok(TYPE);
    };
    let ObjectKind::Temporal(data) = heap.kind(id)? else {
        return Ok(TYPE);
    };
    if call.new_target.is_some() || Instance::Value(data).class() != class {
        return Ok(TYPE);
    }
    let mode = match class {
        TemporalClass::PlainDate | TemporalClass::PlainMonthDay | TemporalClass::PlainYearMonth => {
            Mode::Date
        }
        TemporalClass::PlainTime => Mode::Time,
        TemporalClass::PlainDateTime | TemporalClass::Instant => Mode::Both,
        TemporalClass::ZonedDateTime => Mode::Zoned,
        TemporalClass::Duration => return Err(Fault::InvalidState),
    };
    let step = pin!(jillclimb_date_locale::begin(
        host,
        budget,
        heap,
        call.arg(0),
        call.arg(1),
        mode
    ))
    .await?;
    pin!(resolved(host, budget, heap, Target::Locale(id), call, step)).await
}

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
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => return Ok(CallStep::Complete(BuiltinStep::Throw(thrown))),
    };
    match resume.0 {
        Next::Legacy(next) => {
            let step = pin!(jillclimb_intl_legacy::resume(
                host, budget, heap, next, value
            ))
            .await?;
            pin!(legacy(host, budget, heap, step)).await
        }
        Next::Prototype(target) => {
            let Some(id) = jillclimb_constructor_prototype::finish(
                host,
                budget,
                heap,
                target,
                value,
                Intrinsic::DateTimeFormatPrototype,
            )?
            else {
                return Ok(TYPE);
            };
            pin!(options(host, budget, heap, id, call)).await
        }
        Next::Options(target, next) => {
            let step = pin!(jillclimb_date_locale::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(resolved(host, budget, heap, target, call, step)).await
        }
        Next::Number(display, next) => {
            let step = pin!(jillclimb_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(display.advance(host, budget, heap, call, Input::Number(step))).await
        }
    }
}

async fn legacy<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    step: jillclimb_intl_legacy::Step,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let (access, id) = match step {
        jillclimb_intl_legacy::Step::Invoke(call) => {
            return Ok(call.map_resume(|next| Resume(Next::Legacy(next))));
        }
        jillclimb_intl_legacy::Step::Define(fallback) => {
            let call = pin!(fallback.define(host, budget, heap)).await?;
            return Ok(call.map_resume(|next| Resume(Next::Legacy(next))));
        }
        jillclimb_intl_legacy::Step::Receiver(access, id) => (access, id),
    };
    let ObjectKind::DateTimeFormat {
        locale, options, ..
    } = heap.kind(id)?
    else {
        return Ok(TYPE);
    };
    let value = match access {
        Access::Format => {
            Value::Object(pin!(jillclimb_format_object::bound(host, budget, heap, id)).await?)
        }
        Access::ResolvedOptions => {
            pin!(jillclimb_date_format_builtin::resolved_options(
                host, budget, heap, locale, options
            ))
            .await?
        }
    };
    Ok(returned(value))
}

async fn options<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prototype: ObjectId,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(jillclimb_date_locale::begin(
        host,
        budget,
        heap,
        call.arg(0),
        call.arg(1),
        Mode::Constructor
    ))
    .await?;
    pin!(resolved(
        host,
        budget,
        heap,
        Target::Construct(prototype),
        call,
        step
    ))
    .await
}

async fn resolved<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: Target,
    call: Call<'_>,
    step: jillclimb_date_locale::Step,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let resolved = match step {
        jillclimb_date_locale::Step::Invoke(step) => {
            return Ok(step.map_resume(|next| Resume(Next::Options(target, next))));
        }
        jillclimb_date_locale::Step::Ready(resolved) => resolved,
    };
    match target {
        Target::Construct(prototype) => {
            let id = pin!(jillclimb_date_format_builtin::construct(
                host, budget, heap, prototype, resolved
            ))
            .await?;
            let step = pin!(jillclimb_intl_legacy::begin(
                host,
                budget,
                heap,
                Formatter::DateTime,
                call,
                Legacy::Chain(id),
            ))
            .await?;
            pin!(legacy(host, budget, heap, step)).await
        }
        Target::Locale(id) => {
            let ObjectKind::Temporal(data) = heap.kind(id)? else {
                return Err(Fault::InvalidState);
            };
            let selected = match Selection::locale(data, resolved.options) {
                Ok(selected) => selected,
                Err(kind) => return Ok(CallStep::Complete(BuiltinStep::Error(kind))),
            };
            pin!(text(host, budget, heap, selected)).await
        }
    }
}

async fn text<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    selected: Selection,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let id = pin!(jillclimb_date_locale::format(
        host,
        budget,
        heap,
        selected.moment,
        selected.options
    ))
    .await?;
    Ok(returned(Value::String(id)))
}

const fn returned(value: Value) -> CallStep<Resume> {
    CallStep::Complete(BuiltinStep::Return(value))
}
