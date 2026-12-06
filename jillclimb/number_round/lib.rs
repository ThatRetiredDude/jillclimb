//! ECMA-402 `FormatNumericToString` for finite decimal magnitudes.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::error::Error;
use core::fmt;

use number_style::{Notation, Options, Precision, Range, RoundingMode, Style, TrailingZero};

/// A nonzero String converted to a finite Intl mathematical value has at
/// most 309 integer digits. Percent adds two, and fixed formatting needs
/// at most 100 fractional digits and one guard digit.
pub const WIDTH: usize = 412;

/// Digits are normalized ASCII, with a single zero for a zero magnitude.
/// The power of ten of the first digit is `exponent`. After WIDTH digits
/// only the presence of a nonzero tail affects rounding.
#[derive(Clone, Copy, Debug)]
pub struct Magnitude<'a> {
    digits: &'a [u8],
    exponent: i32,
    sticky: bool,
}

impl<'a> Magnitude<'a> {
    pub fn new(digits: &'a [u8], exponent: i32, sticky: bool) -> Result<Self, Invalid> {
        if digits.is_empty()
            || digits.len() > WIDTH
            || (sticky && digits.len() != WIDTH)
            || !(-324..=308).contains(&exponent)
            || !digits.iter().all(u8::is_ascii_digit)
            || (digits.starts_with(b"0") && (digits != b"0" || exponent != 0))
        {
            return Err(Invalid);
        }
        Ok(Self {
            digits,
            exponent,
            sticky,
        })
    }

    pub fn round(
        self,
        negative: bool,
        options: Options,
        output: &mut [u8; WIDTH],
    ) -> Result<Rounded<'_>, Invalid> {
        let mut scaled = self;
        if options.style == Style::Percent && self.digits != b"0" {
            scaled.exponent = scaled.exponent.saturating_add(2);
        }
        let mut power = exponent_for(options.notation, scaled.exponent);
        let mut base = scaled;
        base.exponent = scaled.exponent.saturating_sub(power);
        if options.notation != Notation::Standard {
            // ComputeExponent first rounds the absolute value. A carry can
            // require a larger power, e.g. 999.9 rounded to "1K".
            let probe = base.precision(false, options, output)?;
            if !probe.is_zero() && probe.exponent != base.exponent {
                power = exponent_for(options.notation, scaled.exponent.saturating_add(1));
                base.exponent = scaled.exponent.saturating_sub(power);
            }
        }
        let span = base.precision(negative, options, output)?;
        let digits = if span.is_zero() {
            b"0"
        } else {
            output.get(span.start..span.end).ok_or(Invalid)?
        };
        let count = i32::try_from(digits.len()).map_err(|_| Invalid)?;
        let places = count.saturating_sub(span.exponent).saturating_sub(1).max(0);
        let fraction = if places == 0 && options.trailing == TrailingZero::StripIfInteger {
            0
        } else {
            places.max(span.minimum)
        };
        Ok(Rounded {
            digits,
            exponent: span.exponent,
            power,
            fraction: u16::try_from(fraction).map_err(|_| Invalid)?,
        })
    }

    fn precision(
        self,
        negative: bool,
        options: Options,
        output: &mut [u8; WIDTH],
    ) -> Result<Span, Invalid> {
        let precision = options.digits.precision();
        let fraction = match precision {
            Precision::Fraction(range) => range,
            Precision::Significant(range) => {
                return self.significant(negative, options, output, range);
            }
            Precision::More {
                fraction,
                significant,
            }
            | Precision::Less {
                fraction,
                significant,
            } => {
                let result = self.significant(negative, options, output, significant)?;
                let magnitude = result
                    .exponent
                    .saturating_add(1)
                    .saturating_sub(i32::from(significant.max));
                let fixed_more_precise = i32::from(fraction.max).saturating_neg() < magnitude;
                if matches!(precision, Precision::More { .. }) != fixed_more_precise {
                    return Ok(result);
                }
                fraction
            }
        };
        let scale = i32::from(fraction.max).saturating_neg();
        let mut result = self.quantize(negative, options, output, scale)?;
        result.minimum = i32::from(fraction.min);
        Ok(result)
    }

    fn significant(
        self,
        negative: bool,
        options: Options,
        output: &mut [u8; WIDTH],
        range: Range,
    ) -> Result<Span, Invalid> {
        let scale = self
            .exponent
            .saturating_add(1)
            .saturating_sub(i32::from(range.max));
        let mut result = self.quantize(negative, options, output, scale)?;
        result.minimum = i32::from(range.min)
            .saturating_sub(result.exponent)
            .saturating_sub(1);
        Ok(result)
    }

    /// Round to an integer multiple of increment * 10^scale. Only the
    /// residue modulo twice the increment is needed to determine the
    /// correction and the parity of the lower candidate.
    fn quantize(
        self,
        negative: bool,
        options: Options,
        output: &mut [u8; WIDTH],
        scale: i32,
    ) -> Result<Span, Invalid> {
        let keep = self.exponent.saturating_sub(scale).saturating_add(1);
        let count = usize::try_from(keep.max(0)).map_err(|_| Invalid)?;
        let increment = i32::from(options.digits.increment());
        let modulus = increment.saturating_mul(2);
        let mut residue = 0_i32;
        for index in 0..count {
            residue = residue
                .saturating_mul(10)
                .saturating_add(self.digit(index))
                .checked_rem(modulus)
                .ok_or(Invalid)?;
        }
        let odd = residue >= increment;
        let remainder = if odd {
            residue.saturating_sub(increment)
        } else {
            residue
        };
        let tail = self.tail(keep);
        let mut correction = remainder.saturating_neg();
        if remainder != 0 || tail.is_some() {
            let halfway = match increment.saturating_sub(remainder.saturating_mul(2)) {
                2.. => Ordering::Less,
                1 => tail.unwrap_or(Ordering::Less),
                0 if tail.is_none() => Ordering::Equal,
                _ => Ordering::Greater,
            };
            if increase(options.mode, negative, halfway, odd) {
                correction = correction.saturating_add(increment);
            }
        }
        let mut target = output.iter_mut().rev();
        for index in (0..count).rev() {
            let total = self.digit(index).saturating_add(correction);
            *target.next().ok_or(Invalid)? = ascii(total)?;
            correction = total.div_euclid(10);
        }
        if correction < 0 {
            return Err(Invalid);
        }
        while correction != 0 {
            *target.next().ok_or(Invalid)? = ascii(correction)?;
            correction = correction.div_euclid(10);
        }
        let start = target.len();
        let used = output.get(start..).ok_or(Invalid)?;
        let Some(first) = used.iter().position(|&d| d != b'0') else {
            return Ok(Span {
                start: 0,
                end: 0,
                exponent: 0,
                minimum: 0,
            });
        };
        let last = used.iter().rposition(|&d| d != b'0').ok_or(Invalid)?;
        let length = i32::try_from(used.len().saturating_sub(first)).map_err(|_| Invalid)?;
        Ok(Span {
            start: start.saturating_add(first),
            end: start.saturating_add(last).saturating_add(1),
            exponent: scale.saturating_add(length).saturating_sub(1),
            minimum: 0,
        })
    }

    fn digit(self, index: usize) -> i32 {
        let ascii = self.digits.get(index).copied().unwrap_or(b'0');
        i32::from(ascii.saturating_sub(b'0'))
    }

    /// Classify the discarded fraction against 0.5; None denotes exact zero.
    fn tail(self, keep: i32) -> Option<Ordering> {
        let Ok(index) = usize::try_from(keep) else {
            return Some(Ordering::Less);
        };
        let (&guard, rest) = self.digits.get(index..)?.split_first()?;
        let sticky = self.sticky || rest.iter().any(|&d| d != b'0');
        match guard {
            b'0' if !sticky => None,
            b'5' if sticky => Some(Ordering::Greater),
            _ => Some(guard.cmp(&b'5')),
        }
    }
}

/// The exponent gives the placement of the decimal point in `digits`.
/// The notation power is rendered separately as an exponent or suffix.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rounded<'a> {
    pub digits: &'a [u8],
    pub exponent: i32,
    pub power: i32,
    pub fraction: u16,
}

struct Span {
    start: usize,
    end: usize,
    exponent: i32,
    minimum: i32,
}

impl Span {
    const fn is_zero(&self) -> bool {
        self.start == self.end
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Invalid;

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid Intl decimal representation")
    }
}

impl Error for Invalid {}

fn exponent_for(notation: Notation, magnitude: i32) -> i32 {
    match notation {
        Notation::Standard => 0,
        Notation::Scientific => magnitude,
        Notation::Engineering => magnitude.div_euclid(3).saturating_mul(3),
        // English compact patterns stop at trillion.
        Notation::Compact(_) => magnitude.clamp(0, 12).div_euclid(3).saturating_mul(3),
    }
}

fn ascii(total: i32) -> Result<u8, Invalid> {
    let digit = u8::try_from(total.rem_euclid(10)).map_err(|_| Invalid)?;
    Ok(b'0'.saturating_add(digit))
}

const fn increase(mode: RoundingMode, negative: bool, halfway: Ordering, odd: bool) -> bool {
    let tie = match mode {
        RoundingMode::Ceil => return !negative,
        RoundingMode::Floor => return negative,
        RoundingMode::Expand => return true,
        RoundingMode::Trunc => return false,
        RoundingMode::HalfCeil => !negative,
        RoundingMode::HalfFloor => negative,
        RoundingMode::HalfExpand => true,
        RoundingMode::HalfTrunc => false,
        RoundingMode::HalfEven => odd,
    };
    halfway.is_gt() || (halfway.is_eq() && tie)
}
