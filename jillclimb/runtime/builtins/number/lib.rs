//! ECMAScript Number digit generation with exact binary64 rounding intervals.
#![no_std]

use core::cmp::Ordering;
use core::error::Error;
use core::fmt;
use core::num::NonZeroU64;

use jillclimb_decimal::{Capacity, Notation};

pub use jillclimb_character::Radix;

/// Longest positional spelling, attained by -(2^-1074) in base 2.
pub const MAX_RADIX_LEN: usize = 1077;

const DECIMAL_LEN: usize = 25;
const HIDDEN_BIT: u64 = 1 << 52;
const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";

/// At most a sign, `0.`, five zeros and seventeen significant digits.
pub type Decimal = jillclimb_decimal::Decimal<DECIMAL_LEN>;

/// A Number with an exact real value. Construction preserves negative zero.
#[derive(Clone, Copy, Debug)]
pub struct Finite(f64);

impl Finite {
    pub const fn new(value: f64) -> Option<Self> {
        if value.is_finite() {
            Some(Self(value))
        } else {
            None
        }
    }

    pub const fn value(self) -> f64 {
        self.0
    }

    /// Format a JSON number without a nonfinite spelling.
    pub fn decimal(self) -> Result<Decimal, FormatError> {
        let mut bytes = [0; DECIMAL_LEN];
        Ok(Decimal::new(format_finite(
            self,
            Style::Radix(Radix::DECIMAL),
            &mut bytes,
        )?)?)
    }

    fn magnitude(self) -> Option<Positive> {
        NonZeroU64::new(self.0.abs().to_bits()).map(Positive)
    }
}

/// Both zeros must bypass interval normalization.
#[derive(Clone, Copy)]
struct Positive(NonZeroU64);

/// Significant digits of an exact, finite binary64 magnitude. A sticky
/// bit distinguishes a nonzero omitted remainder from an exact tie.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Prefix<'a> {
    digits: &'a [u8],
    exponent: i32,
    sticky: bool,
}

impl<'a> Prefix<'a> {
    pub const fn digits(self) -> &'a [u8] {
        self.digits
    }

    pub const fn exponent(self) -> i32 {
        self.exponent
    }

    pub const fn sticky(self) -> bool {
        self.sticky
    }
}

/// A normalized magnitude and the distance to its upper rounding boundary,
/// both over the same denominator. The distance to the lower boundary is
/// halved at normal powers of two above the smallest normal.
struct Interval {
    numerator: Wide,
    denominator: Wide,
    margin: Wide,
    exponent: i32,
    asymmetric: bool,
    inclusive: bool,
}

impl Interval {
    fn new(value: Positive, radix: Radix) -> Result<Self, FormatError> {
        let bits = value.0.get();
        let biased = i32::try_from(bits >> 52).map_err(|_| FormatError::Representation)?;
        let fraction = bits & (HIDDEN_BIT - 1);
        let coefficient = if biased == 0 {
            fraction
        } else {
            fraction | HIDDEN_BIT
        };
        // value = coefficient * 2^power. Doubling the numerator and denominator
        // makes the half-ulp margin an integer numerator as well.
        let power = biased.max(1).saturating_sub(1075);
        let shift = power.max(0).unsigned_abs();
        let mut interval = Self {
            numerator: Wide::new(coefficient << 1),
            denominator: Wide::new(2),
            margin: Wide::new(1),
            exponent: 0,
            asymmetric: fraction == 0 && biased > 1,
            inclusive: coefficient & 1 == 0,
        };
        // Shift the limbs in place: number formatting can run deep inside
        // a replacement callback on a small interpreter stack.
        interval.numerator.shift(shift)?;
        interval.denominator.shift(power.min(0).unsigned_abs())?;
        interval.margin.shift(shift)?;
        interval.normalize(radix)?;
        Ok(interval)
    }

    /// Place the leading digit at the units position. At most 1074
    /// multiplications by the radix are needed for a nonzero binary64.
    fn normalize(&mut self, radix: Radix) -> Result<(), FormatError> {
        let radix = u64::from(radix.base());
        if self.numerator < self.denominator {
            while self.numerator < self.denominator {
                self.numerator.scale(radix)?;
                self.margin.scale(radix)?;
                self.exponent = self.exponent.saturating_sub(1);
            }
        } else {
            let mut next = self.denominator;
            next.scale(radix)?;
            while next <= self.numerator {
                self.denominator = next;
                self.exponent = self.exponent.saturating_add(1);
                next.scale(radix)?;
            }
        }
        Ok(())
    }

    /// The quotient is a single digit. Keep the exact remainder in place.
    fn digit(&mut self) -> Result<u8, FormatError> {
        let mut digit = 0_u8;
        while self.numerator >= self.denominator {
            self.numerator.subtract(&self.denominator)?;
            digit = digit.checked_add(1).ok_or(FormatError::Representation)?;
        }
        Ok(digit)
    }

    /// Test the candidates on either side of the remainder. Among equally
    /// short candidates choose the nearest, breaking ties with an even
    /// coefficient (ECMA-262 `Number::toString`, Note 2).
    fn round_up(&self, odd: bool) -> Result<Option<bool>, FormatError> {
        let mut below = self.numerator;
        if self.asymmetric {
            below.scale(2)?;
        }
        let mut above = self.denominator;
        above.subtract(&self.numerator)?;
        let contains = |distance: &Wide| {
            *distance < self.margin || (self.inclusive && *distance == self.margin)
        };
        let up = match (contains(&below), contains(&above)) {
            (false, false) => return Ok(None),
            (true, false) => false,
            (false, true) => true,
            (true, true) => match self.numerator.cmp(&above) {
                Ordering::Less => false,
                Ordering::Greater => true,
                Ordering::Equal => odd,
            },
        };
        Ok(Some(up))
    }
}

/// Most significant limb first so array ordering is numeric. The initial
/// denominator is at most 2^1075. Any scaled remainder is less than 36
/// times that, and the margin grows only while below the denominator.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Wide([u64; 17]);

impl Wide {
    const fn new(value: u64) -> Self {
        let mut limbs = [0; 17];
        let [.., last] = &mut limbs;
        *last = value;
        Self(limbs)
    }

    fn shift(&mut self, mut bits: u32) -> Result<(), FormatError> {
        while bits != 0 {
            let shift = bits.min(63);
            self.scale(1_u64.unbounded_shl(shift))?;
            bits = bits.saturating_sub(shift);
        }
        Ok(())
    }

    fn scale(&mut self, factor: u64) -> Result<(), FormatError> {
        let mut carry = 0;
        for limb in self.0.iter_mut().rev() {
            (*limb, carry) = limb.carrying_mul(factor, carry);
        }
        if carry != 0 {
            return Err(FormatError::Representation);
        }
        Ok(())
    }

    fn subtract(&mut self, rhs: &Self) -> Result<(), FormatError> {
        let mut borrow = false;
        for (limb, &sub) in self.0.iter_mut().zip(&rhs.0).rev() {
            (*limb, borrow) = limb.borrowing_sub(sub, borrow);
        }
        if borrow {
            return Err(FormatError::Representation);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FormatError {
    Capacity(Capacity),
    Representation,
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Capacity(_) => "Number output buffer too small",
            Self::Representation => "Number digit representation failure",
        })
    }
}

impl From<Capacity> for FormatError {
    fn from(source: Capacity) -> Self {
        Self::Capacity(source)
    }
}

impl Error for FormatError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Capacity(source) => Some(source),
            Self::Representation => None,
        }
    }
}

/// An explicit exponential spelling always uses decimal digits.
#[derive(Clone, Copy)]
enum Style {
    Radix(Radix),
    Exponential,
}

/// ECMAScript `Number::toString` in base ten.
pub fn decimal(value: f64) -> Result<Decimal, FormatError> {
    let mut bytes = [0; DECIMAL_LEN];
    Ok(Decimal::new(format_into(
        value,
        Style::Radix(Radix::DECIMAL),
        &mut bytes,
    )?)?)
}

/// `Number.prototype.toExponential` with omitted fraction digits.
pub fn exponential(value: f64) -> Result<Decimal, FormatError> {
    let mut bytes = [0; DECIMAL_LEN];
    Ok(Decimal::new(format_into(
        value,
        Style::Exponential,
        &mut bytes,
    )?)?)
}

/// Significant digits of the absolute value's shortest decimal spelling,
/// together with the power of ten of its first digit. ECMA-402 uses this
/// decimal value for rounding in `ToIntlMathematicalValue`.
pub fn significand(value: Finite, digits: &mut [u8; 17]) -> Result<(&[u8], i32), FormatError> {
    shortest(value, Radix::DECIMAL, digits)
}

/// ECMAScript `Number::toString` in bases 2 through 36. Returns the used
/// part of the destination. A short destination remains unchanged.
pub fn radix(value: f64, radix: Radix, destination: &mut [u8]) -> Result<&[u8], FormatError> {
    format_into(value, Style::Radix(radix), destination)
}

fn format_into(value: f64, style: Style, destination: &mut [u8]) -> Result<&[u8], FormatError> {
    let Some(finite) = Finite::new(value) else {
        let text: &[u8] = if value.is_nan() {
            b"NaN"
        } else if value.is_sign_negative() {
            b"-Infinity"
        } else {
            b"Infinity"
        };
        let output = destination.get_mut(..text.len()).ok_or(Capacity)?;
        output.copy_from_slice(text);
        return Ok(output);
    };
    format_finite(finite, style, destination)
}

fn format_finite(
    finite: Finite,
    style: Style,
    destination: &mut [u8],
) -> Result<&[u8], FormatError> {
    let mut digits = [0; 54];
    let radix = match style {
        Style::Radix(base) => base,
        Style::Exponential => Radix::DECIMAL,
    };
    let (digits, exponent) = shortest(finite, radix, &mut digits)?;
    let notation = match style {
        Style::Exponential => Notation::Scientific,
        Style::Radix(Radix::DECIMAL) if !(-6..=20).contains(&exponent) => Notation::Scientific,
        Style::Radix(_) => Notation::Fixed,
    };
    let written = jillclimb_decimal::write_into(
        destination,
        finite.value() < 0.0,
        digits,
        exponent,
        notation,
    )?;
    destination
        .get(..written)
        .ok_or(FormatError::Representation)
}

/// Extract at most `N` significant decimal digits. If the expansion
/// terminates earlier, zero-fill the rest of the caller's buffer.
pub fn exact<const N: usize>(
    value: Finite,
    digits: &mut [u8; N],
) -> Result<Prefix<'_>, FormatError> {
    if N == 0 {
        return Err(FormatError::Capacity(Capacity));
    }
    digits.fill(b'0');
    let Some(value) = value.magnitude() else {
        return Ok(Prefix {
            digits: b"0",
            exponent: 0,
            sticky: false,
        });
    };
    let mut interval = Interval::new(value, Radix::DECIMAL)?;
    for (index, byte) in digits.iter_mut().enumerate() {
        *byte = b'0'
            .checked_add(interval.digit()?)
            .ok_or(FormatError::Representation)?;
        if interval.numerator == Wide::new(0) {
            return Ok(Prefix {
                digits: digits.get(..=index).ok_or(FormatError::Representation)?,
                exponent: interval.exponent,
                sticky: false,
            });
        }
        interval.numerator.scale(10)?;
    }
    Ok(Prefix {
        digits,
        exponent: interval.exponent,
        sticky: true,
    })
}

/// For base 2, 53 significant digits suffice exactly. For larger bases
/// a grid with 54 digits has relative spacing <= 3^-53, smaller than
/// either binary64 rounding margin.
fn shortest(value: Finite, radix: Radix, digits: &mut [u8]) -> Result<(&[u8], i32), FormatError> {
    let Some(value) = value.magnitude() else {
        return Ok((b"0", 0));
    };
    let mut interval = Interval::new(value, radix)?;
    let radix = radix.base();
    let mut odd = false;
    for (index, byte) in digits.iter_mut().enumerate() {
        let mut digit = interval.digit()?;
        odd = (odd && radix & 1 != 0) ^ (digit & 1 != 0);
        let rounding = interval.round_up(odd)?;
        if rounding == Some(true) {
            digit = digit.checked_add(1).ok_or(FormatError::Representation)?;
            if digit == radix {
                // Any carry after the first digit would have produced an
                // admissible upper candidate at the preceding step.
                if index != 0 {
                    return Err(FormatError::Representation);
                }
                return Ok((b"1", interval.exponent.saturating_add(1)));
            }
        }
        *byte = *DIGITS
            .get(usize::from(digit))
            .ok_or(FormatError::Representation)?;
        if rounding.is_some() {
            let used = digits.get(..=index).ok_or(FormatError::Representation)?;
            return Ok((used, interval.exponent));
        }
        interval.numerator.scale(u64::from(radix))?;
        interval.margin.scale(u64::from(radix))?;
    }
    Err(FormatError::Representation)
}
