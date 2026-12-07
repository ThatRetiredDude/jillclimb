//! Observe guest effects before staging a Segmenter or its result.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, Call, CallStep, ErrorKind};
use coerce::Text;
use constructor_prototype::Step as Prototype;
use heap::{Heap, HeapHost, ObjectKind};
use intl_option::{Kind, Options};
use intrinsic::{IntlMethod, Intrinsic};
use policy::{Budget, Fault, Resource};
use segment::{Granularity, Locale};
use value::{ObjectId, Value};

const DEFAULT: Intrinsic = Intrinsic::SegmenterPrototype;
const TYPE: Step = Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
const RANGE: Step = Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));

pub enum Step {
    Segmenter {
        locale: Locale,
        prototype: ObjectId,
        granularity: Option<Text>,
    },
    Method(IntlMethod, Value),
    Invoke(CallStep<Resume>),
}

impl Step {
    fn argument<E>(method: IntlMethod, step: intl_option::Step) -> Result<Self, Fault<E>> {
        match step {
            intl_option::Step::Ready(Some(value)) => Ok(Self::Method(method, value)),
            intl_option::Step::Ready(None) => Err(Fault::InvalidState),
            intl_option::Step::Invoke(call) => Ok(Self::Invoke(
                call.map_resume(|next| Resume(Phase::Argument(method, next))),
            )),
        }
    }
}

/// Each suspended action retains the subsequent step in the native frame.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Prototype(ObjectId),
    Locales(ObjectId, locale_request::Resume),
    Option(Settings, intl_option::Resume),
    Argument(IntlMethod, intl_option::Resume),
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
        mut reply: Option<intl_option::Step>,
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
                intl_option::Step::Ready(value) => value,
                intl_option::Step::Invoke(call) => {
                    return Ok(Step::Invoke(
                        call.map_resume(|next| Resume(Phase::Option(self, next))),
                    ));
                }
            };
            match self.field {
                Field::Matcher => {
                    if let Err(error) = locale_list::parse_matcher(host, budget, heap, value)? {
                        return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Error(error))));
                    }
                    self.field = Field::Granularity;
                }
                Field::Granularity => {
                    let mut granularity = None;
                    if let Some(value) = value {
                        let Some(name) = Text::new(value)? else {
                            return Ok(TYPE);
                        };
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
    let kind = match method {
        IntlMethod::Segmenter => {
            let Some(target) = call.new_target else {
                return Ok(TYPE);
            };
            let step = pin!(constructor_prototype::begin(
                host, budget, heap, target, DEFAULT
            ))
            .await?;
            return match step {
                Prototype::Ready(id) => pin!(locales(host, budget, heap, call, id)).await,
                Prototype::Invoke(next) => Ok(Step::Invoke(
                    next.map_resume(|()| Resume(Phase::Prototype(target))),
                )),
            };
        }
        IntlMethod::Segment | IntlMethod::Containing => {
            // RequireInternalSlot precedes every argument conversion.
            let Value::Object(id) = call.receiver else {
                return Ok(TYPE);
            };
            match (method, heap.kind(id)?) {
                (IntlMethod::Segment, ObjectKind::Segmenter { .. }) => Kind::String,
                (IntlMethod::Containing, ObjectKind::Segments { .. }) => Kind::Number,
                _ => return Ok(TYPE),
            }
        }
        IntlMethod::SupportedValuesOf => Kind::String,
        IntlMethod::GetCanonicalLocales
        | IntlMethod::SupportedLocalesOf
        | IntlMethod::ResolvedOptions
        | IntlMethod::Next
        | IntlMethod::Iterator => {
            return Ok(Step::Method(method, call.arg(0)));
        }
    };
    let step = pin!(intl_option::convert(host, budget, heap, call.arg(0), kind)).await?;
    Step::argument(method, step)
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Throw(reason))));
        }
    };
    match next.0 {
        Phase::Prototype(target) => {
            let Some(id) =
                constructor_prototype::finish(host, budget, heap, target, value, DEFAULT)?
            else {
                return Ok(TYPE);
            };
            pin!(locales(host, budget, heap, call, id)).await
        }
        Phase::Locales(id, next) => {
            let step = pin!(locale_request::resume(host, budget, heap, next, Ok(value))).await?;
            pin!(options(host, budget, heap, call, id, step)).await
        }
        Phase::Option(settings, next) => {
            let step = pin!(intl_option::resume(host, budget, heap, next, Ok(value))).await?;
            pin!(settings.next(host, budget, heap, Some(step))).await
        }
        Phase::Argument(method, next) => {
            let step = pin!(intl_option::resume(host, budget, heap, next, Ok(value))).await?;
            Step::argument(method, step)
        }
    }
}

async fn locales<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    prototype: ObjectId,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    // There are no relevant extension keys,
    // but every locale and its guest effects must still be processed.
    let step = pin!(locale_request::begin(
        host,
        budget,
        heap,
        call.arg(0),
        locale_request::Goal::Available(locale_list::Available::Segmenter)
    ))
    .await?;
    pin!(options(host, budget, heap, call, prototype, step)).await
}

async fn options<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    prototype: ObjectId,
    step: locale_request::Step,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let selected = match step {
        locale_request::Step::Invoke(call) => {
            return Ok(Step::Invoke(
                call.map_resume(|next| Resume(Phase::Locales(prototype, next))),
            ));
        }
        locale_request::Step::Ready(id) => id,
    };
    let Some(options) = Options::strict(call.arg(1)) else {
        return Ok(TYPE);
    };
    let locale = pin!(locale_list::with_selected(
        host,
        budget,
        heap,
        selected,
        |_, tag| { intl_available::lookup(tag, Locale::lookup).ok_or(Fault::InvalidState) }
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
