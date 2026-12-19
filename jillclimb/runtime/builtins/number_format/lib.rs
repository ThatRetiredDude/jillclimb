//! The precision-taking Number prototype methods.
//!
//! Callers must first perform `ThisNumberValue`, then `ToNumber` on a supplied
//! non-undefined argument, even when the receiver is NaN or infinite.
//! Use None for both absent and undefined arguments.
#![no_std]

use core::error::Error;
use core::fmt;
use core::num::NonZeroU8;

use jillclimb_decimal::{Capacity, Notation};
use jillclimb_number::Finite;

/// A fixed result needs at most a sign, 21 integer digits, a point and
/// 100 fractional digits. Scientific and precision results are shorter.
pub type Decimal = jillclimb_decimal::Decimal<123>;

#[derive(Clone, Copy)]
enum Mode {
    Fixed(Fraction),
    Exponential(Fraction),
    Precision(Precision),
}

impl Mode {
    fn format(self, number: Finite) -> Result<Decimal, FormatError> {
        // At most 121 retained digits plus one deciding digit. There is
        // no need for a sticky bit because a tie increases the magnitude.
        let mut digits = [0; 122];
        let exponent = jillclimb_number::exact(number, &mut digits)?.exponent();
        let exponent = round(&mut digits, exponent, self.width(exponent)?)?;
        // A carry can change the width of a fixed result and the notation
        // of a precision result.
        let width = usize::try_from(self.width(exponent)?).map_err(|_| Capacity)?;
        let digits = digits.get(..width).ok_or(Capacity)?;
        let notation = match self {
            Self::Fixed(_) => Notation::Fixed,
            Self::Precision(count) if (-6..i32::from(count.0.get())).contains(&exponent) => {
                Notation::Fixed
            }
            Self::Exponential(_) | Self::Precision(_) => Notation::Scientific,
        };
        Ok(Decimal::write(
            number.value() < 0.0,
            digits,
            exponent,
            notation,
        )?)
    }

    fn width(self, exponent: i32) -> Result<i32, Capacity> {
        match self {
            Self::Fixed(fraction) => exponent
                .checked_add(i32::from(fraction.0))
                .ok_or(Capacity)?
                .checked_add(1)
                .ok_or(Capacity),
            Self::Exponential(fraction) => Ok(i32::from(fraction.0).saturating_add(1)),
            Self::Precision(count) => Ok(i32::from(count.0.get())),
        }
    }
}

/// `toFixed` and `toExponential` permit zero fraction digits.
#[derive(Clone, Copy)]
struct Fraction(u8);

impl Fraction {
    const MAX: u8 = 100;

    fn new(argument: f64) -> Result<Self, FormatError> {
        let count = u8::try_from(jillclimb_binary::to_integer_saturating(argument))
            .map_err(|_| FormatError::Range)?;
        if count > Self::MAX {
            return Err(FormatError::Range);
        }
        Ok(Self(count))
    }
}

/// `toPrecision` needs at least one significant digit.
#[derive(Clone, Copy)]
struct Precision(NonZeroU8);

impl Precision {
    fn new(argument: f64) -> Result<Self, FormatError> {
        let Fraction(count) = Fraction::new(argument)?;
        NonZeroU8::new(count).map(Self).ok_or(FormatError::Range)
    }
}

#[derive(Debug)]
pub enum FormatError {
    /// Throw a guest `RangeError` for an invalid digit count.
    Range,
    /// Terminal failure of digit extraction or output representation.
    Number(jillclimb_number::FormatError),
}

impl From<jillclimb_number::FormatError> for FormatError {
    fn from(error: jillclimb_number::FormatError) -> Self {
        Self::Number(error)
    }
}

impl From<Capacity> for FormatError {
    fn from(error: Capacity) -> Self {
        Self::Number(jillclimb_number::FormatError::Capacity(error))
    }
}

impl fmt::Display for FormatError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Range => formatter.write_str("digit count outside the allowed range"),
            Self::Number(error) => error.fmt(formatter),
        }
    }
}

impl Error for FormatError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Range => None,
            Self::Number(error) => Some(error),
        }
    }
}

/// `Number.prototype.toFixed` checks the range even for a non-finite receiver.
pub fn fixed(number: f64, fraction: Option<f64>) -> Result<Decimal, FormatError> {
    let count = Fraction::new(fraction.unwrap_or_default())?;
    if let Some(finite) = Finite::new(number)
        && number.abs() < 1e21
    {
        return Mode::Fixed(count).format(finite);
    }
    Ok(Decimal::new(jillclimb_number::decimal(number)?.as_bytes())?)
}

/// `Number.prototype.toExponential` uses the shortest significand if omitted.
pub fn exponential(number: f64, fraction: Option<f64>) -> Result<Decimal, FormatError> {
    if let Some(fraction) = fraction
        && let Some(number) = Finite::new(number)
    {
        return Mode::Exponential(Fraction::new(fraction)?).format(number);
    }
    Ok(Decimal::new(
        jillclimb_number::exponential(number)?.as_bytes(),
    )?)
}

/// `Number.prototype.toPrecision` switches notation after rounding.
pub fn precision(number: f64, precision: Option<f64>) -> Result<Decimal, FormatError> {
    if let Some(precision) = precision
        && let Some(number) = Finite::new(number)
    {
        return Mode::Precision(Precision::new(precision)?).format(number);
    }
    Ok(Decimal::new(jillclimb_number::decimal(number)?.as_bytes())?)
}

fn round(digits: &mut [u8], exponent: i32, width: i32) -> Result<i32, Capacity> {
    let count = usize::try_from(width.max(0)).map_err(|_| Capacity)?;
    let (kept, rest) = digits.split_at_mut_checked(count).ok_or(Capacity)?;
    let next = *rest.first().ok_or(Capacity)?;
    // A fixed-point cutoff can fall before the first significant digit.
    if width < 0 || (width == 0 && next < b'5') {
        digits.fill(b'0');
        return Ok(0);
    }
    if next < b'5' {
        return Ok(exponent);
    }
    for digit in kept.iter_mut().rev() {
        if *digit < b'9' {
            *digit = digit.checked_add(1).ok_or(Capacity)?;
            return Ok(exponent);
        }
        *digit = b'0';
    }
    digits.fill(b'0');
    *digits.first_mut().ok_or(Capacity)? = b'1';
    exponent.checked_add(1).ok_or(Capacity)
}
