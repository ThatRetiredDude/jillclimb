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
use value::{ObjectId, Value};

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

pub async fn begin<H>(
    cx: &mut Context<'_, H>,
    builtin: Builtin,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    if builtin == Builtin::DurationFormat(DurationFormatMethod::Constructor) {
        let target = call.new_target.ok_or(ErrorKind::Type)?;
        let step = pin!(constructor_prototype::begin(
            cx.host,
            cx.budget,
            cx.heap,
            target,
            Intrinsic::DurationFormatPrototype,
        ))
        .await?;
        return match step {
            Step::Ready(id) => pin!(configure(cx, Purpose::Construct(id), call)).await,
            Step::Invoke(step) => Ok(step.map_resume(|()| Resume(Next::Prototype))),
        };
    }
    let Value::Object(id) = call.receiver else {
        return Err(ErrorKind::Type.into());
    };
    let kind = cx.heap.kind(id)?;
    if builtin == Builtin::Duration(DurationMethod::ToLocaleString) {
        if !matches!(kind, ObjectKind::Duration(_)) {
            return Err(ErrorKind::Type.into());
        }
        return pin!(configure(cx, Purpose::LocaleString(id), call)).await;
    }
    let ObjectKind::DurationFormat(options) = kind else {
        return Err(ErrorKind::Type.into());
    };
    let Builtin::DurationFormat(method) = builtin else {
        return Err(Fault::InvalidState.into());
    };
    let output = match method {
        DurationFormatMethod::ResolvedOptions => {
            let result = pin!(duration_options::resolved(cx, options)).await?;
            return Ok(CallStep::Complete(BuiltinStep::Return(result)));
        }
        DurationFormatMethod::Format => Output::Text,
        DurationFormatMethod::FormatToParts => Output::Parts,
        DurationFormatMethod::Constructor | DurationFormatMethod::SupportedLocalesOf => {
            return Err(Fault::InvalidState.into());
        }
    };
    let input = Input::new(cx, Class::Duration, call.arg(0))?;
    pin!(drive(cx, Action::Display(id, output, input), None)).await
}

pub async fn resume<H>(
    cx: &mut Context<'_, H>,
    next: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let value = match result {
        Ok(value) => value,
        Err(thrown) => return Ok(CallStep::Complete(BuiltinStep::Throw(thrown))),
    };
    match next.0 {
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
            pin!(configure(cx, Purpose::Construct(id), call)).await
        }
        Next::Locales(purpose, reader) => {
            let step = pin!(locale_request::resume(
                cx.host,
                cx.budget,
                cx.heap,
                reader,
                Ok(value)
            ))
            .await?;
            pin!(selected(cx, purpose, call.arg(1), step)).await
        }
        Next::Read(action, reader) => {
            let step = pin!(temporal_read::resume(cx, reader, Ok(value))).await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|next| Resume(Next::Read(action, next))));
            };
            pin!(drive(cx, action, Some(value))).await
        }
    }
}

async fn configure<H>(
    cx: &mut Context<'_, H>,
    purpose: Purpose,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let step = pin!(locale_request::begin(
        cx.host,
        cx.budget,
        cx.heap,
        call.arg(0),
        locale_request::Goal::English
    ))
    .await?;
    pin!(selected(cx, purpose, call.arg(1), step)).await
}

async fn selected<H>(
    cx: &mut Context<'_, H>,
    purpose: Purpose,
    options: Value,
    step: locale_request::Step,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let locale = match step {
        locale_request::Step::Ready(locale) => locale,
        locale_request::Step::Invoke(step) => {
            return Ok(step.map_resume(|next| Resume(Next::Locales(purpose, next))));
        }
    };
    let object = temporal_object::options(options)?;
    let extension = pin!(locale_list::numbering_system(
        cx.host, cx.budget, cx.heap, locale
    ))
    .await?;
    if let Some(object) = object {
        let action = Action::Configure(purpose, Fields::new(object, extension));
        return pin!(drive(cx, action, None)).await;
    }
    let result = pin!(configured(cx, purpose, Options::for_locale(extension))).await?;
    Ok(CallStep::Complete(BuiltinStep::Return(result)))
}

async fn drive<H>(
    cx: &mut Context<'_, H>,
    mut action: Action,
    mut value: Option<Value>,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    loop {
        let request = match &mut action {
            Action::Configure(purpose, fields) => {
                if let Some(value) = value
                    && let Some(options) = fields.accept(cx, value)?
                {
                    let result = pin!(configured(cx, *purpose, options)).await?;
                    return Ok(CallStep::Complete(BuiltinStep::Return(result)));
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
                    let pattern = Pattern { duration, options };
                    let result = pin!(intl_render::format(
                        cx.host, cx.budget, cx.heap, &pattern, *output
                    ))
                    .await?;
                    return Ok(CallStep::Complete(BuiltinStep::Return(result)));
                };
                request
            }
        };
        let step = pin!(temporal_read::begin(cx, request)).await?;
        let CallStep::Complete(BuiltinStep::Return(answer)) = step else {
            return Ok(step.map_resume(|next| Resume(Next::Read(action, next))));
        };
        value = Some(answer);
    }
}

async fn configured<H>(
    cx: &mut Context<'_, H>,
    purpose: Purpose,
    options: Options,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    match purpose {
        Purpose::Construct(prototype) => {
            cx.heap.reserve(cx.host, cx.budget, 1, 0).await?;
            let mut batch = cx.heap.batch();
            let result = batch.create_object(
                cx.host,
                cx.budget,
                ObjectKind::DurationFormat(options),
                Some(prototype),
            )?;
            cx.budget.check(cx.host)?;
            batch.commit();
            Ok(Value::Object(result))
        }
        Purpose::LocaleString(id) => {
            let duration = cx.heap.duration(id)?;
            let pattern = Pattern { duration, options };
            pin!(intl_render::format(
                cx.host,
                cx.budget,
                cx.heap,
                &pattern,
                Output::Text
            ))
            .await
        }
    }
}
