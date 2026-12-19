//! Observable number formatting and plural selection on the guest stack.
#![no_std]
#![forbid(unsafe_code)]

use core::convert::identity;
use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts, PendingIntegers};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, map_into};
use jillclimb_constructor_prototype::Step as Prototype;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intl_legacy::{Access, ChainReceiver, Formatter, Request as Legacy};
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
pub struct Resume(PendingIntegers<Pending>);

impl Resume {
    fn park<H>(
        heap: &mut Heap<H>,
        integers: &mut BigInts<H>,
        step: CallStep<Next>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let next = match step {
            CallStep::Complete(result) => return Ok(CallStep::Complete(result)),
            CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
        };
        let pending = heap.suspend_getter(next)?;
        let state = integers.suspend(Pending::Call(pending))?;
        Ok(step.map_resume(|_| Self(state)))
    }
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    Call(PendingGetter<Next>),
    Options(jillclimb_number_options::Resume<Purpose, ObjectId>),
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Legacy(jillclimb_intl_legacy::Resume),
    Prototype(
        Constructor,
        jillclimb_constructor_prototype::Lookup,
        [Value; 2],
    ),
    Convert(Display, jillclimb_primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Constructor {
    NumberFormat(ChainReceiver),
    PluralRules,
}

impl Constructor {
    const fn prototype(self) -> Intrinsic {
        match self {
            Self::NumberFormat(_) => Intrinsic::NumberFormatPrototype,
            Self::PluralRules => Intrinsic::PluralRulesPrototype,
        }
    }

    const fn with_prototype(self, prototype: ObjectId) -> Service<Purpose, ObjectId> {
        match self {
            Self::NumberFormat(chain) => {
                Service::NumberFormat(Purpose::Construct { prototype, chain })
            }
            Self::PluralRules => Service::PluralRules(prototype),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Purpose {
    Construct {
        prototype: ObjectId,
        chain: ChainReceiver,
    },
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
        integers: &mut BigInts<H>,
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
        integers: &mut BigInts<H>,
        mut step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        loop {
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Resume::park(heap, integers, step.map_resume(|s| Next::Convert(self, s)));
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

enum Selected {
    Complete(BuiltinStep),
    Legacy(jillclimb_intl_legacy::Step),
    Prototype(Service<Purpose, ObjectId>, [Value; 2]),
    Convert(Display, CallStep<jillclimb_primitive::Resume>),
    Options(jillclimb_number_options::Resume<Purpose, ObjectId>, Value),
}

async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    constructor: Constructor,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let target = match (call.new_target, constructor) {
        (Some(id), _) => id,
        (None, Constructor::NumberFormat(_)) => heap.intrinsic(Intrinsic::NumberFormat)?,
        (None, Constructor::PluralRules) => return Ok(TYPE_ERROR),
    };
    let args = [call.arg(0), call.arg(1)];
    let next = pin!(jillclimb_constructor_prototype::begin(
        host,
        budget,
        heap,
        target,
        constructor.prototype()
    ))
    .await?;
    match next {
        Prototype::Ready(id) => {
            pin!(configure(
                host,
                budget,
                heap,
                integers,
                constructor.with_prototype(id),
                args
            ))
            .await
        }
        Prototype::Invoke(step) => Resume::park(
            heap,
            integers,
            step.map_resume(|lookup| Next::Prototype(constructor, lookup, args)),
        ),
    }
}

/// Read the original receiver's internal slots before any conversion.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    method: NumberFormatMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    heap.check_payer(budget)?;
    integers.check_account(budget)?;
    pin!(budget.charge_fuel(host, 1)).await?;
    if method == NumberFormatMethod::Constructor {
        return pin!(construct(
            host,
            budget,
            heap,
            integers,
            Constructor::NumberFormat(ChainReceiver::new(call)),
            call
        ))
        .await;
    }
    pin!(number_method(host, budget, heap, integers, method, call)).await
}

async fn number_method<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    method: NumberFormatMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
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
                Legacy::Unwrap(access, call.receiver),
            ))
            .await?;
            return pin!(legacy(host, budget, heap, integers, step)).await;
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
    integers: &mut BigInts<H>,
    method: PluralRulesMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    heap.check_payer(budget)?;
    integers.check_account(budget)?;
    budget.charge_fuel(host, 1).await?;
    if method == PluralRulesMethod::Constructor {
        return pin!(construct(
            host,
            budget,
            heap,
            integers,
            Constructor::PluralRules,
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
    integers: &mut BigInts<H>,
    value: Value,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    heap.check_payer(budget)?;
    integers.check_account(budget)?;
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    pin!(configure(
        host,
        budget,
        heap,
        integers,
        Service::NumberFormat(Purpose::LocaleString(value)),
        [call.arg(0), call.arg(1)]
    ))
    .await
}

/// Invoke a cached format function independently of its receiver.
pub async fn invoke<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    formatter: ObjectId,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    heap.check_payer(budget)?;
    integers.check_account(budget)?;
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
    integers: &mut BigInts<H>,
    state: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    // Finish validation and primitive conversion before polling the formatter.
    // Share one result slot to leave room for rendering on the native stack.
    let mut output = Err(Fault::InvalidState);
    let selected = pin!(select(host, budget, heap, integers, state, result)).await;
    match selected {
        Err(error) => return Err(error),
        Ok(Selected::Complete(step)) => return Ok(CallStep::Complete(step)),
        Ok(Selected::Options(next, value)) => {
            pin!(map_into(
                pin!(resume_options(host, budget, heap, integers, next, value)),
                identity,
                &mut output
            ))
            .await
        }
        Ok(Selected::Legacy(step)) => {
            pin!(map_into(
                pin!(legacy(host, budget, heap, integers, step)),
                identity,
                &mut output
            ))
            .await
        }
        Ok(Selected::Prototype(service, args)) => {
            pin!(map_into(
                pin!(configure(host, budget, heap, integers, service, args)),
                identity,
                &mut output
            ))
            .await
        }
        Ok(Selected::Convert(display, step)) => {
            pin!(map_into(
                pin!(display.advance(host, budget, heap, integers, step)),
                identity,
                &mut output
            ))
            .await
        }
    }
    output
}

async fn resume_options<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    next: jillclimb_number_options::Resume<Purpose, ObjectId>,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let step = pin!(jillclimb_number_options::resume(
        host,
        budget,
        heap,
        next,
        Ok(value)
    ))
    .await?;
    pin!(configured(host, budget, heap, integers, step)).await
}

async fn select<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    state: Resume,
    result: Result<Value, Value>,
) -> Result<Selected, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    // A locale receiver or range endpoint can retain an integer ID.
    // Another table on this payer can assign it a different value.
    let pending = state.0.enter(integers)?;
    match &pending {
        Pending::Call(next) => {
            next.enter(heap)?;
        }
        Pending::Options(next) => next.check_heap(heap)?,
    }
    heap.check_payer(budget)?;
    integers.check_account(budget)?;
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => return Ok(Selected::Complete(BuiltinStep::Throw(thrown))),
    };
    Ok(match pending {
        Pending::Call(next) => match next.enter(heap)? {
            Next::Legacy(next) => {
                let step = pin!(jillclimb_intl_legacy::resume(
                    host, budget, heap, next, value
                ))
                .await?;
                Selected::Legacy(step)
            }
            Next::Prototype(constructor, lookup, args) => {
                let Some(id) = lookup.finish(host, budget, heap, value)? else {
                    return Ok(Selected::Complete(BuiltinStep::Error(ErrorKind::Type)));
                };
                Selected::Prototype(constructor.with_prototype(id), args)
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
                Selected::Convert(display, step)
            }
        },
        Pending::Options(next) => Selected::Options(next, value),
    })
}

async fn legacy<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    step: jillclimb_intl_legacy::Step,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let (access, id) = match step {
        jillclimb_intl_legacy::Step::Invoke(call) => {
            return Resume::park(heap, integers, call.map_resume(Next::Legacy));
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
    integers: &mut BigInts<H>,
    service: Service<Purpose, ObjectId>,
    [locales, options]: [Value; 2],
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let step = pin!(jillclimb_number_options::begin(
        host, budget, heap, locales, options, service,
    ))
    .await?;
    pin!(configured(host, budget, heap, integers, step)).await
}

async fn configured<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    step: jillclimb_number_options::Step<Purpose, ObjectId>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let (purpose, resolved) = match step {
        jillclimb_number_options::Step::Ready(purpose, resolved) => (purpose, resolved),
        jillclimb_number_options::Step::Plural(prototype, options) => {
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
            let next = match call {
                CallStep::Complete(outcome) => return Ok(CallStep::Complete(outcome)),
                CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
            };
            let state = integers.suspend(Pending::Options(next))?;
            return Ok(call.map_resume(|_| Resume(state)));
        }
    };
    let outcome = match purpose {
        Purpose::Construct { prototype, chain } => {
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
                Legacy::Chain(chain, id),
            ))
            .await?;
            return pin!(legacy(host, budget, heap, integers, step)).await;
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
