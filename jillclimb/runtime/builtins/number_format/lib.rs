//! The precision-taking Number prototype methods.
//!
//! Callers must first perform `ThisNumberValue`, then `ToNumber` on a supplied
//! non-undefined argument, even when the receiver is NaN or infinite.
//! Use None for both absent and undefined arguments.
#![no_std]
#![forbid(unsafe_code)]

use core::error::Error;
use core::fmt;

use jillclimb_decimal::{Capacity, Notation};

/// A fixed result needs at most a sign, 21 integer digits, a point and
/// 100 fractional digits. Scientific and precision results are shorter.
pub type Decimal = jillclimb_decimal::Decimal<123>;

#[derive(Clone, Copy)]
enum Mode {
    Fixed(i32),
    Exponential(i32),
    Precision(i32),
}

impl Mode {
    fn format(self, number: f64) -> Result<Decimal, FormatError> {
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
            Self::Precision(count) if (-6..count).contains(&exponent) => Notation::Fixed,
            Self::Exponential(_) | Self::Precision(_) => Notation::Scientific,
        };
        Ok(Decimal::write(number < 0.0, digits, exponent, notation)?)
    }

    fn width(self, exponent: i32) -> Result<i32, Capacity> {
        match self {
            Self::Fixed(fraction) => exponent
                .checked_add(fraction)
                .ok_or(Capacity)?
                .checked_add(1)
                .ok_or(Capacity),
            Self::Exponential(fraction) => fraction.checked_add(1).ok_or(Capacity),
            Self::Precision(count) => Ok(count),
        }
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
    let count = digit_count(fraction.unwrap_or_default(), 0)?;
    if !number.is_finite() || number.abs() >= 1e21 {
        return Ok(Decimal::new(jillclimb_number::decimal(number)?.as_bytes())?);
    }
    Mode::Fixed(count).format(number)
}

/// `Number.prototype.toExponential` uses the shortest significand if omitted.
pub fn exponential(number: f64, fraction: Option<f64>) -> Result<Decimal, FormatError> {
    if let Some(fraction) = fraction
        && number.is_finite()
    {
        return Mode::Exponential(digit_count(fraction, 0)?).format(number);
    }
    Ok(Decimal::new(
        jillclimb_number::exponential(number)?.as_bytes(),
    )?)
}

/// `Number.prototype.toPrecision` switches notation after rounding.
pub fn precision(number: f64, precision: Option<f64>) -> Result<Decimal, FormatError> {
    if let Some(precision) = precision
        && number.is_finite()
    {
        return Mode::Precision(digit_count(precision, 1)?).format(number);
    }
    Ok(Decimal::new(jillclimb_number::decimal(number)?.as_bytes())?)
}

fn digit_count(argument: f64, minimum: i32) -> Result<i32, FormatError> {
    let count = i32::try_from(jillclimb_binary::to_integer_saturating(argument))
        .map_err(|_| FormatError::Range)?;
    if !(minimum..=100).contains(&count) {
        return Err(FormatError::Range);
    }
    Ok(count)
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
