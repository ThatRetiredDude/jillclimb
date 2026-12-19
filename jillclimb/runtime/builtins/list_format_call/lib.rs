//! Guest calls in ECMA-402 `ListFormat`. Strings stay in the metered native
//! frame while the iterator and option getters run on the guest stack.

#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_constructor_prototype::Step as Prototype;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intl_option::{Kind, Options, Step};
use jillclimb_intrinsic::{Intrinsic, ListFormatMethod};
use jillclimb_iterator_list::Progress;
use jillclimb_list_format::Output;
use jillclimb_list_style::{Format, Locale, Style, Type};
use jillclimb_locale_request::Goal;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

const TYPE: WorkStep<Next> = WorkStep::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
const RANGE: WorkStep<Next> =
    WorkStep::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));
const DEFAULT: Intrinsic = Intrinsic::ListFormatPrototype;

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Constructor,
    Instance(Instance),
}

impl Method {
    pub const fn select(method: ListFormatMethod) -> Option<Self> {
        match method {
            ListFormatMethod::Constructor => Some(Self::Constructor),
            ListFormatMethod::Format => Some(Self::Instance(Instance::Format(Output::Text))),
            ListFormatMethod::FormatToParts => {
                Some(Self::Instance(Instance::Format(Output::Parts)))
            }
            ListFormatMethod::ResolvedOptions => Some(Self::Instance(Instance::ResolvedOptions)),
            ListFormatMethod::SupportedLocalesOf => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Instance {
    Format(Output),
    ResolvedOptions,
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Next>);

#[derive(Clone, Copy, Debug)]
enum Next {
    Prototype(Inputs, jillclimb_constructor_prototype::Lookup),
    Locales(ObjectId, Value, jillclimb_locale_request::Resume),
    Option(Configure, jillclimb_intl_option::Resume),
    Collect(Display, jillclimb_iterator_list::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Inputs {
    locales: Value,
    options: Value,
}

impl Inputs {
    async fn construct<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        prototype: ObjectId,
    ) -> Result<WorkStep<Next>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let step = pin!(jillclimb_locale_request::begin(
            host,
            budget,
            heap,
            self.locales,
            Goal::Available(jillclimb_locale_list::Available::Number)
        ))
        .await?;
        pin!(configure(host, budget, heap, prototype, self.options, step)).await
    }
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
    ) -> Result<WorkStep<Next>, Fault<H::Error>>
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
                        call.map_resume(|next| Next::Option(self, next)),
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
                    pin!(heap.reserve(host, budget, 1, 0)).await?;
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
    ) -> Result<WorkStep<Next>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match progress {
            Progress::Step(step) => Ok(step.map_resume(|next| Next::Collect(self, next))),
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

const fn returned(value: Value) -> WorkStep<Next> {
    WorkStep::Run(CallStep::Complete(BuiltinStep::Return(value)))
}

/// The shared locale collector owns the static `supportedLocalesOf` method.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let step = pin!(start(host, budget, heap, method, call)).await?;
    step.try_map_resume(|next| heap.suspend_getter(next).map(Resume))
}

async fn start<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<WorkStep<Next>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let Method::Instance(method) = method else {
        let Some(target) = call.new_target else {
            return Ok(TYPE);
        };
        let inputs = Inputs {
            locales: call.arg(0),
            options: call.arg(1),
        };
        let step = pin!(jillclimb_constructor_prototype::begin(
            host, budget, heap, target, DEFAULT
        ))
        .await?;
        return match step {
            Prototype::Ready(proto) => pin!(inputs.construct(host, budget, heap, proto)).await,
            Prototype::Invoke(next) => Ok(WorkStep::Run(
                next.map_resume(|lookup| Next::Prototype(inputs, lookup)),
            )),
        };
    };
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
        Instance::Format(output) => output,
        Instance::ResolvedOptions => {
            let value = pin!(jillclimb_list_format::resolved(host, budget, heap, format)).await?;
            return Ok(returned(value));
        }
    };
    let display = Display { format, output };
    let progress = if matches!(call.arg(0), Value::Undefined) {
        Progress::Done
    } else {
        let step =
            pin!(jillclimb_iterator_list::Elements::Strings.open(host, budget, heap, call.arg(0)))
                .await?;
        Progress::Step(step)
    };
    pin!(display.advance(host, budget, heap, &[], progress)).await
}

/// Continue from a guest return, a guest throw or native frame growth.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let phase = resume.0.enter(heap)?;
    let step = pin!(advance(host, budget, heap, registers, phase, result)).await?;
    step.try_map_resume(|next| heap.suspend_getter(next).map(Resume))
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    phase: Next,
    result: Result<Value, Value>,
) -> Result<WorkStep<Next>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if !registers.is_empty() && !matches!(phase, Next::Collect(..)) {
        return Err(Fault::Capacity);
    }
    match phase {
        Next::Prototype(inputs, lookup) => {
            if result.is_err() {
                return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(value))));
            }
            let Some(proto) = lookup.finish(host, budget, heap, value)? else {
                return Ok(TYPE);
            };
            pin!(inputs.construct(host, budget, heap, proto)).await
        }
        Next::Locales(proto, options, pending) => {
            let step = pin!(jillclimb_locale_request::resume(
                host, budget, heap, pending, result
            ))
            .await?;
            pin!(configure(host, budget, heap, proto, options, step)).await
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
async fn configure<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prototype: ObjectId,
    options: Value,
    step: jillclimb_locale_request::Step,
) -> Result<WorkStep<Next>, Fault<H::Error>>
where
    H: HeapHost,
{
    let selected = match step {
        jillclimb_locale_request::Step::Invoke(step) => {
            return Ok(WorkStep::Run(
                step.map_resume(|next| Next::Locales(prototype, options, next)),
            ));
        }
        jillclimb_locale_request::Step::Ready(selected) => selected,
    };
    let Some(options) = Options::strict(options) else {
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
