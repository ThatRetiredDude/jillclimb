//! Observable number formatting and plural selection on the guest stack.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_constructor_prototype::Step as Prototype;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intl_legacy::{Access, Formatter, Request as Legacy};
use jillclimb_intrinsic::{Intrinsic, NumberFormatMethod, PluralRulesMethod};
use jillclimb_locale_list::{Available, Locales};
use jillclimb_number_format_builtin::{Output, Values};
use jillclimb_number_options::Service;
use jillclimb_number_style::Options;
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

/// Only handles and immutable options survive guest entry.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Legacy(jillclimb_intl_legacy::Resume),
    Prototype(Service, ObjectId),
    Options(Purpose, jillclimb_number_options::Resume),
    Convert(Display, jillclimb_primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Purpose {
    Construct(Service, ObjectId),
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
        let step = pin!(jillclimb_primitive::begin(
            host,
            budget,
            heap,
            start,
            Hint::Number
        ))
        .await?;
        pin!(self.advance(host, budget, heap, integers, step)).await
    }

    async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        integers: &BigInts<H>,
        mut step: CallStep<jillclimb_primitive::Resume>,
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
                    step = pin!(jillclimb_primitive::begin(
                        host,
                        budget,
                        heap,
                        last,
                        Hint::Number
                    ))
                    .await?;
                    continue;
                }
                Endpoint::End(first) => Values::Range(first, value),
            };
            let outcome = pin!(jillclimb_number_format_builtin::format_with_integers(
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

const fn prototype(service: Service) -> Intrinsic {
    match service {
        Service::NumberFormat => Intrinsic::NumberFormatPrototype,
        Service::PluralRules => Intrinsic::PluralRulesPrototype,
    }
}

async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    service: Service,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let target = match (call.new_target, service) {
        (Some(id), _) => id,
        (None, Service::NumberFormat) => heap.intrinsic(Intrinsic::NumberFormat)?,
        (None, Service::PluralRules) => return Ok(TYPE_ERROR),
    };
    let next = pin!(jillclimb_constructor_prototype::begin(
        host,
        budget,
        heap,
        target,
        prototype(service)
    ))
    .await?;
    match next {
        Prototype::Ready(id) => {
            pin!(configure(
                host,
                budget,
                heap,
                integers,
                Purpose::Construct(service, id),
                call
            ))
            .await
        }
        Prototype::Invoke(step) => {
            Ok(step.map_resume(|()| Resume(Next::Prototype(service, target))))
        }
    }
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
    budget.charge_fuel(host, 1).await?;
    if method == NumberFormatMethod::Constructor {
        return pin!(construct(
            host,
            budget,
            heap,
            integers,
            Service::NumberFormat,
            call
        ))
        .await;
    }
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    if method == NumberFormatMethod::SupportedLocalesOf {
        let outcome = pin!(jillclimb_locale_list::array(
            host,
            budget,
            heap,
            call.arg(0),
            Locales::Supported(Available::Number, call.arg(1))
        ))
        .await?;
        return Ok(CallStep::Complete(outcome));
    }
    let Value::Object(id) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    let (endpoint, output) = match method {
        NumberFormatMethod::Format | NumberFormatMethod::ResolvedOptions => {
            let access = if method == NumberFormatMethod::Format {
                Access::Format
            } else {
                Access::ResolvedOptions
            };
            let step = pin!(jillclimb_intl_legacy::begin(
                host,
                budget,
                heap,
                Formatter::Number,
                call,
                Legacy::Unwrap(access),
            ))
            .await?;
            return pin!(legacy(host, budget, heap, step)).await;
        }
        NumberFormatMethod::FormatToParts => (Endpoint::Single, Output::Parts),
        NumberFormatMethod::FormatRange => (Endpoint::Start(call.arg(1)), Output::Text),
        NumberFormatMethod::FormatRangeToParts => (Endpoint::Start(call.arg(1)), Output::Parts),
        NumberFormatMethod::Constructor | NumberFormatMethod::SupportedLocalesOf => {
            return Err(Fault::InvalidState);
        }
    };
    let ObjectKind::NumberFormat { options, .. } = heap.kind(id)? else {
        return Ok(TYPE_ERROR);
    };
    let display = Display {
        options,
        output,
        endpoint,
    };
    pin!(display.begin(host, budget, heap, integers, call.arg(0))).await
}

/// Both selection methods use the mathematical input and the same
/// resumable, ordered conversion as number formatting.
pub async fn plural<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    method: PluralRulesMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.charge_fuel(host, 1).await?;
    if method == PluralRulesMethod::Constructor {
        return pin!(construct(
            host,
            budget,
            heap,
            integers,
            Service::PluralRules,
            call
        ))
        .await;
    }
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    if method == PluralRulesMethod::SupportedLocalesOf {
        let outcome = pin!(jillclimb_locale_list::array(
            host,
            budget,
            heap,
            call.arg(0),
            Locales::Supported(Available::Plural, call.arg(1))
        ))
        .await?;
        return Ok(CallStep::Complete(outcome));
    }
    let Value::Object(id) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    let ObjectKind::PluralRules(options) = heap.kind(id)? else {
        return Ok(TYPE_ERROR);
    };
    let endpoint = match method {
        PluralRulesMethod::ResolvedOptions => {
            let value = pin!(jillclimb_number_resolved::plural(
                host, budget, heap, options
            ))
            .await?;
            return Ok(CallStep::Complete(BuiltinStep::Return(value)));
        }
        PluralRulesMethod::Select => Endpoint::Single,
        PluralRulesMethod::SelectRange => Endpoint::Start(call.arg(1)),
        PluralRulesMethod::Constructor | PluralRulesMethod::SupportedLocalesOf => {
            return Err(Fault::InvalidState);
        }
    };
    let display = Display {
        options: options.numeric(),
        output: Output::Plural(options.selector()),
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
    budget.charge_fuel(host, 1).await?;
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
    budget.charge_fuel(host, 1).await?;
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
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => return Ok(CallStep::Complete(BuiltinStep::Throw(thrown))),
    };
    match state.0 {
        Next::Legacy(next) => {
            let step = pin!(jillclimb_intl_legacy::resume(
                host, budget, heap, next, value
            ))
            .await?;
            pin!(legacy(host, budget, heap, step)).await
        }
        Next::Prototype(service, target) => {
            let Some(id) = jillclimb_constructor_prototype::finish(
                host,
                budget,
                heap,
                target,
                value,
                prototype(service),
            )?
            else {
                return Ok(TYPE_ERROR);
            };
            pin!(configure(
                host,
                budget,
                heap,
                integers,
                Purpose::Construct(service, id),
                call
            ))
            .await
        }
        Next::Options(purpose, next) => {
            let step = pin!(jillclimb_number_options::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(configured(
                host, budget, heap, integers, purpose, call, step
            ))
            .await
        }
        Next::Convert(display, next) => {
            let step = pin!(jillclimb_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(display.advance(host, budget, heap, integers, step)).await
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
    let ObjectKind::NumberFormat {
        locale, options, ..
    } = heap.kind(id)?
    else {
        return Ok(TYPE_ERROR);
    };
    let value = match access {
        Access::Format => {
            Value::Object(pin!(jillclimb_format_object::bound(host, budget, heap, id)).await?)
        }
        Access::ResolvedOptions => {
            pin!(jillclimb_number_resolved::number(
                host, budget, heap, locale, options
            ))
            .await?
        }
    };
    Ok(CallStep::Complete(BuiltinStep::Return(value)))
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
    let service = match purpose {
        Purpose::Construct(service, _) => service,
        Purpose::LocaleString(_) => Service::NumberFormat,
    };
    let step = pin!(jillclimb_number_options::begin(
        host,
        budget,
        heap,
        call.arg(0),
        call.arg(1),
        service,
    ))
    .await?;
    pin!(configured(
        host, budget, heap, integers, purpose, call, step
    ))
    .await
}

async fn configured<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    purpose: Purpose,
    call: Call<'_>,
    step: jillclimb_number_options::Step,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let resolved = match step {
        jillclimb_number_options::Step::Ready(resolved) => resolved,
        jillclimb_number_options::Step::Plural(options) => {
            let Purpose::Construct(Service::PluralRules, prototype) = purpose else {
                return Err(Fault::InvalidState);
            };
            pin!(heap.reserve(host, budget, 1, 0)).await?;
            let mut batch = heap.batch();
            let object = batch.create_object(
                host,
                budget,
                ObjectKind::PluralRules(options),
                Some(prototype),
            )?;
            budget.check(host)?;
            batch.commit();
            return Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
                object,
            ))));
        }
        jillclimb_number_options::Step::Invoke(call) => {
            return Ok(call.map_resume(|next| Resume(Next::Options(purpose, next))));
        }
    };
    let outcome = match purpose {
        Purpose::Construct(Service::PluralRules, _) => return Err(Fault::InvalidState),
        Purpose::Construct(Service::NumberFormat, prototype) => {
            let outcome = pin!(jillclimb_number_format_builtin::construct(
                host, budget, heap, prototype, resolved
            ))
            .await?;
            let BuiltinStep::Return(Value::Object(id)) = outcome else {
                return Ok(CallStep::Complete(outcome));
            };
            let step = pin!(jillclimb_intl_legacy::begin(
                host,
                budget,
                heap,
                Formatter::Number,
                call,
                Legacy::Chain(id),
            ))
            .await?;
            return pin!(legacy(host, budget, heap, step)).await;
        }
        Purpose::LocaleString(value) => {
            pin!(jillclimb_number_format_builtin::format_with_integers(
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
