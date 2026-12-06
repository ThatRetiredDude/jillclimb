//! `Intl.DurationFormat` and `Temporal.Duration.prototype.toLocaleString`.
//! Option and operand reads use the same resumable Temporal conversions.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint_store::BigIntHost;
use call::{BuiltinStep, Call, CallStep, ErrorKind};
use constructor_prototype::Step;
use duration::Duration;
use duration_format::Part;
use duration_options::Fields;
use duration_style::Options;
use heap::{HeapHost, ObjectKind};
use intl_record::PartField;
use intl_render::Output;
use intrinsic::{Builtin, DurationFormatMethod, DurationMethod, Intrinsic};
use policy::Fault;
use temporal_input::Input;
use temporal_object::{Class, Context, Error, Instance};
use value::{ObjectId, StringId, Value};

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Prototype,
    Locales(Purpose, locale_request::Resume),
    Read(Action, temporal_read::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Purpose {
    Construct(ObjectId),
    LocaleString(ObjectId),
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Configure(Purpose, Fields),
    Display(ObjectId, Output, Input),
}

struct Pattern {
    duration: Duration,
    options: Options,
}

impl intl_render::Pattern for Pattern {
    type Field = PartField;

    fn visit<E>(
        &self,
        mut emit: impl FnMut(&'static str, Part<'_>, Self::Field) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        duration_format::parts(self.duration, self.options, |kind, text, unit| {
            emit(kind, text, PartField::Unit(unit))
        })
    }
}

enum Task {
    Begin(Builtin),
    Reply(Resume, Result<Value, Value>),
    Invoke(CallStep<Resume>),
    Prototype(ObjectId),
    Locales(Purpose, Option<(locale_request::Resume, Value)>),
    Selected(Purpose, Option<StringId>),
    Read(Action, Option<(temporal_read::Resume, Value)>),
    Construct(ObjectId, Options),
    Resolved(Options),
    Display(Pattern, Output),
}

impl Task {
    fn begin<H>(
        &mut self,
        cx: &mut Context<'_, H>,
        call: Call<'_>,
        builtin: Builtin,
    ) -> Result<(), Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        if builtin == Builtin::DurationFormat(DurationFormatMethod::Constructor) {
            *self = Self::Prototype(call.new_target.ok_or(ErrorKind::Type)?);
            return Ok(());
        }
        let Value::Object(id) = call.receiver else {
            return Err(ErrorKind::Type.into());
        };
        let kind = cx.heap.kind(id)?;
        if builtin == Builtin::Duration(DurationMethod::ToLocaleString) {
            if !matches!(kind, ObjectKind::Duration(_)) {
                return Err(ErrorKind::Type.into());
            }
            *self = Self::Locales(Purpose::LocaleString(id), None);
            return Ok(());
        }
        let ObjectKind::DurationFormat(options) = kind else {
            return Err(ErrorKind::Type.into());
        };
        let Builtin::DurationFormat(method) = builtin else {
            return Err(Fault::InvalidState.into());
        };
        let output = match method {
            DurationFormatMethod::ResolvedOptions => {
                *self = Self::Resolved(options);
                return Ok(());
            }
            DurationFormatMethod::Format => Output::Text,
            DurationFormatMethod::FormatToParts => Output::Parts,
            DurationFormatMethod::Constructor | DurationFormatMethod::SupportedLocalesOf => {
                return Err(Fault::InvalidState.into());
            }
        };
        let input = Input::new(cx, Class::Duration, call.arg(0))?;
        *self = Self::Read(Action::Display(id, output, input), None);
        Ok(())
    }

    fn reply<H>(
        &mut self,
        cx: &mut Context<'_, H>,
        call: Call<'_>,
        next: Resume,
        result: Result<Value, Value>,
    ) -> Result<(), Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let value = match result {
            Ok(value) => value,
            Err(thrown) => {
                *self = Self::Invoke(CallStep::Complete(BuiltinStep::Throw(thrown)));
                return Ok(());
            }
        };
        *self = match next.0 {
            Next::Prototype => {
                let target = call.new_target.ok_or(Fault::InvalidState)?;
                let id = constructor_prototype::finish(
                    cx.host,
                    cx.budget,
                    cx.heap,
                    target,
                    value,
                    Intrinsic::DurationFormatPrototype,
                )?
                .ok_or(ErrorKind::Type)?;
                Self::Locales(Purpose::Construct(id), None)
            }
            Next::Locales(purpose, reader) => Self::Locales(purpose, Some((reader, value))),
            Next::Read(action, reader) => Self::Read(action, Some((reader, value))),
        };
        Ok(())
    }

    fn prototype(&mut self, step: Step) {
        match step {
            Step::Ready(id) => *self = Self::Locales(Purpose::Construct(id), None),
            Step::Invoke(step) => self.invoke(step, |()| Next::Prototype),
        }
    }

    fn invoke<T>(&mut self, step: CallStep<T>, next: impl FnOnce(T) -> Next)
    where
        T: Copy,
    {
        *self = Self::Invoke(step.map_resume(|reader| Resume(next(reader))));
    }

    fn configure<H>(
        &mut self,
        cx: &Context<'_, H>,
        purpose: Purpose,
        options: Options,
    ) -> Result<(), Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        *self = match purpose {
            Purpose::Construct(id) => Self::Construct(id, options),
            Purpose::LocaleString(id) => {
                let duration = cx.heap.duration(id)?;
                Self::Display(Pattern { duration, options }, Output::Text)
            }
        };
        Ok(())
    }
}

/// Locale filtering belongs to the shared Intl list operation.
pub const fn handles(builtin: Builtin) -> bool {
    matches!(
        builtin,
        Builtin::Duration(DurationMethod::ToLocaleString)
            | Builtin::DurationFormat(
                DurationFormatMethod::Constructor
                    | DurationFormatMethod::Format
                    | DurationFormatMethod::FormatToParts
                    | DurationFormatMethod::ResolvedOptions
            )
    )
}

pub fn begin<H>(
    cx: &mut Context<'_, H>,
    builtin: Builtin,
    call: Call<'_>,
) -> impl Future<Output = Result<CallStep<Resume>, Error<H::Error>>>
where
    H: HeapHost + BigIntHost,
{
    drive(cx, call, Task::Begin(builtin))
}

pub fn resume<H>(
    cx: &mut Context<'_, H>,
    next: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> impl Future<Output = Result<CallStep<Resume>, Error<H::Error>>>
where
    H: HeapHost + BigIntHost,
{
    drive(cx, call, Task::Reply(next, result))
}

// Finish each read phase before rendering. Its poll frames must not
// remain on the native stack while numbers and records are emitted.
async fn drive<H>(
    cx: &mut Context<'_, H>,
    call: Call<'_>,
    mut task: Task,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let result = loop {
        match task {
            Task::Begin(builtin) => task.begin(cx, call, builtin),
            Task::Reply(next, reply) => task.reply(cx, call, next, reply),
            Task::Invoke(step) => return Ok(step),
            Task::Prototype(target) => {
                let step = pin!(constructor_prototype::begin(
                    cx.host,
                    cx.budget,
                    cx.heap,
                    target,
                    Intrinsic::DurationFormatPrototype
                ))
                .await?;
                task.prototype(step);
                Ok(())
            }
            Task::Locales(..) => pin!(locales(cx, call, &mut task)).await,
            Task::Selected(purpose, locale) => {
                pin!(options(cx, call.arg(1), &mut task, purpose, locale)).await
            }
            Task::Read(..) => pin!(read(cx, &mut task)).await,
            Task::Construct(id, options) => {
                pin!(cx.heap.reserve(cx.host, cx.budget, 1, 0)).await?;
                break construct(cx, id, options);
            }
            Task::Resolved(options) => break pin!(duration_options::resolved(cx, options)).await,
            Task::Display(ref pattern, output) => {
                break pin!(intl_render::format(
                    cx.host, cx.budget, cx.heap, pattern, output
                ))
                .await;
            }
        }?;
    };
    Ok(CallStep::Complete(BuiltinStep::Return(result?)))
}

async fn locales<H>(
    cx: &mut Context<'_, H>,
    call: Call<'_>,
    task: &mut Task,
) -> Result<(), Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let Task::Locales(purpose, reply) = *task else {
        return Err(Fault::InvalidState.into());
    };
    let step = if let Some((reader, value)) = reply {
        pin!(locale_request::resume(
            cx.host,
            cx.budget,
            cx.heap,
            reader,
            Ok(value)
        ))
        .await
    } else {
        pin!(locale_request::begin(
            cx.host,
            cx.budget,
            cx.heap,
            call.arg(0),
            locale_request::Goal::Available(locale_list::Available::Number)
        ))
        .await
    };
    match step? {
        locale_request::Step::Ready(id) => *task = Task::Selected(purpose, id),
        locale_request::Step::Invoke(step) => {
            task.invoke(step, |next| Next::Locales(purpose, next))
        }
    }
    Ok(())
}

async fn options<H>(
    cx: &mut Context<'_, H>,
    value: Value,
    task: &mut Task,
    purpose: Purpose,
    locale: Option<StringId>,
) -> Result<(), Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let object = temporal_object::options(value)?;
    let selected = pin!(locale_list::number(cx.host, cx.budget, cx.heap, locale))
        .await?
        .unwrap_or_default();
    if let Some(object) = object {
        *task = Task::Read(
            Action::Configure(purpose, Fields::new(object, selected)),
            None,
        );
    } else {
        task.configure(
            cx,
            purpose,
            Options::for_locale(selected.locale, selected.extension),
        )?;
    }
    Ok(())
}

async fn read<H>(cx: &mut Context<'_, H>, task: &mut Task) -> Result<(), Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let Task::Read(action, reply) = task else {
        return Err(Fault::InvalidState.into());
    };
    let mut value = None;
    loop {
        let step = if let Some((reader, value)) = reply.take() {
            pin!(temporal_read::resume(cx, reader, Ok(value))).await
        } else {
            let request = match action {
                Action::Configure(purpose, fields) => {
                    if let Some(value) = value
                        && let Some(options) = fields.accept(cx, value)?
                    {
                        let purpose = *purpose;
                        return task.configure(cx, purpose, options);
                    }
                    fields.request()
                }
                Action::Display(formatter, output, input) => {
                    let Some(request) = input.advance(cx, Value::Undefined, value)? else {
                        let Instance::Duration(duration) = input.finish(cx)? else {
                            return Err(Fault::InvalidState.into());
                        };
                        // Receiver slots are immutable, so continuations retain only the handle.
                        let ObjectKind::DurationFormat(options) = cx.heap.kind(*formatter)? else {
                            return Err(Fault::InvalidState.into());
                        };
                        *task = Task::Display(Pattern { duration, options }, *output);
                        return Ok(());
                    };
                    request
                }
            };
            pin!(temporal_read::begin(cx, request)).await
        };
        let step = step?;
        let CallStep::Complete(BuiltinStep::Return(answer)) = step else {
            let action = *action;
            task.invoke(step, |next| Next::Read(action, next));
            return Ok(());
        };
        value = Some(answer);
    }
}

fn construct<H>(
    cx: &mut Context<'_, H>,
    id: ObjectId,
    options: Options,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let mut batch = cx.heap.batch();
    let result = batch.create_object(
        cx.host,
        cx.budget,
        ObjectKind::DurationFormat(options),
        Some(id),
    )?;
    cx.budget.check(cx.host)?;
    batch.commit();
    Ok(Value::Object(result))
}
