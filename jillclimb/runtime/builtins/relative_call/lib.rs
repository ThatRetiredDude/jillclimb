//! Observable `RelativeTimeFormat` reads and conversions on the guest stack.
#![no_std]

use core::future::Future;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::{Text, to_number};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intl_option::Kind;
use jillclimb_intl_record::{Data, PartField, publish_record};
use jillclimb_intl_render::{Output, Pattern};
use jillclimb_intrinsic::{Intrinsic, RelativeTimeFormatMethod as Method};
use jillclimb_locale_list::Available;
use jillclimb_locale_request::Goal;
use jillclimb_number_localize::Part;
use jillclimb_number_round::WIDTH;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_relative_format::{Finite, Relative, Unit};
use jillclimb_relative_style::{Locale, Numeric, Options, Style};
use jillclimb_value::{ObjectId, StringId, Value};

const PROTOTYPE: Intrinsic = Intrinsic::RelativeTimeFormatPrototype;
const TYPE: State = State::Error(ErrorKind::Type);
const RANGE: State = State::Error(ErrorKind::Range);

/// Store only handles and resolved slots during guest callbacks.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<([Value; 2], Next)>);

#[derive(Clone, Copy, Debug)]
enum Next {
    Prototype(jillclimb_constructor_prototype::Lookup),
    Locales(ObjectId, jillclimb_locale_request::Resume),
    Option(Settings, Field, jillclimb_intl_option::Resume),
    Argument(Argument, jillclimb_intl_option::Conversion),
}

#[derive(Clone, Copy, Debug)]
enum Argument {
    Amount(Options, Output),
    Unit(Options, Output, f64),
}

#[derive(Clone, Copy, Debug)]
struct Settings {
    prototype: ObjectId,
    input: jillclimb_intl_option::Options,
    options: Options,
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Matcher,
    System,
    Style,
    Numeric,
}

impl Field {
    const fn next(self) -> Option<Self> {
        match self {
            Self::Matcher => Some(Self::System),
            Self::System => Some(Self::Style),
            Self::Style => Some(Self::Numeric),
            Self::Numeric => None,
        }
    }
}

// Finish each observable read before starting the next one. No input
// driver remains on the native stack while rendering a result.
enum State {
    Start(Method, Value, Option<ObjectId>),
    Reply(Next, Result<Value, Value>),
    Prototype(ObjectId),
    Locales(ObjectId, Option<(jillclimb_locale_request::Resume, Value)>),
    Options(ObjectId, Option<StringId>),
    Read(
        Settings,
        Field,
        Option<(jillclimb_intl_option::Resume, Value)>,
    ),
    Convert(Argument, Option<(jillclimb_intl_option::Conversion, Value)>),
    Create(Settings),
    Resolved(Options),
    Render(Options, Output, Finite, &'static Unit),
    Error(ErrorKind),
    Invoke(CallStep<Next>),
}

struct Context<'a, H>
where
    H: HeapHost,
{
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    args: [Value; 2],
    state: State,
}

impl<H> Context<'_, H>
where
    H: HeapHost,
{
    async fn run(mut self) -> Result<CallStep<Resume>, Fault<H::Error>> {
        self.heap.check_payer(self.budget)?;
        self.budget.charge_fuel(self.host, 1).await?;
        let answer = loop {
            match self.state {
                State::Start(method, receiver, target) => self.start(method, receiver, target)?,
                State::Reply(next, result) => self.reply(next, result)?,
                State::Prototype(target) => pin!(self.prototype(target)).await?,
                State::Locales(prototype, reply) => pin!(self.locales(prototype, reply)).await?,
                State::Options(prototype, tag) => pin!(self.options(prototype, tag)).await?,
                State::Read(settings, field, reply) => {
                    pin!(self.collect(settings, field, reply)).await?
                }
                State::Convert(input, reply) => pin!(self.convert(input, reply)).await?,
                State::Create(settings) => {
                    break BuiltinStep::Return(pin!(self.create(settings)).await?);
                }
                State::Resolved(options) => {
                    break BuiltinStep::Return(pin!(self.resolved(options)).await?);
                }
                State::Render(options, output, amount, unit) => {
                    break BuiltinStep::Return(
                        pin!(self.render(amount, unit, options, output)).await?,
                    );
                }
                State::Error(kind) => break BuiltinStep::Error(kind),
                State::Invoke(step) => {
                    return step.try_map_resume(|next| {
                        self.heap.suspend_getter((self.args, next)).map(Resume)
                    });
                }
            }
        };
        Ok(CallStep::Complete(answer))
    }

    fn start(
        &mut self,
        method: Method,
        receiver: Value,
        target: Option<ObjectId>,
    ) -> Result<(), Fault<H::Error>> {
        if method == Method::Constructor {
            self.state = target.map_or(TYPE, State::Prototype);
        } else if target.is_some() {
            self.state = TYPE;
        } else if method == Method::SupportedLocalesOf {
            // Static locale filtering is dispatched through locale_array.
            return Err(Fault::InvalidState);
        } else if let Value::Object(id) = receiver
            && let ObjectKind::RelativeTimeFormat(options) = self.heap.kind(id)?
        {
            self.state = match method {
                Method::ResolvedOptions => State::Resolved(options),
                Method::Format => State::Convert(Argument::Amount(options, Output::Text), None),
                Method::FormatToParts => {
                    State::Convert(Argument::Amount(options, Output::Parts), None)
                }
                Method::Constructor | Method::SupportedLocalesOf => {
                    return Err(Fault::InvalidState);
                }
            };
        } else {
            self.state = TYPE;
        }
        Ok(())
    }

    fn reply(&mut self, next: Next, result: Result<Value, Value>) -> Result<(), Fault<H::Error>> {
        let (Ok(value) | Err(value)) = result;
        self.heap.check_value(value)?;
        if result.is_err() {
            self.state = State::Invoke(CallStep::Complete(BuiltinStep::Throw(value)));
            return Ok(());
        }
        self.state = match next {
            Next::Prototype(lookup) => {
                let prototype = lookup.finish(self.host, self.budget, self.heap, value)?;
                match prototype {
                    Some(prototype) => State::Locales(prototype, None),
                    None => TYPE,
                }
            }
            Next::Locales(prototype, next) => State::Locales(prototype, Some((next, value))),
            Next::Option(settings, field, next) => {
                State::Read(settings, field, Some((next, value)))
            }
            Next::Argument(input, next) => State::Convert(input, Some((next, value))),
        };
        Ok(())
    }

    async fn prototype(&mut self, target: ObjectId) -> Result<(), Fault<H::Error>> {
        let step = pin!(jillclimb_constructor_prototype::begin(
            self.host,
            self.budget,
            self.heap,
            target,
            PROTOTYPE,
        ))
        .await?;
        self.state = match step {
            jillclimb_constructor_prototype::Step::Ready(prototype) => {
                State::Locales(prototype, None)
            }
            jillclimb_constructor_prototype::Step::Invoke(step) => {
                State::Invoke(step.map_resume(Next::Prototype))
            }
        };
        Ok(())
    }

    async fn locales(
        &mut self,
        prototype: ObjectId,
        reply: Option<(jillclimb_locale_request::Resume, Value)>,
    ) -> Result<(), Fault<H::Error>> {
        let step = match reply {
            None => {
                pin!(jillclimb_locale_request::begin(
                    self.host,
                    self.budget,
                    self.heap,
                    self.args[0],
                    Goal::Available(Available::Number)
                ))
                .await
            }
            Some((next, value)) => {
                pin!(jillclimb_locale_request::resume(
                    self.host,
                    self.budget,
                    self.heap,
                    next,
                    Ok(value)
                ))
                .await
            }
        };
        self.select_locale(prototype, step?);
        Ok(())
    }

    fn select_locale(&mut self, prototype: ObjectId, step: jillclimb_locale_request::Step) {
        self.state = match step {
            jillclimb_locale_request::Step::Ready(tag) => State::Options(prototype, tag),
            jillclimb_locale_request::Step::Invoke(step) => {
                State::Invoke(step.map_resume(|next| Next::Locales(prototype, next)))
            }
        };
    }

    async fn options(
        &mut self,
        prototype: ObjectId,
        tag: Option<StringId>,
    ) -> Result<(), Fault<H::Error>> {
        let Some(input) = jillclimb_intl_option::Options::coerce(self.args[1]) else {
            self.state = TYPE;
            return Ok(());
        };
        let selected = pin!(jillclimb_locale_list::number(
            self.host,
            self.budget,
            self.heap,
            tag
        ))
        .await?
        .unwrap_or_default();
        let settings = Settings {
            prototype,
            input,
            options: Options {
                locale: selected.locale,
                system: selected.locale.system(selected.extension),
                extension: selected.extension.is_some(),
                ..Options::default()
            },
        };
        self.state = State::Read(settings, Field::Matcher, None);
        Ok(())
    }

    async fn collect(
        &mut self,
        mut settings: Settings,
        field: Field,
        reply: Option<(jillclimb_intl_option::Resume, Value)>,
    ) -> Result<(), Fault<H::Error>> {
        let step = if let Some((next, value)) = reply {
            pin!(jillclimb_intl_option::resume(
                self.host,
                self.budget,
                self.heap,
                next,
                Ok(value)
            ))
            .await
        } else {
            let key: &[u16] = match field {
                Field::Matcher => &b"localeMatcher".map(u16::from),
                Field::System => &b"numberingSystem".map(u16::from),
                Field::Style => &b"style".map(u16::from),
                Field::Numeric => &b"numeric".map(u16::from),
            };
            pin!(
                settings
                    .input
                    .read(self.host, self.budget, self.heap, key, Kind::String)
            )
            .await
        };
        self.state = match step? {
            jillclimb_intl_option::Step::Invoke(step) => {
                State::Invoke(step.map_resume(|next| Next::Option(settings, field, next)))
            }
            jillclimb_intl_option::Step::Ready(value) => {
                if let Some(value) = value
                    && let Err(error) = self.accept(&mut settings.options, field, value)?
                {
                    State::Error(error)
                } else if let Some(next) = field.next() {
                    State::Read(settings, next, None)
                } else {
                    State::Create(settings)
                }
            }
        };
        Ok(())
    }

    async fn convert(
        &mut self,
        input: Argument,
        reply: Option<(jillclimb_intl_option::Conversion, Value)>,
    ) -> Result<(), Fault<H::Error>> {
        let step = if let Some((next, value)) = reply {
            pin!(jillclimb_intl_option::resume_conversion(
                self.host,
                self.budget,
                self.heap,
                next,
                Ok(value)
            ))
            .await?
        } else {
            let (arg, kind) = match input {
                Argument::Amount(..) => (self.args[0], Kind::Number),
                Argument::Unit(..) => (self.args[1], Kind::String),
            };
            pin!(jillclimb_intl_option::convert(
                self.host,
                self.budget,
                self.heap,
                arg,
                kind
            ))
            .await?
        };
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            self.state = State::Invoke(step.map_resume(|next| Next::Argument(input, next)));
            return Ok(());
        };
        self.state = match input {
            Argument::Amount(options, output) => {
                // Even a non-finite number requires the unit conversion.
                match to_number(self.host, self.budget, self.heap, value)? {
                    Some(amount) => State::Convert(Argument::Unit(options, output, amount), None),
                    None => TYPE,
                }
            }
            Argument::Unit(options, output, amount) => {
                if let Some(text) = Text::new(value)? {
                    if let Some(amount) = Finite::new(amount)
                        && let Some(unit) = Unit::parse(text.units(self.heap.strings()?)?)
                    {
                        State::Render(options, output, amount, unit)
                    } else {
                        RANGE
                    }
                } else {
                    TYPE
                }
            }
        };
        Ok(())
    }

    fn accept(
        &mut self,
        options: &mut Options,
        field: Field,
        value: Value,
    ) -> Result<Result<(), ErrorKind>, Fault<H::Error>> {
        if matches!(field, Field::Matcher) {
            return Ok(jillclimb_locale_list::parse_matcher(
                self.host,
                self.budget,
                self.heap,
                Some(value),
            )?
            .map(|_| ()));
        }
        let Some(text) = Text::new(value)? else {
            return Ok(Err(ErrorKind::Type));
        };
        let name = text.units(self.heap.strings()?)?;
        match field {
            Field::System => {
                let current = options.system;
                let system = match jillclimb_locale_list::system_option(
                    self.host,
                    self.budget,
                    current,
                    name,
                )? {
                    Ok(system) => system,
                    Err(error) => return Ok(Err(error)),
                };
                options.extension &= current == system;
                options.system = system;
            }
            Field::Style => {
                let Some(style) = Style::parse(name) else {
                    return Ok(Err(ErrorKind::Range));
                };
                options.style = style;
            }
            Field::Numeric => {
                let Some(numeric) = Numeric::parse(name) else {
                    return Ok(Err(ErrorKind::Range));
                };
                options.numeric = numeric;
            }
            Field::Matcher => return Err(Fault::InvalidState),
        }
        Ok(Ok(()))
    }

    async fn create(&mut self, settings: Settings) -> Result<Value, Fault<H::Error>> {
        pin!(self.heap.reserve(self.host, self.budget, 1, 0)).await?;
        let mut batch = self.heap.batch();
        let id = batch.create_object(
            self.host,
            self.budget,
            ObjectKind::RelativeTimeFormat(settings.options),
            Some(settings.prototype),
        )?;
        self.budget.check(self.host)?;
        batch.commit();
        Ok(Value::Object(id))
    }

    async fn resolved(&mut self, options: Options) -> Result<Value, Fault<H::Error>> {
        let mut name = [0; Locale::WIDTH];
        let extension = if options.extension {
            Some(options.system)
        } else {
            None
        };
        let locale = options
            .locale
            .spell(extension, &mut name)
            .ok_or(Fault::InvalidState)?;
        let fields = [
            ("locale", Data::Units(locale)),
            ("style", Data::String(options.style.name())),
            ("numeric", Data::String(options.numeric.name())),
            ("numberingSystem", Data::String(options.system.name())),
        ];
        let entries = || fields.iter().copied();
        pin!(publish_record(self.host, self.budget, self.heap, entries)).await
    }

    async fn render(
        &mut self,
        amount: Finite,
        unit: &Unit,
        options: Options,
        output: Output,
    ) -> Result<Value, Fault<H::Error>> {
        let mut digits = [0; WIDTH];
        let relative = Relative::new(amount, unit, options, &mut digits, |cost| {
            self.budget.charge(self.host, Resource::Fuel, cost)
        })?;
        pin!(jillclimb_intl_render::format(
            self.host,
            self.budget,
            self.heap,
            &Time(relative),
            output
        ))
        .await
    }
}

struct Time<'a>(Relative<'a>);

impl Pattern for Time<'_> {
    type Field = PartField;

    fn visit<E>(
        &self,
        mut emit: impl FnMut(&'static str, Part<'_>, Self::Field) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        self.0
            .parts(|kind, text, unit| emit(kind, text, PartField::Unit(unit)))
    }
}

/// Validate the receiver before touching either argument. A constructor
/// resolves its new target prototype before reading locales or options.
pub fn begin<'a, H>(
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    method: Method,
    call: Call<'a>,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    Context {
        host,
        budget,
        heap,
        args: [call.arg(0), call.arg(1)],
        state: State::Start(method, call.receiver, call.new_target),
    }
    .run()
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let (args, next) = resume.0.enter(heap)?;
    let context = Context {
        host,
        budget,
        heap,
        args,
        state: State::Reply(next, result),
    };
    pin!(context.run()).await
}
