//! ECMA-402 Locale construction, accessors and likely-subtag operations.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_canonical_tag::Likely;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, Render, Strings};
use jillclimb_intl_option::Kind;
use jillclimb_intrinsic::{Intrinsic, LocaleMethod};
use jillclimb_language_tag::LanguageTag;
use jillclimb_locale_list::Fuel;
use jillclimb_locale_options::{Action, Cursor, Pending, Ready, Settings};
use jillclimb_policy::{Budget, Fault, Host};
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
        lookup: jillclimb_constructor_prototype::Lookup,
        tag: Value,
        options: Value,
    },
    Tag(ObjectId, Value, jillclimb_intl_option::Conversion),
    Option(ObjectId, Pending),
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
        let step = match tag {
            Value::String(_) => CallStep::Complete(BuiltinStep::Return(tag)),
            Value::Object(id) => {
                if let ObjectKind::Locale(name) = self.heap.kind(id)? {
                    CallStep::Complete(BuiltinStep::Return(Value::String(name)))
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
        pin!(self.tag(prototype, options, step)).await
    }

    async fn tag(
        &mut self,
        prototype: ObjectId,
        options: Value,
        step: CallStep<jillclimb_intl_option::Conversion>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        self.budget.charge_fuel(self.host, 1).await?;
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(step.map_resume(|next| Resume(Next::Tag(prototype, options, next))));
        };
        let mut settings = match pin!(Settings::new(
            self.host,
            self.budget,
            self.heap,
            value,
            options
        ))
        .await?
        {
            Ok(settings) => settings,
            Err(error) => return Ok(CallStep::Complete(BuiltinStep::Error(error))),
        };
        pin!(self.advance(prototype, settings.start())).await
    }

    async fn advance(
        &mut self,
        prototype: ObjectId,
        cursor: Cursor<'_>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        let action = pin!(cursor.advance(self.host, self.budget, self.heap)).await?;
        match action {
            Action::Invoke(call) => {
                Ok(call.map_resume(|pending| Resume(Next::Option(prototype, pending))))
            }
            Action::Render(ready) => {
                let result = pin!(self.create(prototype, Source::New(ready))).await?;
                Ok(CallStep::Complete(result))
            }
        }
    }

    async fn create(
        &mut self,
        prototype: ObjectId,
        source: Source<'_>,
    ) -> Result<BuiltinStep, Fault<H::Error>> {
        let host = self.host;
        let n = pin!((&source).render(host, self.budget, self.heap.strings()?, None)).await?;
        pin!(self.heap.reserve(host, self.budget, 2, n)).await?;
        let mut batch = self.heap.batch();
        let tag = pin!(batch.create_string_async(host, self.budget, n, &source)).await?;
        let object = batch.commit_locale(host, self.budget, tag, Some(prototype))?;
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
    New(Ready<'a>),
    Likely(StringId, Likely),
}

impl<H> Render<H> for &Source<'_>
where
    H: Host,
{
    async fn render(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>> {
        match *self {
            Source::New(ref settings) => pin!(settings.write(host, budget, strings, output)).await,
            Source::Likely(id, form) => {
                let mut step = Fuel::new(host, budget);
                let raw = strings.get(id).ok_or(Fault::InvalidState)?;
                let tag = pin!(LanguageTag::parse_with(raw, &mut step))
                    .await?
                    .ok_or(Fault::InvalidState)?;
                pin!(form.apply_with(tag, output, &mut step))
                    .await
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
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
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
            jillclimb_constructor_prototype::Step::Invoke(call) => Ok(call.map_resume(|lookup| {
                Resume(Next::Prototype {
                    lookup,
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
    heap.check_payer(budget)?;
    match &waiting.0 {
        Next::Prototype { lookup, .. } => lookup.check_heap(heap)?,
        Next::Tag(_, _, next) => next.check_heap(heap)?,
        Next::Option(_, pending) => pending.check_heap(heap)?,
    }
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(CallStep::Complete(BuiltinStep::Throw(value)));
    }
    let mut context = Context { host, budget, heap };
    match waiting.0 {
        Next::Prototype {
            lookup,
            tag,
            options,
        } => {
            let Some(id) = lookup.finish(host, context.budget, context.heap, value)? else {
                return Ok(CallStep::Complete(TYPE));
            };
            pin!(context.start(id, tag, options)).await
        }
        Next::Tag(prototype, options, next) => {
            let step = pin!(jillclimb_intl_option::resume_conversion(
                host,
                context.budget,
                context.heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(context.tag(prototype, options, step)).await
        }
        Next::Option(prototype, ref mut pending) => {
            pin!(context.advance(prototype, pending.resume(value))).await
        }
    }
}
