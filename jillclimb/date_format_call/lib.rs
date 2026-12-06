//! Observable construction and invocation of `Intl.DateTimeFormat`.
//! Arguments and callbacks belong to the current VM frame.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use coerce::to_number;
use date::Time;
use date_locale::Mode;
use date_parts::Request;
use date_style::Options;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{DateTimeFormatMethod, Intrinsic};
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use to_object::Prototype;
use value::{ObjectId, Value};

const TYPE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));
const RANGE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Range));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Prototype,
    Options(ObjectId, date_locale::Resume),
    Instant(Display, primitive::Resume),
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
        H: HeapHost,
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
            value = Value::Number(pin!(date_builtin::now(host, budget)).await?.number());
        }
        let step = pin!(primitive::begin(host, budget, heap, value, Hint::Number)).await?;
        pin!(self.advance(host, budget, heap, call, step)).await
    }

    async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        mut step: CallStep<primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let request = loop {
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|next| Resume(Next::Instant(self, next))));
            };
            let Some(number) = to_number(host, budget, heap, value)? else {
                return Ok(TYPE);
            };
            match self.endpoint {
                Endpoint::Single => {
                    let Some(time) = Time::clip(number) else {
                        return Ok(RANGE);
                    };
                    if matches!(self.output, Output::Text) {
                        let id = pin!(date_locale::format(host, budget, heap, time, self.options))
                            .await?;
                        return Ok(returned(Value::String(id)));
                    }
                    break Request::Parts(time);
                }
                Endpoint::Start => {
                    // Even NaN requires the second conversion before TimeClip.
                    self.endpoint = Endpoint::End(number);
                    step = pin!(primitive::begin(
                        host,
                        budget,
                        heap,
                        call.arg(1),
                        Hint::Number
                    ))
                    .await?;
                }
                Endpoint::End(first) => {
                    let (Some(a), Some(b)) = (Time::clip(first), Time::clip(number)) else {
                        return Ok(RANGE);
                    };
                    break match self.output {
                        Output::Text => Request::Range(a, b),
                        Output::Parts => Request::RangeParts(a, b),
                    };
                }
            }
        };
        let value = pin!(request.render(host, budget, heap, self.options)).await?;
        Ok(returned(value))
    }
}

#[derive(Clone, Copy, Debug)]
enum Endpoint {
    Single,
    Start,
    End(f64),
}

#[derive(Clone, Copy, Debug)]
enum Output {
    Text,
    Parts,
}

/// Read the new target's prototype before locales or options. Ordinary
/// calls use the intrinsic constructor without optional legacy chaining.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: DateTimeFormatMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if method == DateTimeFormatMethod::Constructor {
        let target = match call.new_target {
            Some(target) => target,
            None => heap.intrinsic(Intrinsic::DateTimeFormat)?,
        };
        return match to_object::prototype(
            host,
            budget,
            heap,
            target,
            Intrinsic::DateTimeFormatPrototype,
        )? {
            Prototype::Ready(id) => pin!(options(host, budget, heap, id, call)).await,
            Prototype::Getter(callee) => Ok(CallStep::Call {
                callee,
                receiver: Value::Object(target),
                args: Arguments::None,
                resume: Resume(Next::Prototype),
            }),
        };
    }
    if call.new_target.is_some() {
        return Ok(TYPE);
    }
    if method == DateTimeFormatMethod::SupportedLocalesOf {
        let step = pin!(locale_list::supported(
            host,
            budget,
            heap,
            call.arg(0),
            call.arg(1)
        ))
        .await?;
        return Ok(CallStep::Complete(step));
    }
    let Value::Object(id) = call.receiver else {
        return Ok(TYPE);
    };
    let ObjectKind::DateTimeFormat {
        locale, options, ..
    } = heap.kind(id)?
    else {
        return Ok(TYPE);
    };
    let (endpoint, output) = match method {
        DateTimeFormatMethod::Format => {
            let id = pin!(format_object::bound(host, budget, heap, id)).await?;
            return Ok(returned(Value::Object(id)));
        }
        DateTimeFormatMethod::ResolvedOptions => {
            let data = pin!(date_format_builtin::resolved_options(
                host, budget, heap, locale, options
            ))
            .await?;
            return Ok(returned(data));
        }
        DateTimeFormatMethod::FormatToParts => (Endpoint::Single, Output::Parts),
        DateTimeFormatMethod::FormatRange => (Endpoint::Start, Output::Text),
        DateTimeFormatMethod::FormatRangeToParts => (Endpoint::Start, Output::Parts),
        DateTimeFormatMethod::Constructor | DateTimeFormatMethod::SupportedLocalesOf => {
            return Err(Fault::InvalidState);
        }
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
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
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
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => return Ok(CallStep::Complete(BuiltinStep::Throw(thrown))),
    };
    match resume.0 {
        Next::Prototype => {
            let id = to_object::prototype_value(heap, value, Intrinsic::DateTimeFormatPrototype)?;
            pin!(options(host, budget, heap, id, call)).await
        }
        Next::Options(id, next) => {
            let step = pin!(date_locale::resume(host, budget, heap, next, Ok(value))).await?;
            pin!(construct(host, budget, heap, id, step)).await
        }
        Next::Instant(display, next) => {
            let step = pin!(primitive::resume(host, budget, heap, next, Ok(value))).await?;
            pin!(display.advance(host, budget, heap, call, step)).await
        }
    }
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
    let step = pin!(date_locale::begin(
        host,
        budget,
        heap,
        call.arg(0),
        call.arg(1),
        Mode::Constructor
    ))
    .await?;
    pin!(construct(host, budget, heap, prototype, step)).await
}

async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prototype: ObjectId,
    step: date_locale::Step,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    match step {
        date_locale::Step::Ready(resolved) => {
            let id = pin!(date_format_builtin::construct(
                host, budget, heap, prototype, resolved
            ))
            .await?;
            Ok(returned(Value::Object(id)))
        }
        date_locale::Step::Invoke(step) => {
            Ok(step.map_resume(|next| Resume(Next::Options(prototype, next))))
        }
    }
}

const fn returned(value: Value) -> CallStep<Resume> {
    CallStep::Complete(BuiltinStep::Return(value))
}
