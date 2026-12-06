//! Observable `RelativeTimeFormat` reads and conversions on the guest stack.
#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;
use core::pin::pin;

use call::{BuiltinStep, Call, CallStep, ErrorKind};
use coerce::{Text, to_number};
use heap::{Heap, HeapHost, ObjectKind};
use intl_option::Kind;
use intl_record::{Data, PartField, Size};
use intl_render::{Output, Pattern};
use intrinsic::{Intrinsic, RelativeTimeFormatMethod as Method};
use language_tag::is_well_formed_type;
use locale_request::Goal;
use number_localize::Part;
use number_round::WIDTH;
use numbering_system::System;
use policy::{Budget, Fault, Resource};
use relative_format::{Relative, Unit};
use relative_style::{Numeric, Options, Style};
use value::{ObjectId, StringId, Value};

const PROTOTYPE: Intrinsic = Intrinsic::RelativeTimeFormatPrototype;
const TYPE: State = State::Error(ErrorKind::Type);
const RANGE: State = State::Error(ErrorKind::Range);

/// Store only handles and resolved slots during guest callbacks.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Prototype(ObjectId),
    Locales(ObjectId, locale_request::Resume),
    Input(Input, intl_option::Resume),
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
    input: intl_option::Options,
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
    Locales(ObjectId, Option<(locale_request::Resume, Value)>),
    Selected(ObjectId, Option<StringId>),
    Read(Input, Option<(intl_option::Resume, Value)>),
    Create(Settings),
    Resolved(Options),
    Render(Options, Output, f64, &'static Unit),
    Supported,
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
}

impl<H> Context<'_, H>
where
    H: HeapHost,
{
    async fn run(mut self, mut state: State) -> Result<CallStep<Resume>, Fault<H::Error>> {
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        let answer = loop {
            match state {
                State::Start(method) => state = self.start(method)?,
                State::Reply(next, result) => {
                    let (Ok(value) | Err(value)) = result;
                    self.heap.check_value(value)?;
                    if result.is_err() {
                        break BuiltinStep::Throw(value);
                    }
                    state = self.reply(next, value)?;
                }
                State::Prototype(target) => {
                    match pin!(constructor_prototype::begin(
                        self.host,
                        self.budget,
                        self.heap,
                        target,
                        PROTOTYPE
                    ))
                    .await?
                    {
                        constructor_prototype::Step::Ready(prototype) => {
                            state = State::Locales(prototype, None)
                        }
                        constructor_prototype::Step::Invoke(step) => {
                            return Ok(step.map_resume(|()| Resume(Next::Prototype(target))));
                        }
                    }
                }
                State::Locales(prototype, reply) => {
                    pin!(self.locales(prototype, reply, &mut state)).await?
                }
                State::Selected(prototype, selection) => {
                    let Some(input) = intl_option::Options::coerce(self.call.arg(1)) else {
                        break BuiltinStep::Error(ErrorKind::Type);
                    };
                    let nu = pin!(locale_list::numbering_system(
                        self.host,
                        self.budget,
                        self.heap,
                        selection
                    ))
                    .await?;
                    let options = Options {
                        system: nu.unwrap_or_default(),
                        extension: nu.is_some(),
                        ..Options::default()
                    };
                    let settings = Settings {
                        prototype,
                        input,
                        options,
                    };
                    state = State::Read(Input::Option(settings, Field::Matcher), None);
                }
                State::Read(input, reply) => pin!(self.collect(input, reply, &mut state)).await?,
                State::Supported => {
                    // TODO(anp) Route observable locale filtering through
                    // the VM's shared list collector when it is available.
                    break pin!(locale_list::supported(
                        self.host,
                        self.budget,
                        self.heap,
                        self.call.arg(0),
                        self.call.arg(1)
                    ))
                    .await?;
                }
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

    fn start(&self, method: Method) -> Result<State, Fault<H::Error>> {
        if method == Method::Constructor {
            return Ok(self.call.new_target.map_or(TYPE, State::Prototype));
        }
        if self.call.new_target.is_some() {
            return Ok(TYPE);
        }
        if method == Method::SupportedLocalesOf {
            return Ok(State::Supported);
        }
        let Value::Object(id) = self.call.receiver else {
            return Ok(TYPE);
        };
        let ObjectKind::RelativeTimeFormat(options) = self.heap.kind(id)? else {
            return Ok(TYPE);
        };
        let output = match method {
            Method::ResolvedOptions => return Ok(State::Resolved(options)),
            Method::Format => Output::Text,
            Method::FormatToParts => Output::Parts,
            Method::Constructor | Method::SupportedLocalesOf => return Err(Fault::InvalidState),
        };
        Ok(State::Read(Input::Amount(options, output), None))
    }

    fn reply(&mut self, next: Next, value: Value) -> Result<State, Fault<H::Error>> {
        Ok(match next {
            Next::Prototype(target) => {
                let prototype = constructor_prototype::finish(
                    self.host,
                    self.budget,
                    self.heap,
                    target,
                    value,
                    PROTOTYPE,
                )?;
                let Some(prototype) = prototype else {
                    return Ok(TYPE);
                };
                State::Locales(prototype, None)
            }
            Next::Locales(prototype, next) => State::Locales(prototype, Some((next, value))),
            Next::Input(input, next) => State::Read(input, Some((next, value))),
        })
    }

    async fn locales(
        &mut self,
        prototype: ObjectId,
        reply: Option<(locale_request::Resume, Value)>,
        state: &mut State,
    ) -> Result<(), Fault<H::Error>> {
        let step = match reply {
            None => {
                pin!(locale_request::begin(
                    self.host,
                    self.budget,
                    self.heap,
                    self.call.arg(0),
                    Goal::English
                ))
                .await?
            }
            Some((next, value)) => {
                pin!(locale_request::resume(
                    self.host,
                    self.budget,
                    self.heap,
                    next,
                    Ok(value)
                ))
                .await?
            }
        };
        *state = match step {
            locale_request::Step::Ready(tag) => State::Selected(prototype, tag),
            locale_request::Step::Invoke(step) => {
                State::Invoke(step.map_resume(|next| Resume(Next::Locales(prototype, next))))
            }
        };
        Ok(())
    }

    async fn collect(
        &mut self,
        mut input: Input,
        reply: Option<(intl_option::Resume, Value)>,
        state: &mut State,
    ) -> Result<(), Fault<H::Error>> {
        let step = if let Some((next, value)) = reply {
            pin!(intl_option::resume(
                self.host,
                self.budget,
                self.heap,
                next,
                Ok(value)
            ))
            .await?
        } else {
            pin!(self.read(&mut input)).await?
        };
        *state = match step {
            intl_option::Step::Invoke(step) => {
                State::Invoke(step.map_resume(|next| Resume(Next::Input(input, next))))
            }
            intl_option::Step::Ready(value) => self.process(input, value)?,
        };
        Ok(())
    }

    fn process(&mut self, input: Input, value: Option<Value>) -> Result<State, Fault<H::Error>> {
        match input {
            Input::Option(mut settings, field) => {
                if let Some(value) = value
                    && let Err(error) = self.accept(&mut settings.options, field, value)?
                {
                    return Ok(State::Error(error));
                }
                let Some(next) = field.next() else {
                    return Ok(State::Create(settings));
                };
                Ok(State::Read(Input::Option(settings, next), None))
            }
            Input::Amount(options, output) => {
                let value = value.ok_or(Fault::InvalidState)?;
                let Some(amount) = to_number(self.host, self.budget, self.heap, value)? else {
                    return Ok(TYPE);
                };
                // Even a non-finite number requires the unit conversion.
                Ok(State::Read(Input::Unit(options, output, amount), None))
            }
            Input::Unit(options, output, amount) => {
                let value = value.ok_or(Fault::InvalidState)?;
                let Some(text) = Text::new(value)? else {
                    return Ok(TYPE);
                };
                if !amount.is_finite() {
                    return Ok(RANGE);
                }
                let Some(unit) = Unit::parse(text.units(self.heap.strings()?)?) else {
                    return Ok(RANGE);
                };
                Ok(State::Render(options, output, amount, unit))
            }
        }
    }

    async fn read(&mut self, input: &mut Input) -> Result<intl_option::Step, Fault<H::Error>> {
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
        pin!(intl_option::convert(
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
            return Ok(
                locale_list::parse_matcher(self.host, self.budget, self.heap, Some(value))?
                    .map(|_| ()),
            );
        }
        let Some(text) = Text::new(value)? else {
            return Ok(Err(ErrorKind::Type));
        };
        let name = text.units(self.heap.strings()?)?;
        match field {
            Field::System => {
                if !is_well_formed_type(name, || self.budget.charge(self.host, Resource::Fuel, 1))?
                {
                    return Ok(Err(ErrorKind::Range));
                }
                if let Some(system) = System::parse(name) {
                    options.extension &= options.system == system;
                    options.system = system;
                }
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
        let fields = [
            ("locale", Data::String(options.locale())),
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
        let result = intl_record::record(self.host, self.budget, &mut batch, fields)?;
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
        let relative =
            Relative::new(amount, unit, options, &mut digits).map_err(|_| Fault::InvalidState)?;
        pin!(intl_render::format(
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
    }
    .run(State::Start(method))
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
    }
    .run(State::Reply(resume.0, result))
}
