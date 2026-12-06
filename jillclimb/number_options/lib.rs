//! Resolve number and plural options in ECMA-402 observable order.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, CallStep, ErrorKind};
use coerce::{Text, to_boolean, to_number};
use heap::{Heap, HeapHost};
use intl_option::Kind;
use language_tag::{Keyword, LanguageTag, is_well_formed_type};
use number_style::{
    CompactDisplay, CurrencyDisplay, CurrencySign, DigitOptions, Grouping, Notation, OptionError,
    Options, PluralKind, PluralOptions, Precision, Range, RoundingMode, Sign, Style, TrailingZero,
    UnitDisplay,
};
use number_unit::{Currency, Unit};
use numbering_system::System;
use policy::{Budget, Fault, Resource};
use value::Value;

macro_rules! choices {
    ($ty:ident, $($variant:ident = $name:literal),+ $(,)?) => {
        impl Name for $ty {
            fn name(self) -> &'static str {
                match self { $(Self::$variant => $name,)+ }
            }
        }

        impl Choice for $ty {
            const VALUES: &'static [Self] = &[$(Self::$variant,)+];
        }
    };
}

macro_rules! keys {
    ($($key:ident: $kind:ident = $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug)]
        enum Key { $($key,)+ }

        impl Key {
            const fn property(self) -> (&'static str, Kind) {
                match self { $(Self::$key => ($name, Kind::$kind),)+ }
            }
        }
    };
}

/// Share accepted spellings with resolvedOptions.
pub trait Name {
    fn name(self) -> &'static str;
}

trait Choice: Name + Copy + Default + 'static {
    const VALUES: &'static [Self];
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Resolved {
    pub locale: &'static str,
    pub options: Options,
}

#[derive(Clone, Copy, Debug)]
pub enum Service {
    NumberFormat,
    PluralRules,
}

/// Resolution returns immutable options, requests guest code, or completes
/// abruptly. Only property receivers and pending values survive guest entry.
#[derive(Clone, Copy, Debug)]
pub enum Step {
    Ready(Resolved),
    Plural(PluralOptions),
    Invoke(CallStep<Resume>),
}

impl Step {
    const fn error(kind: ErrorKind) -> Self {
        Self::Invoke(CallStep::Complete(BuiltinStep::Error(kind)))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    List(locale_request::Resume, Value, Service),
    Option(Builder, Field, intl_option::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Builder {
    input: intl_option::Options,
    extension: Option<System>,
    options: Options,
    style: StyleName,
    plural: Option<PluralKind>,
    digits: Digits,
}

impl Builder {
    fn resolved(self) -> Step {
        if let Some(kind) = self.plural {
            return Step::Plural(PluralOptions {
                kind,
                notation: self.options.notation,
                mode: self.options.mode,
                trailing: self.options.trailing,
                digits: self.options.digits,
            });
        }
        let locale = if Some(self.options.system) == self.extension {
            self.options.system.locale()
        } else {
            "en"
        };
        Step::Ready(Resolved {
            locale,
            options: self.options,
        })
    }

    async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut field: Field,
        mut step: intl_option::Step,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            let value = match step {
                intl_option::Step::Ready(value) => value,
                intl_option::Step::Invoke(call) => {
                    return Ok(Step::Invoke(
                        call.map_resume(|next| Resume(Next::Option(self, field, next))),
                    ));
                }
            };
            let mut reader = Reader {
                host,
                budget,
                heap,
                value,
            };
            let request = match self.accept(field, &mut reader) {
                Ok(request) => request,
                Err(Error::Guest(error)) => return Ok(Step::error(error)),
                Err(Error::Terminal(fault)) => return Err(fault),
            };
            let next = match request {
                Request::Get(key) => key,
                Request::DigitsDone if self.plural.is_none() => Key::CompactDisplay,
                Request::Bound(bound, value) => {
                    field = Field::Number(bound);
                    step = if matches!(value, Value::Undefined) {
                        intl_option::Step::Ready(None)
                    } else {
                        pin!(intl_option::convert(
                            host,
                            budget,
                            heap,
                            value,
                            Kind::Number
                        ))
                        .await?
                    };
                    continue;
                }
                Request::Group(value) => {
                    field = Field::Group;
                    step = pin!(intl_option::convert(
                        host,
                        budget,
                        heap,
                        value,
                        Kind::String
                    ))
                    .await?;
                    continue;
                }
                Request::Done | Request::DigitsDone => {
                    budget.check(host)?;
                    return Ok(self.resolved());
                }
            };
            field = Field::Property(next);
            step = pin!(next.read(host, budget, heap, &mut self.input)).await?;
        }
    }

    fn accept<H>(&mut self, field: Field, r: &mut Reader<'_, H>) -> Result<Request, Error<H::Error>>
    where
        H: HeapHost,
    {
        let key = match field {
            Field::Number(bound) => return self.digits.bound(bound, r, &mut self.options),
            Field::Group => {
                self.options.grouping = r.grouping(self.options.grouping)?;
                return Ok(Request::Get(Key::SignDisplay));
            }
            Field::Property(key) => key,
        };
        let next = match key {
            Key::LocaleMatcher => {
                locale_list::parse_matcher(r.host, r.budget, r.heap, r.value)??;
                if self.plural.is_some() {
                    Key::PluralType
                } else {
                    Key::NumberingSystem
                }
            }
            Key::PluralType => {
                self.plural = Some(r.choice()?);
                Key::Notation
            }
            Key::NumberingSystem => {
                if let Some(text) = r.text()? {
                    let units = text.units(r.heap.strings()?)?;
                    if !is_well_formed_type(units, || r.budget.charge(r.host, Resource::Fuel, 1))? {
                        return Err(ErrorKind::Range.into());
                    }
                    if let Some(requested) = System::parse(units) {
                        self.options.system = requested;
                    }
                }
                Key::Style
            }
            Key::Style => {
                self.style = r.choice()?;
                if self.style == StyleName::Percent {
                    self.options.style = Style::Percent;
                }
                Key::Currency
            }
            Key::Currency => {
                if let Some(text) = r.text()? {
                    let units = text.units(r.heap.strings()?)?;
                    let code = Currency::parse(units).ok_or(ErrorKind::Range)?;
                    if self.style == StyleName::Currency {
                        self.options.style = Style::Currency {
                            code,
                            display: CurrencyDisplay::default(),
                            sign: CurrencySign::default(),
                        };
                    }
                } else if self.style == StyleName::Currency {
                    return Err(ErrorKind::Type.into());
                }
                Key::CurrencyDisplay
            }
            Key::CurrencyDisplay => {
                let value = r.choice()?;
                if let Style::Currency { display, .. } = &mut self.options.style {
                    *display = value;
                }
                Key::CurrencySign
            }
            Key::CurrencySign => {
                let value = r.choice()?;
                if let Style::Currency { sign, .. } = &mut self.options.style {
                    *sign = value;
                }
                Key::Unit
            }
            Key::Unit => {
                if let Some(text) = r.text()? {
                    let units = text.units(r.heap.strings()?)?;
                    let unit = Unit::parse(units).ok_or(ErrorKind::Range)?;
                    if self.style == StyleName::Unit {
                        self.options.style = Style::Unit {
                            unit,
                            display: UnitDisplay::default(),
                        };
                    }
                } else if self.style == StyleName::Unit {
                    return Err(ErrorKind::Type.into());
                }
                Key::UnitDisplay
            }
            Key::UnitDisplay => {
                let value = r.choice()?;
                if let Style::Unit { display, .. } = &mut self.options.style {
                    *display = value;
                }
                Key::Notation
            }
            Key::Notation => {
                self.options.notation = r.choice()?;
                // PluralRules reads compactDisplay before digit options.
                // NumberFormat reads it after all active digit conversions.
                if self.plural.is_some() {
                    Key::CompactDisplay
                } else {
                    Key::MinimumInteger
                }
            }
            Key::MinimumInteger => {
                self.digits.integer = r.digit(1, 21)?.unwrap_or(1);
                Key::MinimumFraction
            }
            // Save the original values. Later getters can replace the
            // properties, and inactive bounds must never be coerced.
            Key::MinimumFraction => {
                self.digits.fmin = r.raw();
                Key::MaximumFraction
            }
            Key::MaximumFraction => {
                self.digits.fmax = r.raw();
                Key::MinimumSignificant
            }
            Key::MinimumSignificant => {
                self.digits.smin = r.raw();
                Key::MaximumSignificant
            }
            Key::MaximumSignificant => {
                self.digits.smax = r.raw();
                Key::Increment
            }
            Key::Increment => {
                self.digits.increment = r.number(1, 5000)?.unwrap_or(1);
                if !DigitOptions::valid_increment(self.digits.increment) {
                    return Err(ErrorKind::Range.into());
                }
                Key::RoundingMode
            }
            Key::RoundingMode => {
                if let Some(text) = r.text()? {
                    let units = text.units(r.heap.strings()?)?;
                    self.options.mode = RoundingMode::parse(units).ok_or(ErrorKind::Range)?;
                }
                Key::Priority
            }
            Key::Priority => {
                self.digits.priority = r.choice()?;
                Key::TrailingZero
            }
            Key::TrailingZero => {
                self.options.trailing = r.choice()?;
                return self.digits.start(&mut self.options);
            }
            Key::CompactDisplay => {
                let value = r.choice()?;
                if matches!(self.options.notation, Notation::Compact(_)) {
                    self.options.notation = Notation::Compact(value);
                    self.options.grouping = Grouping::Min2;
                }
                if self.plural.is_some() {
                    Key::MinimumInteger
                } else {
                    Key::Grouping
                }
            }
            Key::Grouping => {
                if let Some(value) = r.value {
                    if matches!(value, Value::Boolean(true)) {
                        self.options.grouping = Grouping::Always;
                    } else if !to_boolean(r.heap, value)? {
                        self.options.grouping = Grouping::Off;
                    } else {
                        return Ok(Request::Group(value));
                    }
                }
                Key::SignDisplay
            }
            Key::SignDisplay => {
                self.options.sign = r.choice()?;
                return Ok(Request::Done);
            }
        };
        Ok(Request::Get(next))
    }
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Property(Key),
    Number(Bound),
    Group,
}

enum Request {
    Get(Key),
    Bound(Bound, Value),
    Group(Value),
    DigitsDone,
    Done,
}

keys!(
    LocaleMatcher: String = "localeMatcher",
    PluralType: String = "type",
    NumberingSystem: String = "numberingSystem",
    Style: String = "style",
    Currency: String = "currency",
    CurrencyDisplay: String = "currencyDisplay",
    CurrencySign: String = "currencySign",
    Unit: String = "unit",
    UnitDisplay: String = "unitDisplay",
    Notation: String = "notation",
    MinimumInteger: Number = "minimumIntegerDigits",
    MinimumFraction: Raw = "minimumFractionDigits",
    MaximumFraction: Raw = "maximumFractionDigits",
    MinimumSignificant: Raw = "minimumSignificantDigits",
    MaximumSignificant: Raw = "maximumSignificantDigits",
    Increment: Number = "roundingIncrement",
    RoundingMode: String = "roundingMode",
    Priority: String = "roundingPriority",
    TrailingZero: String = "trailingZeroDisplay",
    CompactDisplay: String = "compactDisplay",
    Grouping: Raw = "useGrouping",
    SignDisplay: String = "signDisplay",
);

impl Key {
    async fn read<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        input: &mut intl_option::Options,
    ) -> Result<intl_option::Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (key, kind) = self.property();
        let mut buffer = [0_u16; "minimumSignificantDigits".len()];
        let name = buffer.get_mut(..key.len()).ok_or(Fault::InvalidState)?;
        for (unit, byte) in name.iter_mut().zip(key.bytes()) {
            *unit = u16::from(byte);
        }
        pin!(input.read(host, budget, heap, name, kind)).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Bound {
    MinSignificant,
    MaxSignificant,
    MinFraction,
    MaxFraction,
}

#[derive(Clone, Copy, Debug)]
struct Digits {
    integer: u8,
    increment: u16,
    priority: Priority,
    fmin: Value,
    fmax: Value,
    smin: Value,
    smax: Value,
    significant: Range,
    min: Option<u8>,
}

impl Digits {
    const fn new() -> Self {
        Self {
            integer: 1,
            increment: 1,
            priority: Priority::Auto,
            fmin: Value::Undefined,
            fmax: Value::Undefined,
            smin: Value::Undefined,
            smax: Value::Undefined,
            significant: Range { min: 1, max: 21 },
            min: None,
        }
    }

    fn start<E>(&self, options: &mut Options) -> Result<Request, Error<E>> {
        let has_sig = !matches!((self.smin, self.smax), (Value::Undefined, Value::Undefined));
        if has_sig {
            return Ok(Request::Bound(Bound::MinSignificant, self.smin));
        }
        let has_frac = !matches!((self.fmin, self.fmax), (Value::Undefined, Value::Undefined));
        if self.priority == Priority::Auto
            && !has_frac
            && matches!(options.notation, Notation::Compact(_))
        {
            let precision = Precision::More {
                fraction: Range { min: 0, max: 0 },
                significant: Range { min: 1, max: 2 },
            };
            return self.finish(options, precision);
        }
        Ok(Request::Bound(Bound::MinFraction, self.fmin))
    }

    fn bound<H>(
        &mut self,
        bound: Bound,
        r: &mut Reader<'_, H>,
        options: &mut Options,
    ) -> Result<Request, Error<H::Error>>
    where
        H: HeapHost,
    {
        let precision = match bound {
            Bound::MinSignificant => {
                self.significant.min = r.digit(1, 21)?.unwrap_or(1);
                return Ok(Request::Bound(Bound::MaxSignificant, self.smax));
            }
            Bound::MaxSignificant => {
                self.significant.max = r.digit(self.significant.min, 21)?.unwrap_or(21);
                if self.priority != Priority::Auto {
                    return Ok(Request::Bound(Bound::MinFraction, self.fmin));
                }
                Precision::Significant(self.significant)
            }
            Bound::MinFraction => {
                self.min = r.digit(0, 100)?;
                return Ok(Request::Bound(Bound::MaxFraction, self.fmax));
            }
            Bound::MaxFraction => {
                let max = r.digit(0, 100)?;
                let defaults = fraction_defaults(options.style, options.notation, self.increment)?;
                let min = self
                    .min
                    .unwrap_or_else(|| defaults.min.min(max.unwrap_or(100)));
                let max = max.unwrap_or_else(|| defaults.max.max(min));
                let fraction = Range { min, max };
                match self.priority {
                    Priority::Auto => Precision::Fraction(fraction),
                    Priority::More => Precision::More {
                        fraction,
                        significant: self.significant,
                    },
                    Priority::Less => Precision::Less {
                        fraction,
                        significant: self.significant,
                    },
                }
            }
        };
        self.finish(options, precision)
    }

    fn finish<E>(&self, options: &mut Options, precision: Precision) -> Result<Request, Error<E>> {
        options.digits = DigitOptions::new(self.integer, precision, self.increment)?;
        Ok(Request::DigitsDone)
    }
}

struct Reader<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a Heap<H>,
    value: Option<Value>,
}

impl<H: HeapHost> Reader<'_, H> {
    fn raw(&self) -> Value {
        self.value.unwrap_or(Value::Undefined)
    }

    fn text(&self) -> Result<Option<Text>, Error<H::Error>> {
        let Some(value) = self.value else {
            return Ok(None);
        };
        Ok(Some(Text::new(value)?.ok_or(ErrorKind::Type)?))
    }

    fn choice<T>(&self) -> Result<T, Error<H::Error>>
    where
        T: Choice,
    {
        let Some(text) = self.text()? else {
            return Ok(T::default());
        };
        let units = text.units(self.heap.strings()?)?;
        for &choice in T::VALUES {
            if units.iter().copied().eq(choice.name().encode_utf16()) {
                return Ok(choice);
            }
        }
        Err(ErrorKind::Range.into())
    }

    fn grouping(&self, fallback: Grouping) -> Result<Grouping, Error<H::Error>> {
        let text = self.text()?.ok_or(Fault::InvalidState)?;
        let units = text.units(self.heap.strings()?)?;
        if units == b"true".map(u16::from) || units == b"false".map(u16::from) {
            Ok(fallback)
        } else if units == b"min2".map(u16::from) {
            Ok(Grouping::Min2)
        } else if units == b"auto".map(u16::from) {
            Ok(Grouping::Auto)
        } else if units == b"always".map(u16::from) {
            Ok(Grouping::Always)
        } else {
            Err(ErrorKind::Range.into())
        }
    }

    fn number(&mut self, min: u16, max: u16) -> Result<Option<u16>, Error<H::Error>> {
        let Some(value) = self.value else {
            return Ok(None);
        };
        let n = to_number(self.host, self.budget, self.heap, value)?.ok_or(ErrorKind::Type)?;
        if !(f64::from(min)..=f64::from(max)).contains(&n) {
            return Err(ErrorKind::Range.into());
        }
        let integer =
            u16::try_from(binary::to_integer_saturating(n)).map_err(|_| Fault::InvalidState)?;
        Ok(Some(integer))
    }

    fn digit(&mut self, min: u8, max: u8) -> Result<Option<u8>, Error<H::Error>> {
        let Some(n) = self.number(u16::from(min), u16::from(max))? else {
            return Ok(None);
        };
        let n = u8::try_from(n).map_err(|_| Fault::InvalidState)?;
        Ok(Some(n))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum StyleName {
    #[default]
    Decimal,
    Percent,
    Currency,
    Unit,
}

choices!(
    StyleName,
    Decimal = "decimal",
    Percent = "percent",
    Currency = "currency",
    Unit = "unit"
);

impl Name for Style {
    fn name(self) -> &'static str {
        match self {
            Self::Decimal => StyleName::Decimal.name(),
            Self::Percent => StyleName::Percent.name(),
            Self::Currency { .. } => StyleName::Currency.name(),
            Self::Unit { .. } => StyleName::Unit.name(),
        }
    }
}

impl Name for Notation {
    fn name(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Scientific => "scientific",
            Self::Engineering => "engineering",
            Self::Compact(_) => "compact",
        }
    }
}

impl Choice for Notation {
    const VALUES: &'static [Self] = &[
        Self::Standard,
        Self::Scientific,
        Self::Engineering,
        Self::Compact(CompactDisplay::Short),
    ];
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Priority {
    #[default]
    Auto,
    More,
    Less,
}

choices!(
    Priority,
    Auto = "auto",
    More = "morePrecision",
    Less = "lessPrecision"
);

impl Name for Precision {
    fn name(self) -> &'static str {
        match self {
            Self::Fraction(_) | Self::Significant(_) => Priority::Auto.name(),
            Self::More { .. } => Priority::More.name(),
            Self::Less { .. } => Priority::Less.name(),
        }
    }
}

choices!(
    Sign,
    Auto = "auto",
    Never = "never",
    Always = "always",
    ExceptZero = "exceptZero",
    Negative = "negative"
);
choices!(
    TrailingZero,
    Auto = "auto",
    StripIfInteger = "stripIfInteger"
);
choices!(CompactDisplay, Short = "short", Long = "long");
choices!(PluralKind, Cardinal = "cardinal", Ordinal = "ordinal");
choices!(
    CurrencyDisplay,
    Symbol = "symbol",
    NarrowSymbol = "narrowSymbol",
    Code = "code",
    Name = "name"
);
choices!(
    CurrencySign,
    Standard = "standard",
    Accounting = "accounting"
);
choices!(
    UnitDisplay,
    Short = "short",
    Narrow = "narrow",
    Long = "long"
);

enum Error<E> {
    Guest(ErrorKind),
    Terminal(Fault<E>),
}

impl<E> From<ErrorKind> for Error<E> {
    fn from(value: ErrorKind) -> Self {
        Self::Guest(value)
    }
}

impl<E> From<OptionError> for Error<E> {
    fn from(value: OptionError) -> Self {
        Self::Guest(match value {
            OptionError::Type => ErrorKind::Type,
            OptionError::Range => ErrorKind::Range,
        })
    }
}

impl<E> From<Fault<E>> for Error<E> {
    fn from(value: Fault<E>) -> Self {
        Self::Terminal(value)
    }
}

/// Entry point for callers without a guest stack.
pub async fn resolve<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
    options: Value,
) -> Result<Result<Resolved, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    match pin!(begin(
        host,
        budget,
        heap,
        locales,
        options,
        Service::NumberFormat
    ))
    .await?
    {
        Step::Ready(resolved) => Ok(Ok(resolved)),
        Step::Plural(_) => Err(Fault::InvalidState),
        Step::Invoke(CallStep::Complete(BuiltinStep::Error(error))) => Ok(Err(error)),
        Step::Invoke(_) => Err(Fault::Unsupported),
    }
}

/// Validate the complete locale list before touching any options.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
    options: Value,
    service: Service,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    // English is the only available locale. PluralRules has no
    // relevant extension keys but must still validate every request.
    let goal = match service {
        Service::NumberFormat => locale_request::Goal::English,
        Service::PluralRules => locale_request::Goal::Validate,
    };
    let selection = pin!(locale_request::begin(host, budget, heap, locales, goal)).await?;
    pin!(selected(host, budget, heap, selection, options, service)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    match resume.0 {
        Next::List(next, options, service) => {
            let selection = pin!(locale_request::resume(host, budget, heap, next, result)).await?;
            pin!(selected(host, budget, heap, selection, options, service)).await
        }
        Next::Option(builder, field, next) => {
            let step = pin!(intl_option::resume(host, budget, heap, next, result)).await?;
            pin!(builder.advance(host, budget, heap, field, step)).await
        }
    }
}

async fn selected<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    selection: locale_request::Step,
    options: Value,
    service: Service,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let extension = match selection {
        locale_request::Step::Ready(None) => None,
        locale_request::Step::Ready(Some(id)) => {
            let request = pin!(locale_list::with_english(
                host,
                budget,
                heap,
                Value::String(id),
                |budget, tag| { extension(host, budget, tag) }
            ))
            .await?;
            request.map_err(|_| Fault::InvalidState)?
        }
        locale_request::Step::Invoke(call) => {
            return Ok(Step::Invoke(
                call.map_resume(|next| Resume(Next::List(next, options, service))),
            ));
        }
    };
    let Some(input) = intl_option::Options::coerce(options) else {
        return Ok(Step::error(ErrorKind::Type));
    };
    let mut builder = Builder {
        input,
        extension,
        options: Options {
            system: extension.unwrap_or_default(),
            ..Options::default()
        },
        digits: Digits::new(),
        style: StyleName::Decimal,
        plural: match service {
            Service::NumberFormat => None,
            Service::PluralRules => Some(PluralKind::Cardinal),
        },
    };
    if matches!(options, Value::Undefined) {
        budget.check(host)?;
        return Ok(builder.resolved());
    }
    let first = Key::LocaleMatcher;
    let step = pin!(first.read(host, budget, heap, &mut builder.input)).await?;
    pin!(builder.advance(host, budget, heap, Field::Property(first), step)).await
}

fn extension<H>(
    host: &H,
    budget: &mut Budget,
    tag: Option<&[u16]>,
) -> Result<Option<System>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(tag) = tag else { return Ok(None) };
    let mut step = || budget.charge(host, Resource::Fuel, 1);
    let parsed = LanguageTag::parse(tag, &mut step)?.ok_or(Fault::InvalidState)?;
    Ok(parsed
        .keyword(Keyword::NumberingSystem, step)?
        .and_then(System::parse))
}

fn fraction_defaults<E>(
    style: Style,
    notation: Notation,
    increment: u16,
) -> Result<Range, Fault<E>> {
    if let Style::Currency { code, .. } = style
        && notation == Notation::Standard
    {
        let code = code.code().ok_or(Fault::InvalidState)?;
        let digits = number_data::Currency::get(code).map_or(2, |data| data.digits);
        return Ok(Range {
            min: digits,
            max: digits,
        });
    }
    let max = if style == Style::Percent || increment != 1 {
        0
    } else {
        3
    };
    Ok(Range { min: 0, max })
}
