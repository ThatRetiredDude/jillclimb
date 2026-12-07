//! Observable `RelativeTimeFormat` reads and conversions on the guest stack.
#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::{Text, to_number};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intl_option::Kind;
use jillclimb_intl_record::{Data, PartField, Size};
use jillclimb_intl_render::{Output, Pattern};
use jillclimb_intrinsic::{Intrinsic, RelativeTimeFormatMethod as Method};
use jillclimb_locale_list::Available;
use jillclimb_locale_request::Goal;
use jillclimb_number_localize::Part;
use jillclimb_number_round::WIDTH;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_relative_format::{Relative, Unit};
use jillclimb_relative_style::{Locale, Numeric, Options, Style};
use jillclimb_value::{ObjectId, StringId, Value};

const PROTOTYPE: Intrinsic = Intrinsic::RelativeTimeFormatPrototype;
const TYPE: State = State::Error(ErrorKind::Type);
const RANGE: State = State::Error(ErrorKind::Range);

/// Store only handles and resolved slots during guest callbacks.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Prototype(ObjectId),
    Locales(ObjectId, jillclimb_locale_request::Resume),
    Input(Input, jillclimb_intl_option::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Option(Settings, Field),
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
    Start(Method),
    Reply(Next, Result<Value, Value>),
    Prototype(ObjectId),
    Locales(ObjectId, Option<(jillclimb_locale_request::Resume, Value)>),
    Options(ObjectId, Option<StringId>),
    Read(Input, Option<(jillclimb_intl_option::Resume, Value)>),
    Create(Settings),
    Resolved(Options),
    Render(Options, Output, f64, &'static Unit),
    Error(ErrorKind),
    Invoke(CallStep<Resume>),
}

struct Context<'a, H>
where
    H: HeapHost,
{
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    call: Call<'a>,
    state: State,
}

impl<H> Context<'_, H>
where
    H: HeapHost,
{
    async fn run(mut self) -> Result<CallStep<Resume>, Fault<H::Error>> {
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        let answer = loop {
            match self.state {
                State::Start(method) => self.start(method)?,
                State::Reply(next, result) => self.reply(next, result)?,
                State::Prototype(target) => pin!(self.prototype(target)).await?,
                State::Locales(prototype, reply) => pin!(self.locales(prototype, reply)).await?,
                State::Options(prototype, tag) => pin!(self.options(prototype, tag)).await?,
                State::Read(input, reply) => pin!(self.collect(input, reply)).await?,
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
                State::Invoke(step) => return Ok(step),
            }
        };
        Ok(CallStep::Complete(answer))
    }

    fn start(&mut self, method: Method) -> Result<(), Fault<H::Error>> {
        if method == Method::Constructor {
            self.state = self.call.new_target.map_or(TYPE, State::Prototype);
        } else if self.call.new_target.is_some() {
            self.state = TYPE;
        } else if method == Method::SupportedLocalesOf {
            // Static locale filtering is dispatched through locale_array.
            return Err(Fault::InvalidState);
        } else if let Value::Object(id) = self.call.receiver
            && let ObjectKind::RelativeTimeFormat(options) = self.heap.kind(id)?
        {
            self.state = match method {
                Method::ResolvedOptions => State::Resolved(options),
                Method::Format => State::Read(Input::Amount(options, Output::Text), None),
                Method::FormatToParts => State::Read(Input::Amount(options, Output::Parts), None),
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
            Next::Prototype(target) => {
                let prototype = jillclimb_constructor_prototype::finish(
                    self.host,
                    self.budget,
                    self.heap,
                    target,
                    value,
                    PROTOTYPE,
                )?;
                match prototype {
                    Some(prototype) => State::Locales(prototype, None),
                    None => TYPE,
                }
            }
            Next::Locales(prototype, next) => State::Locales(prototype, Some((next, value))),
            Next::Input(input, next) => State::Read(input, Some((next, value))),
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
                State::Invoke(step.map_resume(|()| Resume(Next::Prototype(target))))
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
                    self.call.arg(0),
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
                State::Invoke(step.map_resume(|next| Resume(Next::Locales(prototype, next))))
            }
        };
    }

    async fn options(
        &mut self,
        prototype: ObjectId,
        tag: Option<StringId>,
    ) -> Result<(), Fault<H::Error>> {
        let Some(input) = jillclimb_intl_option::Options::coerce(self.call.arg(1)) else {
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
                system: selected.extension.unwrap_or_default(),
                extension: selected.extension.is_some(),
                ..Options::default()
            },
        };
        self.state = State::Read(Input::Option(settings, Field::Matcher), None);
        Ok(())
    }

    async fn collect(
        &mut self,
        mut input: Input,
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
            pin!(self.read(&mut input)).await
        };
        self.process(input, step?)
    }

    fn process(
        &mut self,
        input: Input,
        step: jillclimb_intl_option::Step,
    ) -> Result<(), Fault<H::Error>> {
        let value = match step {
            jillclimb_intl_option::Step::Invoke(step) => {
                self.state =
                    State::Invoke(step.map_resume(|next| Resume(Next::Input(input, next))));
                return Ok(());
            }
            jillclimb_intl_option::Step::Ready(value) => value,
        };
        self.state = match input {
            Input::Option(mut settings, field) => {
                if let Some(value) = value
                    && let Err(error) = self.accept(&mut settings.options, field, value)?
                {
                    State::Error(error)
                } else if let Some(next) = field.next() {
                    State::Read(Input::Option(settings, next), None)
                } else {
                    State::Create(settings)
                }
            }
            Input::Amount(options, output) => {
                let value = value.ok_or(Fault::InvalidState)?;
                // Even a non-finite number requires the unit conversion.
                match to_number(self.host, self.budget, self.heap, value)? {
                    Some(amount) => State::Read(Input::Unit(options, output, amount), None),
                    None => TYPE,
                }
            }
            Input::Unit(options, output, amount) => {
                let value = value.ok_or(Fault::InvalidState)?;
                if let Some(text) = Text::new(value)? {
                    if amount.is_finite()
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

    async fn read(
        &mut self,
        input: &mut Input,
    ) -> Result<jillclimb_intl_option::Step, Fault<H::Error>> {
        let (index, kind) = match input {
            Input::Option(settings, field) => {
                let key: &[u16] = match field {
                    Field::Matcher => &b"localeMatcher".map(u16::from),
                    Field::System => &b"numberingSystem".map(u16::from),
                    Field::Style => &b"style".map(u16::from),
                    Field::Numeric => &b"numeric".map(u16::from),
                };
                return pin!(settings.input.read(
                    self.host,
                    self.budget,
                    self.heap,
                    key,
                    Kind::String
                ))
                .await;
            }
            Input::Amount(..) => (0, Kind::Number),
            Input::Unit(..) => (1, Kind::String),
        };
        pin!(jillclimb_intl_option::convert(
            self.host,
            self.budget,
            self.heap,
            self.call.arg(index),
            kind
        ))
        .await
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
        let mut size = Size::default();
        size.record(fields)?;
        pin!(
            self.heap
                .reserve(self.host, self.budget, size.slots, size.units)
        )
        .await?;
        let mut batch = self.heap.batch();
        let result = jillclimb_intl_record::record(self.host, self.budget, &mut batch, fields)?;
        self.budget.check(self.host)?;
        batch.commit();
        Ok(result)
    }

    async fn render(
        &mut self,
        amount: f64,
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
        call,
        state: State::Start(method),
    }
    .run()
}

pub fn resume<'a, H>(
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    resume: Resume,
    call: Call<'a>,
    result: Result<Value, Value>,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    Context {
        host,
        budget,
        heap,
        call,
        state: State::Reply(resume.0, result),
    }
    .run()
}
