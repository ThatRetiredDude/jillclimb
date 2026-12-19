//! ECMA-402 `FormatNumericToString` for finite decimal magnitudes.
#![no_std]

use core::cmp::Ordering;
use core::convert::Infallible;
use core::error::Error;
use core::fmt;

use jillclimb_number_data::{Compact, CompactScale, Table};
use jillclimb_number_style::{
    CompactDisplay, Notation, Options, Precision, Range, Style, TrailingZero,
};
use jillclimb_policy::Fault;

/// A nonzero String converted to a finite Intl mathematical value has at
/// most 309 integer digits. Percent adds two, and fixed formatting needs
/// at most 100 fractional digits and one guard digit.
pub const WIDTH: usize = 412;

/// Digits are normalized ASCII, with a single zero for a zero magnitude.
/// The first digit has power `exponent`. Number and String inputs need
/// a bounded prefix and a sticky bit. A `BigInt` keeps every decimal digit.
#[derive(Clone, Copy, Debug)]
pub struct Magnitude<'a, D = u8> {
    digits: &'a [D],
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
        self.round_into(negative, options, output, || Ok::<_, Fault<Infallible>>(()))
            .map_err(|_| Invalid)
    }
}

impl<'a> Magnitude<'a, u16> {
    /// The exact, unsigned decimal spelling of a `BigInt` is finite even
    /// beyond the overflow threshold for String inputs.
    pub fn integer<E>(
        digits: &'a [u16],
        mut tick: impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<Self, Fault<E>> {
        integer_capacity(digits.len())?;
        let (&first, rest) = digits.split_first().ok_or(Fault::InvalidState)?;
        if first == u16::from(b'0') && !rest.is_empty() {
            return Err(Fault::InvalidState);
        }
        for digit in digits {
            tick()?;
            if !(u16::from(b'0')..=u16::from(b'9')).contains(digit) {
                return Err(Fault::InvalidState);
            }
        }
        let exponent = i32::try_from(rest.len()).map_err(|_| Fault::Overflow)?;
        Ok(Self {
            digits,
            exponent,
            sticky: false,
        })
    }
}

impl<D> Magnitude<'_, D>
where
    D: Copy + Eq + From<u8> + Into<i32>,
{
    /// All work proportional to an unbounded spelling goes through tick.
    pub fn round_into<E>(
        self,
        negative: bool,
        options: Options,
        output: &mut [D],
        mut tick: impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<Rounded<'_, D>, Fault<E>> {
        let mut scaled = self;
        if options.style == Style::Percent && self.digits != [D::from(b'0')] {
            scaled.exponent = scaled.exponent.saturating_add(2);
        }
        let mut scale = Scale::new(options, scaled.exponent);
        let mut base = scaled;
        base.exponent = scaled.exponent.saturating_sub(scale.power());
        if options.notation != Notation::Standard {
            // ComputeExponent first rounds the absolute value. A carry can
            // require a larger power, e.g. 999.9 rounded to "1K".
            let probe = base.precision(false, options, output, &mut tick)?;
            if !probe.is_zero() && probe.exponent != base.exponent {
                scale = Scale::new(options, scaled.exponent.saturating_add(1));
                base.exponent = scaled.exponent.saturating_sub(scale.power());
            }
        }
        let span = base.precision(negative, options, output, &mut tick)?;
        let digits = if span.is_zero() {
            let digit = output.first_mut().ok_or(Fault::Capacity)?;
            *digit = D::from(b'0');
            core::slice::from_ref(digit)
        } else {
            output
                .get(span.start..span.end)
                .ok_or(Fault::InvalidState)?
        };
        let count = i32::try_from(digits.len()).map_err(|_| Fault::Overflow)?;
        let places = count.saturating_sub(span.exponent).saturating_sub(1).max(0);
        let fraction = if places == 0 && options.trailing == TrailingZero::StripIfInteger {
            0
        } else if scale.power() > 0
            && base.exponent < 0
            && span.exponent == 0
            && options.style == Style::Percent
            && matches!(options.notation, Notation::Compact(_))
            && options.digits.precision() == Precision::COMPACT
        {
            // A percent coefficient that rounded up to the new compact
            // unit keeps both significant digits (999.5% becomes 1.0K%).
            places.max(1)
        } else {
            places.max(span.minimum)
        };
        Ok(Rounded {
            digits,
            exponent: span.exponent,
            suffix: scale.finish(&span),
            fraction: u16::try_from(fraction).map_err(|_| Fault::Overflow)?,
        })
    }

    fn precision<E>(
        self,
        negative: bool,
        options: Options,
        output: &mut [D],
        tick: &mut impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<Span, Fault<E>> {
        let precision = options.digits.precision();
        let fraction = match precision {
            Precision::Fraction(range) => range,
            Precision::Significant(range) => {
                return self.significant(negative, options, output, range, tick);
            }
            Precision::More {
                fraction,
                significant,
            }
            | Precision::Less {
                fraction,
                significant,
            } => {
                let result = self.significant(negative, options, output, significant, tick)?;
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
        let mut result = self.quantize(negative, options, output, scale, tick)?;
        result.minimum = i32::from(fraction.min);
        Ok(result)
    }

    fn significant<E>(
        self,
        negative: bool,
        options: Options,
        output: &mut [D],
        range: Range,
        tick: &mut impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<Span, Fault<E>> {
        let scale = self
            .exponent
            .saturating_add(1)
            .saturating_sub(i32::from(range.max));
        let mut result = self.quantize(negative, options, output, scale, tick)?;
        result.minimum = i32::from(range.min)
            .saturating_sub(result.exponent)
            .saturating_sub(1);
        Ok(result)
    }

    /// Round to an integer multiple of increment * 10^scale. Only the
    /// residue modulo twice the increment is needed to determine the
    /// correction and the parity of the lower candidate.
    fn quantize<E>(
        self,
        negative: bool,
        options: Options,
        output: &mut [D],
        scale: i32,
        tick: &mut impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<Span, Fault<E>> {
        let keep = self.exponent.saturating_sub(scale).saturating_add(1);
        let count = usize::try_from(keep.max(0)).map_err(|_| Fault::Overflow)?;
        let increment = i32::from(options.digits.increment());
        let modulus = increment.saturating_mul(2);
        let mut residue = 0_i32;
        if count > output.len() {
            return Err(Fault::Capacity);
        }
        for index in 0..count {
            tick()?;
            residue = residue
                .saturating_mul(10)
                .saturating_add(self.digit(index))
                .checked_rem(modulus)
                .ok_or(Fault::InvalidState)?;
        }
        let odd = residue >= increment;
        let remainder = if odd {
            residue.saturating_sub(increment)
        } else {
            residue
        };
        let tail = self.tail(keep, tick)?;
        let mut correction = remainder.saturating_neg();
        if remainder != 0 || tail.is_some() {
            let halfway = match increment.saturating_sub(remainder.saturating_mul(2)) {
                2.. => Ordering::Less,
                1 => tail.unwrap_or(Ordering::Less),
                0 if tail.is_none() => Ordering::Equal,
                _ => Ordering::Greater,
            };
            if options.mode.increase(negative, halfway, odd) {
                correction = correction.saturating_add(increment);
            }
        }
        let mut first = output.len();
        let mut end = 0;
        let mut target = output.iter_mut().rev();
        let mut write = |total| {
            tick()?;
            let digit = ascii(total).map_err(|_| Fault::InvalidState)?;
            *target.next().ok_or(Fault::Capacity)? = D::from(digit);
            if digit != b'0' {
                first = target.len();
                if end == 0 {
                    end = first.checked_add(1).ok_or(Fault::Overflow)?;
                }
            }
            Ok(total.div_euclid(10))
        };
        for index in (0..count).rev() {
            correction = write(self.digit(index).saturating_add(correction))?;
        }
        if correction < 0 {
            return Err(Fault::InvalidState);
        }
        while correction != 0 {
            correction = write(correction)?;
        }
        if end == 0 {
            return Ok(Span {
                start: 0,
                end: 0,
                exponent: 0,
                minimum: 0,
            });
        }
        let length =
            i32::try_from(output.len().saturating_sub(first)).map_err(|_| Fault::Overflow)?;
        Ok(Span {
            start: first,
            end,
            exponent: scale
                .checked_add(length)
                .and_then(|n| n.checked_sub(1))
                .ok_or(Fault::Overflow)?,
            minimum: 0,
        })
    }

    fn digit(self, index: usize) -> i32 {
        let digit = self
            .digits
            .get(index)
            .copied()
            .unwrap_or_else(|| D::from(b'0'));
        digit.into().saturating_sub(i32::from(b'0'))
    }

    /// Classify the discarded fraction against 0.5. None denotes exact zero.
    fn tail<E>(
        self,
        keep: i32,
        tick: &mut impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<Option<Ordering>, Fault<E>> {
        let Ok(index) = usize::try_from(keep) else {
            return Ok(Some(Ordering::Less));
        };
        let Some((&guard, rest)) = self.digits.get(index..).and_then(<[_]>::split_first) else {
            return Ok(None);
        };
        let mut sticky = self.sticky;
        for &digit in rest {
            tick()?;
            if digit != D::from(b'0') {
                sticky = true;
                break;
            }
        }
        Ok(if guard == D::from(b'0') && !sticky {
            None
        } else if guard == D::from(b'5') && sticky {
            Some(Ordering::Greater)
        } else {
            Some(guard.into().cmp(&i32::from(b'5')))
        })
    }
}

/// The exponent gives the placement of the decimal point in `digits`.
/// The notation power is rendered separately as an exponent or suffix.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rounded<'a, D = u8> {
    digits: &'a [D],
    exponent: i32,
    suffix: Suffix,
    fraction: u16,
}

impl<'a, D> Rounded<'a, D> {
    pub const fn digits(&self) -> &'a [D] {
        self.digits
    }

    pub const fn exponent(&self) -> i32 {
        self.exponent
    }

    pub const fn suffix(&self) -> Suffix {
        self.suffix
    }

    pub const fn power(&self) -> i32 {
        match self.suffix {
            Suffix::Plain => 0,
            Suffix::Exponent(power) => power,
            Suffix::Compact(row) => row.power,
        }
    }

    pub const fn fraction(&self) -> u16 {
        self.fraction
    }
}

/// The pattern for the final signed coefficient, shared by both output passes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Suffix {
    Plain,
    Exponent(i32),
    Compact(&'static Compact),
}

enum Scale {
    Plain,
    Exponent(i32),
    Compact(CompactScale),
}

impl Scale {
    fn new(options: Options, magnitude: i32) -> Self {
        match options.notation {
            Notation::Standard => Self::Plain,
            Notation::Scientific => Self::Exponent(magnitude),
            Notation::Engineering => Self::Exponent(magnitude.div_euclid(3).saturating_mul(3)),
            Notation::Compact(display) => {
                match Table::get(options.locale).compact(magnitude, display == CompactDisplay::Long)
                {
                    Some(scale) if scale.power() != 0 => Self::Compact(scale),
                    _ => Self::Plain,
                }
            }
        }
    }

    const fn power(&self) -> i32 {
        match self {
            Self::Plain => 0,
            Self::Exponent(power) => *power,
            Self::Compact(scale) => scale.power(),
        }
    }

    fn finish(self, span: &Span) -> Suffix {
        match self {
            Self::Plain => Suffix::Plain,
            Self::Exponent(power) => Suffix::Exponent(power),
            Self::Compact(scale) => Suffix::Compact(scale.rounded(span.exponent)),
        }
    }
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

/// Space for the integer spelling, percent scaling and a carry, or
/// minimum integer padding, plus up to 100 fraction digits. Also bound
/// all decimal-point arithmetic to the signed exponent representation.
pub fn integer_capacity<E>(digits: usize) -> Result<usize, Fault<E>> {
    let width = digits
        .checked_add(3)
        .ok_or(Fault::Overflow)?
        .max(21)
        .checked_add(100)
        .ok_or(Fault::Overflow)?;
    i32::try_from(width).map_err(|_| Fault::Overflow)?;
    Ok(width)
}

fn ascii(total: i32) -> Result<u8, Invalid> {
    let digit = u8::try_from(total.rem_euclid(10)).map_err(|_| Invalid)?;
    Ok(b'0'.saturating_add(digit))
}
