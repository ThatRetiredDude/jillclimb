//! Observable steps of `NumberFormat` on the VM's metered guest stack.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint_store::{BigIntHost, BigInts};
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, NumberFormatMethod};
use number_format_builtin::{Output, Values};
use number_style::Options;
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use to_object::Prototype;
use value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

/// Only handles and immutable options survive guest entry.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Prototype,
    Options(Purpose, number_options::Resume),
    Convert(Display, primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Purpose {
    Construct(ObjectId),
    LocaleString(Value),
}

#[derive(Clone, Copy, Debug)]
struct Display {
    options: Options,
    output: Output,
    endpoint: Endpoint,
}

impl Display {
    async fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        integers: &BigInts<H>,
        start: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        // Both range arguments are required before either conversion begins.
        if let Endpoint::Start(last) = self.endpoint
            && (matches!(start, Value::Undefined) || matches!(last, Value::Undefined))
        {
            return Ok(TYPE_ERROR);
        }
        let step = pin!(primitive::begin(host, budget, heap, start, Hint::Number)).await?;
        pin!(self.advance(host, budget, heap, integers, step)).await
    }

    async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        integers: &BigInts<H>,
        mut step: CallStep<primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        loop {
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|s| Resume(Next::Convert(self, s))));
            };
            if matches!(value, Value::Symbol(_)) {
                return Ok(TYPE_ERROR);
            }
            // A first NaN still requires the second conversion. Preserve
            // original decimal strings through both conversions.
            let values = match self.endpoint {
                Endpoint::Single => Values::Single(value),
                Endpoint::Start(last) => {
                    self.endpoint = Endpoint::End(value);
                    step = pin!(primitive::begin(host, budget, heap, last, Hint::Number)).await?;
                    continue;
                }
                Endpoint::End(first) => Values::Range(first, value),
            };
            let outcome = pin!(number_format_builtin::format_with_integers(
                host,
                budget,
                heap,
                integers,
                self.options,
                values,
                self.output
            ))
            .await?;
            return Ok(CallStep::Complete(outcome));
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Endpoint {
    Single,
    Start(Value),
    End(Value),
}

/// Read the original receiver's internal slots before any conversion.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    method: NumberFormatMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if method == NumberFormatMethod::Constructor {
        let target = match call.new_target {
            Some(id) => id,
            None => heap.intrinsic(Intrinsic::NumberFormat)?,
        };
        return match to_object::prototype(
            host,
            budget,
            heap,
            target,
            Intrinsic::NumberFormatPrototype,
        )? {
            Prototype::Ready(prototype) => {
                pin!(configure(
                    host,
                    budget,
                    heap,
                    integers,
                    Purpose::Construct(prototype),
                    call
                ))
                .await
            }
            Prototype::Getter(callee) => Ok(CallStep::Call {
                callee,
                receiver: Value::Object(target),
                args: Arguments::None,
                resume: Resume(Next::Prototype),
            }),
        };
    }
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    if method == NumberFormatMethod::SupportedLocalesOf {
        let outcome = pin!(locale_list::supported(
            host,
            budget,
            heap,
            call.arg(0),
            call.arg(1)
        ))
        .await?;
        return Ok(CallStep::Complete(outcome));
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
    let (endpoint, output) = match method {
        NumberFormatMethod::ResolvedOptions => {
            let value = pin!(number_resolved::number(host, budget, heap, locale, options)).await?;
            return Ok(CallStep::Complete(BuiltinStep::Return(value)));
        }
        NumberFormatMethod::Format => {
            let function = pin!(format_object::bound(host, budget, heap, id)).await?;
            return Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
                function,
            ))));
        }
        NumberFormatMethod::FormatToParts => (Endpoint::Single, Output::Parts),
        NumberFormatMethod::FormatRange => (Endpoint::Start(call.arg(1)), Output::Text),
        NumberFormatMethod::FormatRangeToParts => (Endpoint::Start(call.arg(1)), Output::Parts),
        NumberFormatMethod::Constructor | NumberFormatMethod::SupportedLocalesOf => {
            return Err(Fault::InvalidState);
        }
    };
    let display = Display {
        options,
        output,
        endpoint,
    };
    pin!(display.begin(host, budget, heap, integers, call.arg(0))).await
}

/// A validated receiver uses the intrinsic formatter even if a script
/// replaces Intl.NumberFormat or its methods. No temporary object escapes.
pub async fn locale<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    value: Value,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    pin!(configure(
        host,
        budget,
        heap,
        integers,
        Purpose::LocaleString(value),
        call
    ))
    .await
}

/// Invoke a cached format function independently of its receiver.
pub async fn invoke<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    formatter: ObjectId,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    let ObjectKind::NumberFormat { options, .. } = heap.kind(formatter)? else {
        return Err(Fault::InvalidState);
    };
    let display = Display {
        options,
        output: Output::Text,
        endpoint: Endpoint::Single,
    };
    pin!(display.begin(host, budget, heap, integers, call.arg(0))).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    state: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => return Ok(CallStep::Complete(BuiltinStep::Throw(thrown))),
    };
    match state.0 {
        Next::Prototype => {
            let prototype =
                to_object::prototype_value(heap, value, Intrinsic::NumberFormatPrototype)?;
            pin!(configure(
                host,
                budget,
                heap,
                integers,
                Purpose::Construct(prototype),
                call
            ))
            .await
        }
        Next::Options(purpose, next) => {
            let step = pin!(number_options::resume(host, budget, heap, next, Ok(value))).await?;
            pin!(configured(host, budget, heap, integers, purpose, step)).await
        }
        Next::Convert(display, next) => {
            let step = pin!(primitive::resume(host, budget, heap, next, Ok(value))).await?;
            pin!(display.advance(host, budget, heap, integers, step)).await
        }
    }
}

async fn configure<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    purpose: Purpose,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let step = pin!(number_options::begin(
        host,
        budget,
        heap,
        call.arg(0),
        call.arg(1),
        number_options::Service::NumberFormat,
    ))
    .await?;
    pin!(configured(host, budget, heap, integers, purpose, step)).await
}

async fn configured<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    purpose: Purpose,
    step: number_options::Step,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let resolved = match step {
        number_options::Step::Ready(resolved) => resolved,
        number_options::Step::Plural(_) => return Err(Fault::InvalidState),
        number_options::Step::Invoke(call) => {
            return Ok(call.map_resume(|next| Resume(Next::Options(purpose, next))));
        }
    };
    let outcome = match purpose {
        Purpose::Construct(prototype) => {
            pin!(number_format_builtin::construct(
                host, budget, heap, prototype, resolved
            ))
            .await?
        }
        Purpose::LocaleString(value) => {
            pin!(number_format_builtin::format_with_integers(
                host,
                budget,
                heap,
                integers,
                resolved.options,
                Values::Single(value),
                Output::Text
            ))
            .await?
        }
    };
    Ok(CallStep::Complete(outcome))
}
