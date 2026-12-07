//! ECMA-402 `Intl.DisplayNames` with deterministic locale selection.
//! A saved guest frame holds the converted settings up to the current read.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_display_names::Name;
use jillclimb_display_style::{Fallback, Kind, LanguageDisplay, Locale, Settings, Style};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intl_option::{Options, Step};
use jillclimb_intl_record::{Data, Size};
use jillclimb_intrinsic::{DisplayNamesMethod, Intrinsic};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

const PROTOTYPE: Intrinsic = Intrinsic::DisplayNamesPrototype;
const TYPE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));
const RANGE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Range));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Prototype {
        target: ObjectId,
        locales: Value,
        options: Value,
    },
    Locales(ObjectId, Value, jillclimb_locale_request::Resume),
    Option(Request, jillclimb_intl_option::Resume),
    Code(Settings, jillclimb_intl_option::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Request {
    prototype: ObjectId,
    source: Options,
    locale: Locale,
    field: Field,
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Matcher,
    Style,
    Type(Style),
    Fallback(Style, Kind),
    LanguageDisplay(Settings),
}

impl Field {
    const fn key(self) -> &'static str {
        match self {
            Self::Matcher => "localeMatcher",
            Self::Style => "style",
            Self::Type(_) => "type",
            Self::Fallback(_, _) => "fallback",
            Self::LanguageDisplay(_) => "languageDisplay",
        }
    }
}

struct Context<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
}

impl<H: HeapHost> Context<'_, H> {
    async fn locales(
        &mut self,
        prototype: ObjectId,
        options: Value,
        value: Value,
        next: Option<jillclimb_locale_request::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        let step = if let Some(next) = next {
            pin!(jillclimb_locale_request::resume(
                self.host,
                self.budget,
                self.heap,
                next,
                Ok(value)
            ))
            .await?
        } else {
            pin!(jillclimb_locale_request::begin(
                self.host,
                self.budget,
                self.heap,
                value,
                jillclimb_locale_request::Goal::Available(
                    jillclimb_locale_list::Available::Display
                )
            ))
            .await?
        };
        let selected = match step {
            jillclimb_locale_request::Step::Ready(selected) => selected,
            jillclimb_locale_request::Step::Invoke(call) => {
                return Ok(
                    call.map_resume(|inner| Resume(Phase::Locales(prototype, options, inner)))
                );
            }
        };
        let Value::Object(_) = options else {
            return Ok(TYPE);
        };
        let source = Options::strict(options).ok_or(Fault::InvalidState)?;
        // Every installed locale is a primary language. Re-read its
        // canonical subtag without reserving another full tag.
        let locale = if let Some(id) = selected {
            let language =
                jillclimb_locale_list::language(self.host, self.budget, self.heap.string(id)?)?
                    .ok_or(Fault::InvalidState)?
                    .map(u16::from);
            let primary = language.split(|unit| *unit == 0).next().unwrap_or_default();
            Locale::parse(primary).ok_or(Fault::InvalidState)?
        } else {
            Locale::English
        };
        let request = Request {
            prototype,
            source,
            locale,
            field: Field::Matcher,
        };
        pin!(self.configure(request, None)).await
    }

    fn parse<T>(
        &self,
        value: Option<Value>,
        default: Option<T>,
        parse: impl FnOnce(&[u16]) -> Option<T>,
    ) -> Result<Option<T>, Fault<H::Error>> {
        let Some(value) = value else {
            return Ok(default);
        };
        let text = Text::new(value)?.ok_or(Fault::InvalidState)?;
        Ok(parse(text.units(self.heap.strings()?)?))
    }

    async fn configure(
        &mut self,
        mut request: Request,
        mut pending: Option<(jillclimb_intl_option::Resume, Value)>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        let settings = loop {
            let step = if let Some((next, value)) = pending.take() {
                pin!(jillclimb_intl_option::resume(
                    self.host,
                    self.budget,
                    self.heap,
                    next,
                    Ok(value)
                ))
                .await?
            } else {
                let key = request.field.key();
                let mut buffer = [0; "languageDisplay".len()];
                let name = buffer.get_mut(..key.len()).ok_or(Fault::InvalidState)?;
                for (unit, byte) in name.iter_mut().zip(key.bytes()) {
                    *unit = u16::from(byte);
                }
                pin!(request.source.read(
                    self.host,
                    self.budget,
                    self.heap,
                    name,
                    jillclimb_intl_option::Kind::String
                ))
                .await?
            };
            let value = match step {
                Step::Ready(value) => value,
                Step::Invoke(call) => {
                    return Ok(call.map_resume(|inner| Resume(Phase::Option(request, inner))));
                }
            };
            request.field = match request.field {
                Field::Matcher => {
                    if let Err(error) = jillclimb_locale_list::parse_matcher(
                        self.host,
                        self.budget,
                        self.heap,
                        value,
                    )? {
                        return Ok(CallStep::Complete(BuiltinStep::Error(error)));
                    }
                    Field::Style
                }
                Field::Style => {
                    let Some(style) = self.parse(value, Some(Style::Long), Style::parse)? else {
                        return Ok(RANGE);
                    };
                    Field::Type(style)
                }
                Field::Type(style) => {
                    if value.is_none() {
                        return Ok(TYPE);
                    }
                    let Some(kind) = self.parse(value, None, Kind::parse)? else {
                        return Ok(RANGE);
                    };
                    Field::Fallback(style, kind)
                }
                Field::Fallback(style, kind) => {
                    let Some(fallback) =
                        self.parse(value, Some(Fallback::Code), Fallback::parse)?
                    else {
                        return Ok(RANGE);
                    };
                    Field::LanguageDisplay(Settings {
                        locale: request.locale,
                        kind,
                        style,
                        fallback,
                    })
                }
                Field::LanguageDisplay(mut settings) => {
                    let Some(display) = self.parse(
                        value,
                        Some(LanguageDisplay::Dialect),
                        LanguageDisplay::parse,
                    )?
                    else {
                        return Ok(RANGE);
                    };
                    if let Kind::Language(mode) = &mut settings.kind {
                        *mode = display;
                    }
                    break settings;
                }
            };
        };
        pin!(self.heap.reserve(self.host, self.budget, 1, 0)).await?;
        let mut batch = self.heap.batch();
        let id = batch.create_object(
            self.host,
            self.budget,
            ObjectKind::DisplayNames(settings),
            Some(request.prototype),
        )?;
        self.budget.check(self.host)?;
        batch.commit();
        Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(id))))
    }

    async fn of(
        &mut self,
        settings: Settings,
        step: Step,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        let value = match step {
            Step::Ready(Some(value)) => value,
            Step::Ready(None) => return Err(Fault::InvalidState),
            Step::Invoke(call) => {
                return Ok(call.map_resume(|inner| Resume(Phase::Code(settings, inner))));
            }
        };
        let host = self.host;
        let text = Text::new(value)?.ok_or(Fault::InvalidState)?;
        let name =
            jillclimb_display_names::of(settings, text.units(self.heap.strings()?)?, None, || {
                self.budget.charge(host, Resource::Fuel, 1)
            })
            .map_err(jillclimb_locale_list::canonical_fault)?;
        let count = match name {
            Name::InvalidCode => return Ok(RANGE),
            Name::Undefined => {
                return Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)));
            }
            Name::Text(count) => count,
        };
        pin!(self.heap.reserve(host, self.budget, 1, count)).await?;
        let mut batch = self.heap.batch();
        let id = batch.create_string(host, self.budget, count, |strings, dest, budget| {
            let written =
                jillclimb_display_names::of(settings, text.units(strings)?, Some(dest), || {
                    budget.charge(host, Resource::Fuel, 1)
                })
                .map_err(jillclimb_locale_list::canonical_fault)?;
            if written != name {
                return Err(Fault::InvalidState);
            }
            Ok(count)
        })?;
        self.budget.check(host)?;
        batch.commit();
        Ok(CallStep::Complete(BuiltinStep::Return(Value::String(id))))
    }

    async fn resolved(&mut self, settings: Settings) -> Result<Value, Fault<H::Error>> {
        let language = if let Kind::Language(display) = settings.kind {
            Some(("languageDisplay", Data::String(display.name())))
        } else {
            None
        };
        let fields = [
            ("locale", Data::String(settings.locale.name())),
            ("style", Data::String(settings.style.name())),
            ("type", Data::String(settings.kind.name())),
            ("fallback", Data::String(settings.fallback.name())),
        ];
        let mut size = Size::default();
        size.record(fields.into_iter().chain(language))?;
        pin!(
            self.heap
                .reserve(self.host, self.budget, size.slots, size.units)
        )
        .await?;
        let mut batch = self.heap.batch();
        let result = jillclimb_intl_record::record(
            self.host,
            self.budget,
            &mut batch,
            fields.into_iter().chain(language),
        )?;
        self.budget.check(self.host)?;
        batch.commit();
        Ok(result)
    }
}

/// Start a constructor or prototype call, including guest getters.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: DisplayNamesMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let mut context = Context { host, budget, heap };
    match method {
        DisplayNamesMethod::Constructor => {
            let Some(target) = call.new_target else {
                return Ok(TYPE);
            };
            let locales = call.arg(0);
            let options = call.arg(1);
            let step = pin!(jillclimb_constructor_prototype::begin(
                host,
                context.budget,
                context.heap,
                target,
                PROTOTYPE
            ))
            .await?;
            match step {
                jillclimb_constructor_prototype::Step::Ready(id) => {
                    pin!(context.locales(id, options, locales, None)).await
                }
                jillclimb_constructor_prototype::Step::Invoke(call) => Ok(call.map_resume(|()| {
                    Resume(Phase::Prototype {
                        target,
                        locales,
                        options,
                    })
                })),
            }
        }
        // The shared Intl list operation supplies the workspace for this method.
        DisplayNamesMethod::SupportedLocalesOf => Err(Fault::Unsupported),
        DisplayNamesMethod::Of | DisplayNamesMethod::ResolvedOptions => {
            let Value::Object(id) = call.receiver else {
                return Ok(TYPE);
            };
            let ObjectKind::DisplayNames(settings) = context.heap.kind(id)? else {
                return Ok(TYPE);
            };
            if method == DisplayNamesMethod::ResolvedOptions {
                let result = pin!(context.resolved(settings)).await?;
                return Ok(CallStep::Complete(BuiltinStep::Return(result)));
            }
            let step = pin!(jillclimb_intl_option::convert(
                host,
                context.budget,
                context.heap,
                call.arg(0),
                jillclimb_intl_option::Kind::String
            ))
            .await?;
            pin!(context.of(settings, step)).await
        }
    }
}

/// Continue at exactly the suspended getter or conversion.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => {
            heap.check_value(thrown)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(thrown)));
        }
    };
    let mut context = Context { host, budget, heap };
    match next.0 {
        Phase::Prototype {
            target,
            locales,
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
                return Ok(TYPE);
            };
            pin!(context.locales(id, options, locales, None)).await
        }
        Phase::Locales(id, options, next) => {
            pin!(context.locales(id, options, value, Some(next))).await
        }
        Phase::Option(request, next) => pin!(context.configure(request, Some((next, value)))).await,
        Phase::Code(settings, next) => {
            let step = pin!(jillclimb_intl_option::resume(
                host,
                context.budget,
                context.heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(context.of(settings, step)).await
        }
    }
}
