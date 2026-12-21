//! Resolve number and plural options in ECMA-402 observable order.
#![no_std]

use core::convert::Infallible;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_coerce::{Text, to_boolean, to_number};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_intl_available::Available;
use jillclimb_intl_option::Kind;
use jillclimb_number_style::{
    CompactDisplay, CurrencyDisplay, CurrencySign, DigitOptions, Grouping, Locale, Notation,
    OptionError, Options, PluralKind, PluralLocale, PluralOptions, Precision, Range, RoundingMode,
    Sign, Style, TrailingZero, UnitDisplay,
};
use jillclimb_number_unit::{Currency, Unit};
use jillclimb_numbering_system::System;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{BigIntId, ObjectId, StringId, SymbolId, Value};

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

const MAX_SIGNIFICANT: u8 = 21;
const MAX_FRACTION: u8 = 100;

/// Share accepted spellings with resolvedOptions.
pub trait Name {
    fn name(self) -> &'static str;
}

trait Choice: Name + Copy + Default + 'static {
    const VALUES: &'static [Self];
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Resolved {
    pub options: Options,
    extended: bool,
}

impl Resolved {
    pub fn locale_units(self) -> impl Iterator<Item = u16> {
        self.options.locale_units(self.extended)
    }
}

/// Retain the caller's destination alongside the service through every
/// locale and property read. Single-service callers can use `Infallible`
/// as the other destination.
/// Checked by `//tests/suites/intl_option:intl_clients`.
#[derive(Clone, Copy, Debug)]
pub enum Service<N, P> {
    NumberFormat(N),
    PluralRules(P),
}

/// A completed service returns its own destination and immutable options.
#[derive(Clone, Copy, Debug)]
pub enum Step<N: Copy, P: Copy> {
    Ready(N, Resolved),
    Plural(P, PluralOptions),
    Invoke(CallStep<Resume<N, P>>),
}

impl<N: Copy, P: Copy> Step<N, P> {
    const fn error(kind: ErrorKind) -> Self {
        Self::Invoke(CallStep::Complete(BuiltinStep::Error(kind)))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume<N, P>(Next<N, P>);

impl<N, P> Resume<N, P>
where
    N: Copy,
    P: Copy,
{
    /// The requesting formatter can use this same proof before handling throws.
    pub fn check_heap<H>(&self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        match &self.0 {
            Next::List(next) => next.enter(heap).map(|_| ()),
            Next::Option(_, _, next) => next.check_heap(heap),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Next<N, P> {
    List(PendingGetter<Selection<N, P>>),
    Option(Builder<N, P>, Field, jillclimb_intl_option::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Selection<N, P> {
    next: jillclimb_locale_request::Resume,
    options: Value,
    service: Service<N, P>,
}

#[derive(Clone, Copy, Debug)]
struct Builder<N, P> {
    input: jillclimb_intl_option::Options,
    extension: Option<System>,
    options: Options,
    style: StyleName,
    service: Service<N, (P, PluralLocale, PluralKind)>,
    digits: Digits,
}

impl<N: Copy, P: Copy> Builder<N, P> {
    fn resolved(self) -> Step<N, P> {
        match self.service {
            Service::PluralRules((target, locale, kind)) => Step::Plural(
                target,
                PluralOptions {
                    locale,
                    kind,
                    notation: self.options.notation,
                    mode: self.options.mode,
                    trailing: self.options.trailing,
                    digits: self.options.digits,
                },
            ),
            Service::NumberFormat(target) => Step::Ready(
                target,
                Resolved {
                    options: self.options,
                    extended: Some(self.options.system) == self.extension,
                },
            ),
        }
    }

    async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut field: Field,
        mut step: jillclimb_intl_option::Step,
    ) -> Result<Step<N, P>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            let value = match step {
                jillclimb_intl_option::Step::Ready(value) => value,
                jillclimb_intl_option::Step::Invoke(call) => {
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
                Request::DigitsDone if matches!(self.service, Service::NumberFormat(_)) => {
                    Key::CompactDisplay
                }
                Request::Bound(bound, value) => {
                    field = Field::Number(bound);
                    step = if matches!(value, Value::Undefined) {
                        jillclimb_intl_option::Step::Ready(None)
                    } else {
                        pin!(jillclimb_intl_option::convert(
                            host,
                            budget,
                            heap,
                            value,
                            Kind::Number
                        ))
                        .await?
                        .into()
                    };
                    continue;
                }
                Request::Group(value) => {
                    field = Field::Group;
                    step = pin!(jillclimb_intl_option::convert(
                        host,
                        budget,
                        heap,
                        value,
                        Kind::String
                    ))
                    .await?
                    .into();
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
                jillclimb_locale_list::parse_matcher(r.host, r.budget, r.heap, r.value)??;
                if matches!(self.service, Service::PluralRules(_)) {
                    Key::PluralType
                } else {
                    Key::NumberingSystem
                }
            }
            Key::PluralType => {
                let Service::PluralRules((_, _, kind)) = &mut self.service else {
                    return Err(Fault::InvalidState.into());
                };
                *kind = r.choice()?;
                Key::Notation
            }
            Key::NumberingSystem => {
                if let Some(text) = r.text()? {
                    let units = text.units(r.heap.strings()?)?;
                    self.options.system = jillclimb_locale_list::system_option(
                        r.host,
                        r.budget,
                        self.options.system,
                        units,
                    )??;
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
                if matches!(self.service, Service::PluralRules(_)) {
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
                self.digits.fmin = DigitInput::capture(r.raw(), MAX_FRACTION);
                Key::MaximumFraction
            }
            Key::MaximumFraction => {
                self.digits.fmax = DigitInput::capture(r.raw(), MAX_FRACTION);
                Key::MinimumSignificant
            }
            Key::MinimumSignificant => {
                self.digits.smin = DigitInput::capture(r.raw(), MAX_SIGNIFICANT);
                Key::MaximumSignificant
            }
            Key::MaximumSignificant => {
                self.digits.smax = DigitInput::capture(r.raw(), MAX_SIGNIFICANT);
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
                if matches!(self.service, Service::PluralRules(_)) {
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
        input: &mut jillclimb_intl_option::Options,
    ) -> Result<jillclimb_intl_option::Step, Fault<H::Error>>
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
    fmin: DigitInput,
    fmax: DigitInput,
    smin: DigitInput,
    smax: DigitInput,
    significant: Range,
    min: Option<u8>,
}

impl Digits {
    const fn new() -> Self {
        Self {
            integer: 1,
            increment: 1,
            priority: Priority::Auto,
            fmin: DigitInput::Undefined,
            fmax: DigitInput::Undefined,
            smin: DigitInput::Undefined,
            smax: DigitInput::Undefined,
            significant: Range {
                min: 1,
                max: MAX_SIGNIFICANT,
            },
            min: None,
        }
    }

    fn start<E>(&self, options: &mut Options) -> Result<Request, Error<E>> {
        let has_sig = !matches!(
            (self.smin, self.smax),
            (DigitInput::Undefined, DigitInput::Undefined)
        );
        if has_sig {
            return Ok(Request::Bound(Bound::MinSignificant, self.smin.value()));
        }
        let has_frac = !matches!(
            (self.fmin, self.fmax),
            (DigitInput::Undefined, DigitInput::Undefined)
        );
        if self.priority == Priority::Auto
            && !has_frac
            && matches!(options.notation, Notation::Compact(_))
        {
            return self.finish(options, Precision::COMPACT);
        }
        Ok(Request::Bound(Bound::MinFraction, self.fmin.value()))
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
                self.significant.min = r.digit(1, MAX_SIGNIFICANT)?.unwrap_or(1);
                return Ok(Request::Bound(Bound::MaxSignificant, self.smax.value()));
            }
            Bound::MaxSignificant => {
                self.significant.max = r
                    .digit(self.significant.min, MAX_SIGNIFICANT)?
                    .unwrap_or(MAX_SIGNIFICANT);
                if self.priority != Priority::Auto {
                    return Ok(Request::Bound(Bound::MinFraction, self.fmin.value()));
                }
                Precision::Significant(self.significant)
            }
            Bound::MinFraction => {
                self.min = r.digit(0, MAX_FRACTION)?;
                return Ok(Request::Bound(Bound::MaxFraction, self.fmax.value()));
            }
            Bound::MaxFraction => {
                let max = r.digit(0, MAX_FRACTION)?;
                let defaults = fraction_defaults(options.style, options.notation, self.increment)?;
                let min = self
                    .min
                    .unwrap_or_else(|| defaults.min.min(max.unwrap_or(MAX_FRACTION)));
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

/// Four bounds may survive across guest calls. For a Number in the fixed
/// range, truncation preserves every subsequent integer lower-bound test.
/// Out-of-range Numbers must still pass through the metered conversion
/// when active. No other input is coerced here.
#[derive(Clone, Copy, Debug)]
enum DigitInput {
    Undefined,
    Null,
    Boolean(bool),
    Number(u8),
    OutOfRange,
    String(Compact<StringId>),
    Object(Compact<ObjectId>),
    Symbol(Compact<SymbolId>),
    // ToNumber rejects every BigInt when this bound is selected.
    BigInt,
}

impl DigitInput {
    fn capture(value: Value, max: u8) -> Self {
        match value {
            Value::Undefined => Self::Undefined,
            Value::Null => Self::Null,
            Value::Boolean(b) => Self::Boolean(b),
            Value::Number(n) => {
                if !(0.0..=f64::from(max)).contains(&n) {
                    return Self::OutOfRange;
                }
                match u8::try_from(jillclimb_binary::to_integer_saturating(n)) {
                    Ok(integer) => Self::Number(integer),
                    Err(_) => Self::OutOfRange,
                }
            }
            Value::String(id) => Self::String(Compact(id)),
            Value::Object(id) => Self::Object(Compact(id)),
            Value::Symbol(id) => Self::Symbol(Compact(id)),
            Value::BigInt(_) => Self::BigInt,
        }
    }

    fn value(self) -> Value {
        match self {
            Self::Undefined => Value::Undefined,
            Self::Null => Value::Null,
            Self::Boolean(value) => Value::Boolean(value),
            Self::Number(n) => Value::Number(f64::from(n)),
            Self::OutOfRange => Value::Number(f64::NAN),
            Self::String(id) => Value::String(id.0),
            Self::Object(id) => Value::Object(id.0),
            Self::Symbol(id) => Value::Symbol(id.0),
            Self::BigInt => Value::BigInt(BigIntId::ZERO),
        }
    }
}

// Avoid padding each saved digit bound. References are copied by value.
#[derive(Clone, Copy, Debug)]
#[repr(C, packed)]
struct Compact<T: Copy>(T);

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
        jillclimb_intl_choice::exact(units, T::VALUES, T::name)
            .ok_or_else(|| ErrorKind::Range.into())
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
        let integer = u16::try_from(jillclimb_binary::to_integer_saturating(n))
            .map_err(|_| Fault::InvalidState)?;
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
        Service::<(), Infallible>::NumberFormat(())
    ))
    .await?
    {
        Step::Ready((), resolved) => Ok(Ok(resolved)),
        Step::Plural(never, _) => match never {},
        Step::Invoke(CallStep::Complete(BuiltinStep::Error(error))) => Ok(Err(error)),
        Step::Invoke(_) => Err(Fault::Unsupported),
    }
}

/// Validate the complete locale list before touching any options.
pub async fn begin<H, N, P>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    locales: Value,
    options: Value,
    service: Service<N, P>,
) -> Result<Step<N, P>, Fault<H::Error>>
where
    H: HeapHost,
    N: Copy,
    P: Copy,
{
    heap.check_payer(budget)?;
    let available = match service {
        Service::NumberFormat(_) => Available::Number,
        Service::PluralRules(_) => Available::Plural,
    };
    let goal = jillclimb_locale_request::Goal::Available(available);
    let selection = pin!(jillclimb_locale_request::begin(
        host, budget, heap, locales, goal
    ))
    .await?;
    pin!(selected(host, budget, heap, selection, options, service)).await
}

pub async fn resume<H, N, P>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume<N, P>,
    result: Result<Value, Value>,
) -> Result<Step<N, P>, Fault<H::Error>>
where
    H: HeapHost,
    N: Copy,
    P: Copy,
{
    heap.check_payer(budget)?;
    match resume.0 {
        Next::List(next) => {
            let Selection {
                next,
                options,
                service,
            } = next.enter(heap)?;
            let selection = pin!(jillclimb_locale_request::resume(
                host, budget, heap, next, result
            ))
            .await?;
            pin!(selected(host, budget, heap, selection, options, service)).await
        }
        Next::Option(builder, field, next) => {
            let step = pin!(jillclimb_intl_option::resume(
                host, budget, heap, next, result
            ))
            .await?;
            pin!(builder.advance(host, budget, heap, field, step)).await
        }
    }
}

async fn selected<H, N, P>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    selection: jillclimb_locale_request::Step,
    options: Value,
    service: Service<N, P>,
) -> Result<Step<N, P>, Fault<H::Error>>
where
    H: HeapHost,
    N: Copy,
    P: Copy,
{
    let selected = match selection {
        jillclimb_locale_request::Step::Ready(selected) => selected,
        jillclimb_locale_request::Step::Invoke(call) => {
            let next = match call {
                CallStep::Complete(result) => return Ok(Step::Invoke(CallStep::Complete(result))),
                CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
            };
            let pending = heap.suspend_getter(Selection {
                next,
                options,
                service,
            })?;
            return Ok(Step::Invoke(
                call.map_resume(|_| Resume(Next::List(pending))),
            ));
        }
    };
    let (locale, extension, service) = match service {
        Service::NumberFormat(target) => {
            let name = pin!(jillclimb_locale_list::number(host, budget, heap, selected))
                .await?
                .unwrap_or_default();
            (name.locale, name.extension, Service::NumberFormat(target))
        }
        Service::PluralRules(target) => {
            let locale = pin!(jillclimb_locale_list::with_selected(
                host,
                budget,
                heap,
                selected,
                |_, tag| {
                    jillclimb_intl_available::lookup(tag, PluralLocale::lookup)
                        .ok_or(Fault::InvalidState)
                }
            ))
            .await?
            .unwrap_or_default();
            (
                Locale::English,
                None,
                Service::PluralRules((target, locale, PluralKind::Cardinal)),
            )
        }
    };
    let Some(input) = jillclimb_intl_option::Options::coerce(options) else {
        return Ok(Step::error(ErrorKind::Type));
    };
    let mut builder = Builder {
        input,
        extension,
        options: Options {
            locale,
            system: locale.system(extension),
            ..Options::default()
        },
        digits: Digits::new(),
        style: StyleName::Decimal,
        service,
    };
    if matches!(options, Value::Undefined) {
        budget.check(host)?;
        return Ok(builder.resolved());
    }
    let first = Key::LocaleMatcher;
    let step = pin!(first.read(host, budget, heap, &mut builder.input)).await?;
    pin!(builder.advance(host, budget, heap, Field::Property(first), step)).await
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
        let digits = jillclimb_number_data::Currency::get(code).map_or(2, |data| data.digits);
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
