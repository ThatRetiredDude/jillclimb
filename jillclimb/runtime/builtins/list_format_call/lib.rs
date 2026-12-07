//! Guest calls in ECMA-402 `ListFormat`. Strings stay in the metered native
//! frame while the iterator and option getters run on the guest stack.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_constructor_prototype::Step as Prototype;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intl_option::{Kind, Options, Step};
use jillclimb_intrinsic::{Intrinsic, ListFormatMethod};
use jillclimb_iterator_list::Progress;
use jillclimb_iterator_record::Record;
use jillclimb_list_format::Output;
use jillclimb_list_style::{Format, Locale, Style, Type};
use jillclimb_locale_request::Goal;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

const TYPE: WorkStep<Resume> =
    WorkStep::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
const RANGE: WorkStep<Resume> =
    WorkStep::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));
const DEFAULT: Intrinsic = Intrinsic::ListFormatPrototype;

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Prototype(ObjectId),
    Locales(ObjectId, jillclimb_locale_request::Resume),
    Option(Configure, jillclimb_intl_option::Resume),
    Collect(Display, jillclimb_iterator_list::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Configure {
    prototype: ObjectId,
    locale: Locale,
    options: Options,
    field: Field,
}

impl Configure {
    async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut pending: Option<Step>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            let step = if let Some(step) = pending.take() {
                step
            } else {
                let key: &[u16] = match self.field {
                    Field::Matcher => &b"localeMatcher".map(u16::from),
                    Field::Type => &b"type".map(u16::from),
                    Field::Style(_) => &b"style".map(u16::from),
                };
                pin!(self.options.read(host, budget, heap, key, Kind::String)).await?
            };
            let value = match step {
                Step::Ready(value) => value,
                Step::Invoke(call) => {
                    return Ok(WorkStep::Run(
                        call.map_resume(|next| Resume(Next::Option(self, next))),
                    ));
                }
            };
            // Symbols have already thrown. No other primitive except a
            // string can spell an accepted word, including a converted undefined.
            let units = match value {
                None => None,
                Some(Value::String(id)) => Some(heap.string(id)?),
                Some(_) => return Ok(RANGE),
            };
            match self.field {
                Field::Matcher => {
                    if let Err(error) =
                        jillclimb_locale_list::parse_matcher(host, budget, heap, value)?
                    {
                        return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Error(error))));
                    }
                    self.field = Field::Type;
                }
                Field::Type => {
                    let Some(kind) = units.map_or(Some(Type::Conjunction), Type::parse) else {
                        return Ok(RANGE);
                    };
                    self.field = Field::Style(kind);
                }
                Field::Style(kind) => {
                    let Some(style) = units.map_or(Some(Style::Long), Style::parse) else {
                        return Ok(RANGE);
                    };
                    let kind =
                        ObjectKind::ListFormat(Format::new(kind, style).with_locale(self.locale));
                    heap.reserve(host, budget, 1, 0).await?;
                    let id = heap.create_object(host, budget, kind, Some(self.prototype))?;
                    return Ok(returned(Value::Object(id)));
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Matcher,
    Type,
    Style(Type),
}

#[derive(Clone, Copy, Debug)]
struct Display {
    format: Format,
    output: Output,
}

impl Display {
    async fn advance<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        items: &[Value],
        progress: Progress,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match progress {
            Progress::Step(step) => Ok(step.map_resume(|next| Resume(Next::Collect(self, next)))),
            Progress::Done => {
                let value = pin!(jillclimb_list_format::render(
                    host,
                    budget,
                    heap,
                    self.format,
                    self.output,
                    items
                ))
                .await?;
                Ok(returned(value))
            }
        }
    }
}

const fn returned(value: Value) -> WorkStep<Resume> {
    WorkStep::Run(CallStep::Complete(BuiltinStep::Return(value)))
}

/// The shared locale collector owns the static `supportedLocalesOf` method.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ListFormatMethod,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if method == ListFormatMethod::Constructor {
        let Some(target) = call.new_target else {
            return Ok(TYPE);
        };
        let step = pin!(jillclimb_constructor_prototype::begin(
            host, budget, heap, target, DEFAULT
        ))
        .await?;
        return match step {
            Prototype::Ready(proto) => pin!(construct(host, budget, heap, call, proto, None)).await,
            Prototype::Invoke(next) => Ok(WorkStep::Run(
                next.map_resume(|()| Resume(Next::Prototype(target))),
            )),
        };
    }
    if call.new_target.is_some() {
        return Ok(TYPE);
    }
    let Value::Object(receiver) = call.receiver else {
        return Ok(TYPE);
    };
    let ObjectKind::ListFormat(format) = heap.kind(receiver)? else {
        return Ok(TYPE);
    };
    let output = match method {
        ListFormatMethod::Format => Output::Text,
        ListFormatMethod::FormatToParts => Output::Parts,
        ListFormatMethod::ResolvedOptions => {
            let value = pin!(jillclimb_list_format::resolved(host, budget, heap, format)).await?;
            return Ok(returned(value));
        }
        ListFormatMethod::Constructor | ListFormatMethod::SupportedLocalesOf => {
            return Err(Fault::InvalidState);
        }
    };
    let display = Display { format, output };
    let progress = if matches!(call.arg(0), Value::Undefined) {
        Progress::Done
    } else {
        let first = pin!(Record::open(host, budget, heap, call.arg(0))).await?;
        jillclimb_iterator_list::strings(host, budget, heap, first)?
    };
    pin!(display.advance(host, budget, heap, &[], progress)).await
}

/// Continue from a guest return, a guest throw or native frame growth.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    registers: &mut [Value],
    next: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if !registers.is_empty() && !matches!(next.0, Next::Collect(..)) {
        return Err(Fault::Capacity);
    }
    match next.0 {
        Next::Prototype(target) => {
            if result.is_err() {
                return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(value))));
            }
            let Some(proto) = jillclimb_constructor_prototype::finish(
                host, budget, heap, target, value, DEFAULT,
            )?
            else {
                return Ok(TYPE);
            };
            pin!(construct(host, budget, heap, call, proto, None)).await
        }
        Next::Locales(proto, pending) => {
            let step = pin!(jillclimb_locale_request::resume(
                host, budget, heap, pending, result
            ))
            .await?;
            pin!(construct(host, budget, heap, call, proto, Some(step))).await
        }
        Next::Option(configure, pending) => {
            let step = pin!(jillclimb_intl_option::resume(
                host, budget, heap, pending, result
            ))
            .await?;
            pin!(configure.advance(host, budget, heap, Some(step))).await
        }
        Next::Collect(display, pending) => {
            let progress = pending.resume(host, budget, heap, registers, result)?;
            pin!(display.advance(host, budget, heap, registers, progress)).await
        }
    }
}

/// Visit every requested locale before the first option read. Lists share
/// the available number locales and have no relevant extension keys.
async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    prototype: ObjectId,
    pending: Option<jillclimb_locale_request::Step>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = if let Some(step) = pending {
        step
    } else {
        pin!(jillclimb_locale_request::begin(
            host,
            budget,
            heap,
            call.arg(0),
            Goal::Available(jillclimb_locale_list::Available::Number)
        ))
        .await?
    };
    let selected = match step {
        jillclimb_locale_request::Step::Invoke(step) => {
            return Ok(WorkStep::Run(
                step.map_resume(|next| Resume(Next::Locales(prototype, next))),
            ));
        }
        jillclimb_locale_request::Step::Ready(selected) => selected,
    };
    let Some(options) = Options::strict(call.arg(1)) else {
        return Ok(TYPE);
    };
    let locale = pin!(jillclimb_locale_list::number(host, budget, heap, selected))
        .await?
        .unwrap_or_default()
        .locale;
    let configure = Configure {
        prototype,
        locale,
        options,
        field: Field::Matcher,
    };
    pin!(configure.advance(host, budget, heap, None)).await
}
