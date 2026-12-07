//! ECMA-402 Locale construction, accessors and likely-subtag operations.
#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_canonical_tag::Likely;
use jillclimb_coerce::to_boolean;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, Strings};
use jillclimb_intl_option::{Kind, Options, Step};
use jillclimb_intrinsic::{Intrinsic, LocaleMethod};
use jillclimb_language_tag::LanguageTag;
use jillclimb_locale_options::Settings;
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_value::{ObjectId, StringId, Value};

const PROTOTYPE: Intrinsic = Intrinsic::LocalePrototype;
const TYPE: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// A guest frame owns this continuation across property and conversion
/// callbacks. No references into the heap survive suspension.
#[derive(Debug, Clone, Copy)]
pub struct Resume(Next);

#[derive(Debug, Clone, Copy)]
enum Next {
    Prototype {
        target: ObjectId,
        tag: Value,
        options: Value,
    },
    Argument(Input, jillclimb_intl_option::Resume),
}

#[derive(Debug, Clone, Copy)]
enum Input {
    Tag { prototype: ObjectId, options: Value },
    Option(Progress),
}

#[derive(Debug, Clone, Copy)]
struct Progress {
    prototype: ObjectId,
    options: Options,
    settings: Settings,
}

struct Context<'a, H>
where
    H: HeapHost,
{
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
}

impl<H> Context<'_, H>
where
    H: HeapHost,
{
    async fn start(
        &mut self,
        prototype: ObjectId,
        tag: Value,
        options: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        let mut step = match tag {
            Value::String(_) => Step::Ready(Some(tag)),
            Value::Object(id) => {
                if let ObjectKind::Locale(name) = self.heap.kind(id)? {
                    Step::Ready(Some(Value::String(name)))
                } else {
                    pin!(jillclimb_intl_option::convert(
                        self.host,
                        self.budget,
                        self.heap,
                        tag,
                        Kind::String
                    ))
                    .await?
                }
            }
            Value::Number(_)
            | Value::Boolean(_)
            | Value::Null
            | Value::Undefined
            | Value::Symbol(_)
            | Value::BigInt(_) => return Ok(CallStep::Complete(TYPE)),
        };
        let mut input = Input::Tag { prototype, options };
        pin!(self.advance(&mut input, &mut step)).await
    }

    async fn advance(
        &mut self,
        input: &mut Input,
        step: &mut Step,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        let result = loop {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            let supplied = match step {
                Step::Ready(supplied) => *supplied,
                Step::Invoke(call) => {
                    return Ok(call.map_resume(|next| Resume(Next::Argument(*input, next))));
                }
            };
            let absent = matches!(
                input,
                Input::Tag {
                    options: Value::Undefined,
                    ..
                }
            );
            let progress = match self.accept(input, supplied)? {
                Ok(progress) => progress,
                Err(error) => break BuiltinStep::Error(error),
            };
            if !absent && let Some(name) = progress.settings.name() {
                *step = pin!(self.get(progress, name)).await?;
                continue;
            }
            break pin!(self.create(progress.prototype, Source::New(&progress.settings))).await?;
        };
        Ok(CallStep::Complete(result))
    }

    /// Borrow the retained settings across runtime polls to keep full
    /// copies of the continuation off the native stack.
    fn accept<'a>(
        &mut self,
        input: &'a mut Input,
        mut supplied: Option<Value>,
    ) -> Result<Result<&'a mut Progress, ErrorKind>, Fault<H::Error>> {
        match input {
            Input::Tag { prototype, options } => {
                let value = supplied.ok_or(Fault::InvalidState)?;
                let Some(options) = Options::coerce(*options) else {
                    return Ok(Err(ErrorKind::Type));
                };
                let settings =
                    match Settings::new(self.host, self.budget, self.heap.strings()?, value)? {
                        Ok(settings) => settings,
                        Err(error) => return Ok(Err(error)),
                    };
                *input = Input::Option(Progress {
                    prototype: *prototype,
                    options,
                    settings,
                });
            }
            Input::Option(progress) => {
                if progress.settings.numeric()
                    && let Some(value) = supplied
                {
                    supplied = Some(Value::Boolean(to_boolean(self.heap, value)?));
                }
                if let Err(error) = progress.settings.accept(
                    self.host,
                    self.budget,
                    self.heap.strings()?,
                    supplied,
                )? {
                    return Ok(Err(error));
                }
            }
        }
        let Input::Option(progress) = input else {
            return Err(Fault::InvalidState);
        };
        Ok(Ok(progress))
    }

    async fn get(&mut self, progress: &mut Progress, name: &str) -> Result<Step, Fault<H::Error>> {
        // All option keys are fixed ASCII names in the specification.
        let mut units = [0; 16];
        let target = units.get_mut(..name.len()).ok_or(Fault::InvalidState)?;
        for (unit, byte) in target.iter_mut().zip(name.bytes()) {
            *unit = u16::from(byte);
        }
        let kind = if progress.settings.numeric() {
            Kind::Raw
        } else {
            Kind::String
        };
        pin!(
            progress
                .options
                .read(self.host, self.budget, self.heap, target, kind)
        )
        .await
    }

    async fn create(
        &mut self,
        prototype: ObjectId,
        source: Source<'_>,
    ) -> Result<BuiltinStep, Fault<H::Error>> {
        let host = self.host;
        let n = source.write(host, self.budget, self.heap.strings()?, None)?;
        pin!(self.heap.reserve(host, self.budget, 2, n)).await?;
        let mut batch = self.heap.batch();
        let tag = batch.create_string(host, self.budget, n, |strings, dest, budget| {
            source.write(host, budget, strings, Some(dest))
        })?;
        let object =
            batch.create_object(host, self.budget, ObjectKind::Locale(tag), Some(prototype))?;
        self.budget.check(host)?;
        batch.commit();
        Ok(BuiltinStep::Return(Value::Object(object)))
    }

    async fn method(
        &mut self,
        method: LocaleMethod,
        tag: StringId,
    ) -> Result<BuiltinStep, Fault<H::Error>> {
        if method == LocaleMethod::ToString {
            return Ok(BuiltinStep::Return(Value::String(tag)));
        }
        if matches!(method, LocaleMethod::Maximize | LocaleMethod::Minimize) {
            let form = if method == LocaleMethod::Maximize {
                Likely::Maximize
            } else {
                Likely::Minimize
            };
            let prototype = self.heap.intrinsic(PROTOTYPE)?;
            return pin!(self.create(prototype, Source::Likely(tag, form))).await;
        }
        let value = pin!(jillclimb_locale_info::read(
            self.host,
            self.budget,
            self.heap,
            tag,
            method
        ))
        .await?;
        Ok(BuiltinStep::Return(value))
    }
}

enum Source<'a> {
    New(&'a Settings),
    Likely(StringId, Likely),
}

impl Source<'_> {
    fn write<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>>
    where
        H: Host,
    {
        match *self {
            Self::New(settings) => settings.write(host, budget, strings, output),
            Self::Likely(id, form) => {
                let mut step = || budget.charge(host, Resource::Fuel, 1);
                let raw = strings.get(id).ok_or(Fault::InvalidState)?;
                let tag = LanguageTag::parse(raw, &mut step)?.ok_or(Fault::InvalidState)?;
                form.apply(tag, output, step)
                    .map_err(jillclimb_locale_options::fault)
            }
        }
    }
}

/// Run a Locale operation or request a guest invocation.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: LocaleMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let mut context = Context { host, budget, heap };
    if let (LocaleMethod::Constructor, Some(target)) = (method, call.new_target) {
        let tag = call.arg(0);
        let options = call.arg(1);
        let step = pin!(jillclimb_constructor_prototype::begin(
            host,
            context.budget,
            context.heap,
            target,
            PROTOTYPE
        ))
        .await?;
        return match step {
            jillclimb_constructor_prototype::Step::Ready(id) => {
                pin!(context.start(id, tag, options)).await
            }
            jillclimb_constructor_prototype::Step::Invoke(call) => Ok(call.map_resume(|()| {
                Resume(Next::Prototype {
                    target,
                    tag,
                    options,
                })
            })),
        };
    }
    let result = if method != LocaleMethod::Constructor
        && call.new_target.is_none()
        && let Value::Object(receiver) = call.receiver
        && let ObjectKind::Locale(tag) = context.heap.kind(receiver)?
    {
        pin!(context.method(method, tag)).await?
    } else {
        TYPE
    };
    Ok(CallStep::Complete(result))
}

/// Propagate a guest throw unchanged. A conversion may request another
/// guest call without recursively invoking this function.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut waiting: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(CallStep::Complete(BuiltinStep::Throw(value)));
    }
    let mut context = Context { host, budget, heap };
    match waiting.0 {
        Next::Prototype {
            target,
            tag,
            options,
        } => {
            let Some(id) = jillclimb_constructor_prototype::finish(
                host,
                context.budget,
                context.heap,
                target,
                value,
                PROTOTYPE,
            )?
            else {
                return Ok(CallStep::Complete(TYPE));
            };
            pin!(context.start(id, tag, options)).await
        }
        Next::Argument(ref mut input, next) => {
            let mut step = pin!(jillclimb_intl_option::resume(
                host,
                context.budget,
                context.heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(context.advance(input, &mut step)).await
        }
    }
}
