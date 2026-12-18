//! Resolved ECMA-402 number options carried by a formatter instance.
#![no_std]

use core::error::Error;
use core::fmt;

use jillclimb_number_unit::{Currency, Unit};
use jillclimb_numbering_system::System;
use jillclimb_snapshot_derive::Snapshot;

pub use jillclimb_number_locale::Locale;
pub use jillclimb_plural_rules::{
    Category as PluralCategory, Kind as PluralKind, Locale as PluralLocale,
};
pub use jillclimb_rounding::RoundingMode;

/// Defaults for a standard decimal formatter. Style/notation-dependent
/// defaults must be resolved before installing custom options.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Options {
    pub locale: Locale,
    pub system: System,
    pub style: Style,
    pub notation: Notation,
    pub grouping: Grouping,
    pub sign: Sign,
    pub mode: RoundingMode,
    pub trailing: TrailingZero,
    pub digits: DigitOptions,
}

impl Options {
    /// The only extension retained by number formatters is a supported
    /// numbering system. Construction and import use the same spelling.
    pub fn locale_units(self, extended: bool) -> impl Iterator<Item = u16> {
        self.locale.units(extended.then_some(self.system))
    }
}

/// Immutable slots used by an Intl plural rules instance.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PluralOptions {
    pub locale: PluralLocale,
    pub kind: PluralKind,
    pub notation: Notation,
    pub mode: RoundingMode,
    pub trailing: TrailingZero,
    pub digits: DigitOptions,
}

impl PluralOptions {
    pub const fn selector(self) -> PluralSelector {
        PluralSelector {
            locale: self.locale,
            kind: self.kind,
            compact: matches!(self.notation, Notation::Compact(_)),
        }
    }

    /// `ResolvePlural` calls `FormatNumericToString` on the unscaled input.
    /// It uses the sign for rounding but compares unsigned digit strings.
    /// Notation has already determined the default precision.
    pub fn numeric(self) -> Options {
        Options {
            mode: self.mode,
            trailing: self.trailing,
            digits: self.digits,
            sign: Sign::Never,
            grouping: Grouping::Off,
            ..Options::default()
        }
    }
}

/// Selection follows rounding. It does not need to retain another copy
/// of the digit slots across either operand's guest conversion.
#[derive(Clone, Copy, Debug, Default)]
pub struct PluralSelector {
    pub locale: PluralLocale,
    pub kind: PluralKind,
    pub compact: bool,
}

/// Digit bounds and increment verified together. These are representation
/// limits imposed by ECMA-402 `SetNumberFormatDigitOptions`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DigitOptions {
    integer: u8,
    precision: Precision,
    increment: u16,
}

impl DigitOptions {
    pub fn new(integer: u8, precision: Precision, increment: u16) -> Result<Self, OptionError> {
        if !(1..=21).contains(&integer) || !Self::valid_increment(increment) {
            return Err(OptionError::Range);
        }
        match precision {
            Precision::Fraction(fraction) => fraction.check(0, 100)?,
            Precision::Significant(significant) => significant.check(1, 21)?,
            Precision::More {
                fraction,
                significant,
            }
            | Precision::Less {
                fraction,
                significant,
            } => {
                significant.check(1, 21)?;
                fraction.check(0, 100)?;
            }
        }
        if increment != 1 {
            let Precision::Fraction(fraction) = precision else {
                return Err(OptionError::Type);
            };
            if fraction.min != fraction.max {
                return Err(OptionError::Range);
            }
        }
        Ok(Self {
            integer,
            precision,
            increment,
        })
    }

    pub const fn valid_increment(increment: u16) -> bool {
        matches!(
            increment,
            1 | 2 | 5 | 10 | 20 | 25 | 50 | 100 | 200 | 250 | 500 | 1000 | 2000 | 2500 | 5000
        )
    }

    pub const fn integer(self) -> u8 {
        self.integer
    }

    pub const fn precision(self) -> Precision {
        self.precision
    }

    pub const fn increment(self) -> u16 {
        self.increment
    }
}

impl Default for DigitOptions {
    fn default() -> Self {
        Self {
            integer: 1,
            precision: Precision::Fraction(Range { min: 0, max: 3 }),
            increment: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Precision {
    Fraction(Range),
    Significant(Range),
    More { fraction: Range, significant: Range },
    Less { fraction: Range, significant: Range },
}

impl Precision {
    pub const COMPACT: Self = Self::More {
        fraction: Range { min: 0, max: 0 },
        significant: Range { min: 1, max: 2 },
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Snapshot)]
pub struct Range {
    pub min: u8,
    pub max: u8,
}

impl Range {
    const fn check(self, min: u8, max: u8) -> Result<(), OptionError> {
        if self.min < min || self.max > max || self.min > self.max {
            return Err(OptionError::Range);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Style {
    #[default]
    Decimal,
    Percent,
    Currency {
        code: Currency,
        display: CurrencyDisplay,
        sign: CurrencySign,
    },
    Unit {
        unit: Unit,
        display: UnitDisplay,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CurrencyDisplay {
    #[default]
    Symbol,
    NarrowSymbol,
    Code,
    Name,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CurrencySign {
    #[default]
    Standard,
    Accounting,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum UnitDisplay {
    #[default]
    Short,
    Narrow,
    Long,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Notation {
    #[default]
    Standard,
    Scientific,
    Engineering,
    Compact(CompactDisplay),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CompactDisplay {
    #[default]
    Short,
    Long,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Grouping {
    #[default]
    Auto,
    Always,
    Min2,
    Off,
}

impl Grouping {
    /// The bundled patterns all have a three-digit primary group.
    /// The locale minimum counts digits to its left, including padding.
    pub const fn enabled(self, integer_digits: usize, minimum: usize) -> bool {
        let left = integer_digits.saturating_sub(3);
        match self {
            Self::Off => false,
            Self::Always => left >= 1,
            Self::Auto => left >= minimum,
            Self::Min2 => left >= 2 && left >= minimum,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Sign {
    #[default]
    Auto,
    Never,
    Always,
    ExceptZero,
    Negative,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TrailingZero {
    #[default]
    Auto,
    StripIfInteger,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OptionError {
    Range,
    Type,
}

impl fmt::Display for OptionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Range => "invalid number formatting range or increment",
            Self::Type => "rounding increment requires fraction digits",
        })
    }
}

impl Error for OptionError {}
