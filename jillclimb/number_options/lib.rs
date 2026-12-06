//! Resolve English Intl.NumberFormat options in ECMA-402 observable order.
#![no_std]
#![forbid(unsafe_code)]

use call::ErrorKind;
use coerce::{Text, to_boolean, to_number};
use heap::{Heap, HeapHost};
use language_tag::{Keyword, LanguageTag, is_well_formed_type};
use number_style::{
    CompactDisplay, CurrencyDisplay, CurrencySign, DigitOptions, Grouping, Notation, OptionError,
    Options, Precision, Range, RoundingMode, Sign, Style, TrailingZero, UnitDisplay,
};
use number_unit::{Currency, Unit};
use numbering_system::System;
use policy::{Budget, Fault, Resource};
use to_object::to_object_in;
use value::{ObjectId, Value};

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

struct Reader<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a Heap<H>,
    object: ObjectId,
}

impl<H: HeapHost> Reader<'_, H> {
    fn read(&mut self, extension: Option<System>) -> Result<Options, Error<H::Error>> {
        locale_list::matcher(self.host, self.budget, self.heap, self.object)??;
        let mut system = extension.unwrap_or_default();
        if let Some(text) = self.text("numberingSystem")? {
            let units = text.units(self.heap.strings()?)?;
            if !is_well_formed_type(units, || self.budget.charge(self.host, Resource::Fuel, 1))? {
                return Err(ErrorKind::Range.into());
            }
            if let Some(requested) = System::parse(units) {
                system = requested;
            }
        }
        let style = self.style()?;
        let notation = self.choice("notation")?;
        let mut options = Options {
            system,
            style,
            notation,
            ..Options::default()
        };
        self.digits(&mut options)?;
        let compact = self.choice("compactDisplay")?;
        if matches!(notation, Notation::Compact(_)) {
            options.notation = Notation::Compact(compact);
            options.grouping = Grouping::Min2;
        }
        options.grouping = self.grouping(options.grouping)?;
        options.sign = self.choice("signDisplay")?;
        Ok(options)
    }

    fn style(&mut self) -> Result<Style, Error<H::Error>> {
        let style = self.choice("style")?;
        let currency = if let Some(text) = self.text("currency")? {
            let units = text.units(self.heap.strings()?)?;
            Some(Currency::parse(units).ok_or(ErrorKind::Range)?)
        } else if matches!(style, StyleName::Currency) {
            return Err(ErrorKind::Type.into());
        } else {
            None
        };
        let currency_display = self.choice("currencyDisplay")?;
        let sign = self.choice("currencySign")?;
        let unit = if let Some(text) = self.text("unit")? {
            let units = text.units(self.heap.strings()?)?;
            Some(Unit::parse(units).ok_or(ErrorKind::Range)?)
        } else if matches!(style, StyleName::Unit) {
            return Err(ErrorKind::Type.into());
        } else {
            None
        };
        let unit_display = self.choice("unitDisplay")?;
        Ok(match style {
            StyleName::Decimal => Style::Decimal,
            StyleName::Percent => Style::Percent,
            StyleName::Currency => Style::Currency {
                code: currency.ok_or(Fault::InvalidState)?,
                display: currency_display,
                sign,
            },
            StyleName::Unit => Style::Unit {
                unit: unit.ok_or(Fault::InvalidState)?,
                display: unit_display,
            },
        })
    }

    fn digits(&mut self, options: &mut Options) -> Result<(), Error<H::Error>> {
        let integer = self.value("minimumIntegerDigits")?;
        let integer = self.number(integer, 1, 21)?.unwrap_or(1);
        // Read all four properties now. Coerce only the active ranges,
        // after the rounding options and with significant digits first.
        let fmin = self.value("minimumFractionDigits")?;
        let fmax = self.value("maximumFractionDigits")?;
        let smin = self.value("minimumSignificantDigits")?;
        let smax = self.value("maximumSignificantDigits")?;
        let increment = self.value("roundingIncrement")?;
        let increment = self.number(increment, 1, 5000)?.unwrap_or(1);
        if !DigitOptions::valid_increment(increment) {
            return Err(ErrorKind::Range.into());
        }
        options.mode = self.choice("roundingMode")?;
        let priority = self.choice("roundingPriority")?;
        options.trailing = self.choice("trailingZeroDisplay")?;
        let has_sig = !matches!((smin, smax), (Value::Undefined, Value::Undefined));
        let has_frac = !matches!((fmin, fmax), (Value::Undefined, Value::Undefined));
        let precision = if priority == Priority::Auto && has_sig {
            Precision::Significant(self.significant(smin, smax)?)
        } else if priority == Priority::Auto
            && !has_frac
            && matches!(options.notation, Notation::Compact(_))
        {
            Precision::More {
                fraction: Range { min: 0, max: 0 },
                significant: Range { min: 1, max: 2 },
            }
        } else {
            let significant = self.significant(smin, smax)?;
            let defaults = fraction_defaults(options.style, options.notation, increment)?;
            let fraction = self.fraction(fmin, fmax, defaults)?;
            match priority {
                Priority::Auto => Precision::Fraction(fraction),
                Priority::More => Precision::More {
                    fraction,
                    significant,
                },
                Priority::Less => Precision::Less {
                    fraction,
                    significant,
                },
            }
        };
        let integer = u8::try_from(integer).map_err(|_| Fault::InvalidState)?;
        options.digits = DigitOptions::new(integer, precision, increment)?;
        Ok(())
    }

    fn significant(&mut self, min: Value, max: Value) -> Result<Range, Error<H::Error>> {
        let min = self.number(min, 1, 21)?.unwrap_or(1);
        let max = self.number(max, min, 21)?.unwrap_or(21);
        Ok(Range {
            min: u8::try_from(min).map_err(|_| Fault::InvalidState)?,
            max: u8::try_from(max).map_err(|_| Fault::InvalidState)?,
        })
    }

    fn fraction(
        &mut self,
        min: Value,
        max: Value,
        defaults: Range,
    ) -> Result<Range, Error<H::Error>> {
        let min = self.number(min, 0, 100)?;
        let max = self.number(max, 0, 100)?;
        let resolved_min = min.unwrap_or_else(|| u16::from(defaults.min).min(max.unwrap_or(100)));
        let resolved_max = max.unwrap_or_else(|| u16::from(defaults.max).max(resolved_min));
        Ok(Range {
            min: u8::try_from(resolved_min).map_err(|_| Fault::InvalidState)?,
            max: u8::try_from(resolved_max).map_err(|_| Fault::InvalidState)?,
        })
    }

    fn grouping(&mut self, fallback: Grouping) -> Result<Grouping, Error<H::Error>> {
        let value = self.value("useGrouping")?;
        if matches!(value, Value::Undefined) {
            return Ok(fallback);
        }
        if matches!(value, Value::Boolean(true)) {
            return Ok(Grouping::Always);
        }
        if !to_boolean(self.heap, value)? {
            return Ok(Grouping::Off);
        }
        let text = Text::new(value)?.ok_or(ErrorKind::Type)?;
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

    fn number(&mut self, value: Value, min: u16, max: u16) -> Result<Option<u16>, Error<H::Error>> {
        if matches!(value, Value::Undefined) {
            return Ok(None);
        }
        let n = to_number(self.host, self.budget, self.heap, value)?.ok_or(ErrorKind::Type)?;
        if !(f64::from(min)..=f64::from(max)).contains(&n) {
            return Err(ErrorKind::Range.into());
        }
        let integer =
            u16::try_from(binary::to_integer_saturating(n)).map_err(|_| Fault::InvalidState)?;
        Ok(Some(integer))
    }

    fn choice<T>(&mut self, key: &'static str) -> Result<T, Error<H::Error>>
    where
        T: Choice,
    {
        let Some(text) = self.text(key)? else {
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

    fn text(&mut self, key: &'static str) -> Result<Option<Text>, Error<H::Error>> {
        let value = self.value(key)?;
        if matches!(value, Value::Undefined) {
            return Ok(None);
        }
        Ok(Some(Text::new(value)?.ok_or(ErrorKind::Type)?))
    }

    fn value(&mut self, key: &'static str) -> Result<Value, Fault<H::Error>> {
        let mut buffer = [0_u16; "minimumSignificantDigits".len()];
        let name = buffer.get_mut(..key.len()).ok_or(Fault::InvalidState)?;
        for (unit, byte) in name.iter_mut().zip(key.bytes()) {
            *unit = u16::from(byte);
        }
        locale_list::get_option(self.host, self.budget, self.heap, self.object, name)
    }
}

#[derive(Clone, Copy, Default)]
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

#[derive(Clone, Copy, Default, Eq, PartialEq)]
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
    RoundingMode,
    Ceil = "ceil",
    Floor = "floor",
    Expand = "expand",
    Trunc = "trunc",
    HalfCeil = "halfCeil",
    HalfFloor = "halfFloor",
    HalfExpand = "halfExpand",
    HalfTrunc = "halfTrunc",
    HalfEven = "halfEven",
);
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

/// Resolve the entire locale list before reading the options object.
/// Inherited properties participate only when an options value was supplied.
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
    let request = locale_list::with_english(host, budget, heap, locales, |budget, tag| {
        extension(host, budget, tag)
    })
    .await?;
    let extension = match request {
        Ok(extension) => extension,
        Err(error) => return Ok(Err(error)),
    };
    let options = if matches!(options, Value::Undefined) {
        Options {
            system: extension.unwrap_or_default(),
            ..Options::default()
        }
    } else {
        if !matches!(options, Value::Object(_) | Value::Null) {
            heap.reserve(host, budget, 1, 0).await?;
        }
        // Data-only reads cannot publish a temporary wrapper.
        let mut scratch = heap.batch();
        let Some(object) = to_object_in(host, budget, &mut scratch, options)? else {
            return Ok(Err(ErrorKind::Type));
        };
        let mut reader = Reader {
            host,
            budget,
            heap: &scratch,
            object,
        };
        match reader.read(extension) {
            Ok(options) => options,
            Err(Error::Guest(error)) => return Ok(Err(error)),
            Err(Error::Terminal(fault)) => return Err(fault),
        }
    };
    let locale = if Some(options.system) == extension {
        options.system.locale()
    } else {
        "en"
    };
    budget.check(host)?;
    Ok(Ok(Resolved { locale, options }))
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
