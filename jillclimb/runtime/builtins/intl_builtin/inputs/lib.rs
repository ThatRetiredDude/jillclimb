//! Observe guest effects before staging a Segmenter or its result.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_constructor_prototype::Step as Prototype;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intl_option::{Kind, Options};
use jillclimb_intrinsic::{IntlMethod, Intrinsic};
use jillclimb_locale_list::{Available, Locales};
use jillclimb_policy::{Budget, Fault};
use jillclimb_segment::{Granularity, Locale};
use jillclimb_value::{ObjectId, Value};

const DEFAULT: Intrinsic = Intrinsic::SegmenterPrototype;
const TYPE: Step = Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
const RANGE: Step = Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));

pub enum Step {
    Segmenter {
        locale: Locale,
        prototype: ObjectId,
        granularity: Option<Text>,
    },
    Locales(Value, Locales),
    Values(Value),
    Method(ObjectId, Method),
    Invoke(CallStep<Resume>),
}

/// Receiver operations recheck the live brand after any guest coercion.
pub enum Method {
    Segment(Value),
    Containing(Value),
    ResolvedOptions,
    Iterator,
    Next,
}

/// Each suspended action retains the subsequent step in the native frame.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Prototype(jillclimb_constructor_prototype::Lookup, [Value; 2]),
    Locales(
        ObjectId,
        Value,
        PendingGetter<jillclimb_locale_request::Resume>,
    ),
    Option(Settings, jillclimb_intl_option::Resume),
    Argument(Argument, jillclimb_intl_option::Conversion),
}

/// Only these three operations can suspend to convert an argument.
#[derive(Clone, Copy, Debug)]
enum Argument {
    Segment(ObjectId),
    Containing(ObjectId),
    Values,
}

impl Argument {
    const fn kind(self) -> Kind {
        match self {
            Self::Segment(_) | Self::Values => Kind::String,
            Self::Containing(_) => Kind::Number,
        }
    }

    fn accept(self, step: CallStep<jillclimb_intl_option::Conversion>) -> Step {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Step::Invoke(step.map_resume(|next| Resume(Phase::Argument(self, next))));
        };
        match self {
            Self::Segment(id) => Step::Method(id, Method::Segment(value)),
            Self::Containing(id) => Step::Method(id, Method::Containing(value)),
            Self::Values => Step::Values(value),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Settings {
    locale: Locale,
    prototype: ObjectId,
    options: Options,
    field: Field,
}

impl Settings {
    async fn next<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut reply: Option<jillclimb_intl_option::Step>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            let step = if let Some(step) = reply.take() {
                step
            } else {
                let key: &[u16] = match self.field {
                    Field::Matcher => &b"localeMatcher".map(u16::from),
                    Field::Granularity => &b"granularity".map(u16::from),
                };
                pin!(self.options.read(host, budget, heap, key, Kind::String)).await?
            };
            let value = match step {
                jillclimb_intl_option::Step::Ready(value) => value,
                jillclimb_intl_option::Step::Invoke(call) => {
                    return Ok(Step::Invoke(
                        call.map_resume(|next| Resume(Phase::Option(self, next))),
                    ));
                }
            };
            match self.field {
                Field::Matcher => {
                    if let Err(error) =
                        jillclimb_locale_list::parse_matcher(host, budget, heap, value)?
                    {
                        return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Error(error))));
                    }
                    self.field = Field::Granularity;
                }
                Field::Granularity => {
                    let mut granularity = None;
                    if let Some(value) = value {
                        let name = Text::converted(value)?;
                        if Granularity::parse(name.units(heap.strings()?)?).is_none() {
                            return Ok(RANGE);
                        }
                        granularity = Some(name);
                    }
                    return Ok(Step::Segmenter {
                        prototype: self.prototype,
                        locale: self.locale,
                        granularity,
                    });
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Matcher,
    Granularity,
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: IntlMethod,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let ready = match method {
        IntlMethod::Segmenter => {
            let Some(target) = call.new_target else {
                return Ok(TYPE);
            };
            let step = pin!(jillclimb_constructor_prototype::begin(
                host, budget, heap, target, DEFAULT
            ))
            .await?;
            let inputs = [call.arg(0), call.arg(1)];
            return match step {
                Prototype::Ready(id) => pin!(locales(host, budget, heap, inputs, id)).await,
                Prototype::Invoke(next) => {
                    Ok(Step::Invoke(next.map_resume(|lookup| {
                        Resume(Phase::Prototype(lookup, inputs))
                    })))
                }
            };
        }
        IntlMethod::Segment | IntlMethod::Containing | IntlMethod::SupportedValuesOf => {
            let argument = if matches!(method, IntlMethod::SupportedValuesOf) {
                Argument::Values
            } else {
                // RequireInternalSlot precedes every argument conversion.
                let Value::Object(id) = call.receiver else {
                    return Ok(TYPE);
                };
                match (method, heap.kind(id)?) {
                    (IntlMethod::Segment, ObjectKind::Segmenter { .. }) => Argument::Segment(id),
                    (IntlMethod::Containing, ObjectKind::Segments { .. }) => {
                        Argument::Containing(id)
                    }
                    _ => return Ok(TYPE),
                }
            };
            let step = pin!(jillclimb_intl_option::convert(
                host,
                budget,
                heap,
                call.arg(0),
                argument.kind()
            ))
            .await?;
            return Ok(argument.accept(step));
        }
        IntlMethod::GetCanonicalLocales => Step::Locales(call.arg(0), Locales::Canonical),
        IntlMethod::SupportedLocalesOf => Step::Locales(
            call.arg(0),
            Locales::Supported(Available::Segmenter, call.arg(1)),
        ),
        IntlMethod::ResolvedOptions => receiver(call.receiver, Method::ResolvedOptions),
        IntlMethod::Next => receiver(call.receiver, Method::Next),
        IntlMethod::Iterator => receiver(call.receiver, Method::Iterator),
    };
    Ok(ready)
}

const fn receiver(value: Value, method: Method) -> Step {
    let Value::Object(id) = value else {
        return TYPE;
    };
    Step::Method(id, method)
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    match next.0 {
        Phase::Prototype(lookup, _) => lookup.check_heap(heap)?,
        Phase::Locales(_, _, read) => {
            read.enter(heap)?;
        }
        Phase::Option(_, read) => read.check_heap(heap)?,
        Phase::Argument(_, read) => read.check_heap(heap)?,
    }
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Throw(reason))));
        }
    };
    match next.0 {
        Phase::Prototype(lookup, inputs) => {
            let Some(id) = lookup.finish(host, budget, heap, value)? else {
                return Ok(TYPE);
            };
            pin!(locales(host, budget, heap, inputs, id)).await
        }
        Phase::Locales(id, options_value, saved) => {
            let next = saved.enter(heap)?;
            let step = pin!(jillclimb_locale_request::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(options(host, budget, heap, options_value, id, step)).await
        }
        Phase::Option(settings, next) => {
            let step = pin!(jillclimb_intl_option::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(settings.next(host, budget, heap, Some(step))).await
        }
        Phase::Argument(argument, next) => {
            let step = pin!(jillclimb_intl_option::resume_conversion(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            Ok(argument.accept(step))
        }
    }
}

async fn locales<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    [locales_value, options_value]: [Value; 2],
    prototype: ObjectId,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    // There are no relevant extension keys,
    // but every locale and its guest effects must still be processed.
    let step = pin!(jillclimb_locale_request::begin(
        host,
        budget,
        heap,
        locales_value,
        jillclimb_locale_request::Goal::Available(Available::Segmenter)
    ))
    .await?;
    pin!(options(host, budget, heap, options_value, prototype, step)).await
}

async fn options<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    options_value: Value,
    prototype: ObjectId,
    step: jillclimb_locale_request::Step,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let selected = match step {
        jillclimb_locale_request::Step::Invoke(call) => {
            return Ok(Step::Invoke(call.try_map_resume(|next| {
                heap.suspend_getter(next)
                    .map(|read| Resume(Phase::Locales(prototype, options_value, read)))
            })?));
        }
        jillclimb_locale_request::Step::Ready(id) => id,
    };
    let Some(options) = Options::strict(options_value) else {
        return Ok(TYPE);
    };
    let locale = pin!(jillclimb_locale_list::with_selected(
        host,
        budget,
        heap,
        selected,
        |_, tag| {
            jillclimb_intl_available::lookup(tag, Locale::lookup).ok_or(Fault::InvalidState)
        }
    ))
    .await?
    .unwrap_or(Locale::ENGLISH);
    let settings = Settings {
        locale,
        prototype,
        options,
        field: Field::Matcher,
    };
    pin!(settings.next(host, budget, heap, None)).await
}
