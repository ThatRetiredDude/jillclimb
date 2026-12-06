//! Allocation-free conversion of ECMAScript numerals.
//!
//! Each entry point charges once before examining each input unit, including
//! separators and lookahead. The final rounding step has bounded input.
#![no_std]
#![forbid(unsafe_code)]

use character::{is_line_terminator, is_white_space};

// Every positive binary64 rounding boundary has the form m * 2^e with
// m < 2^54 and e >= -1075. For negative e its terminating decimal has at
// most 768 significant digits (2^54 * 5^1075 < 10^768). For nonnegative e
// it has at most 309. Beyond digit 768 only zero vs. nonzero matters.
const SIGNIFICANT: usize = 768;

/// The input of an Intl decimal rounding operation. The nonzero prefix
/// consists of ASCII digits. Its first digit has weight 10^`exponent`.
#[derive(Clone, Copy, Debug)]
pub enum Intl<'a> {
    /// NaN, either infinity or either signed zero.
    Special(f64),
    Exact {
        digits: &'a [u8],
        exponent: i32,
        negative: bool,
        /// At least one nonzero digit followed the returned prefix.
        sticky: bool,
    },
}

struct Cursor<'a, T, F> {
    rest: &'a [T],
    current: Option<u16>,
    separators: bool,
    charge: F,
}

impl<'a, T: Copy + Into<u16>, E, F: FnMut() -> Result<(), E>> Cursor<'a, T, F> {
    fn new(input: &'a [T], separators: bool, charge: F) -> Result<Self, E> {
        let mut cursor = Self {
            rest: input,
            current: None,
            separators,
            charge,
        };
        cursor.advance()?;
        Ok(cursor)
    }

    fn advance(&mut self) -> Result<(), E> {
        while let Some((unit, rest)) = self.rest.split_first() {
            (self.charge)()?;
            self.rest = rest;
            let unit = (*unit).into();
            if !self.separators || unit != u16::from(b'_') {
                self.current = Some(unit);
                return Ok(());
            }
        }
        self.current = None;
        Ok(())
    }

    fn byte(&self) -> Option<u8> {
        u8::try_from(self.current?).ok()
    }

    fn trim(&mut self) -> Result<(), E> {
        while let Some(unit) = self.current {
            let Some(c) = char::from_u32(u32::from(unit)) else {
                break;
            };
            if !is_white_space(c) && !is_line_terminator(c) {
                break;
            }
            self.advance()?;
        }
        Ok(())
    }

    fn negative(&mut self) -> Result<bool, E> {
        if let Some(sign @ (b'+' | b'-')) = self.byte() {
            self.advance()?;
            return Ok(sign == b'-');
        }
        Ok(false)
    }

    fn string_number(&mut self, digits: &mut Decimal, words: &mut [u64; 16]) -> Result<Parsed, E> {
        self.trim()?;
        if self.current.is_none() {
            return Ok(Parsed::Decimal(0.0));
        }
        // Nondecimal prefixes are exclusively unsigned.
        let parsed = if self.byte() == Some(b'0') {
            self.advance()?;
            let radix = match self.byte() {
                Some(b'x' | b'X') => Some(16),
                Some(b'o' | b'O') => Some(8),
                Some(b'b' | b'B') => Some(2),
                _ => None,
            };
            if let Some(radix) = radix {
                self.advance()?;
                self.integer(radix, words)?.map(Parsed::Integer)
            } else {
                self.decimal(DecimalMode::AfterZero, digits)?
                    .map(Parsed::Decimal)
            }
        } else {
            self.string_decimal(DecimalMode::Whole, digits)?
                .map(Parsed::Decimal)
        };
        if let Some(number) = parsed {
            self.trim()?;
            if self.current.is_none() {
                return Ok(number);
            }
        }
        Ok(Parsed::Decimal(f64::NAN))
    }

    fn string_decimal(
        &mut self,
        mode: DecimalMode,
        digits: &mut Decimal,
    ) -> Result<Option<f64>, E> {
        let negative = self.negative()?;
        let magnitude = if self.byte() == Some(b'I') {
            for &expected in b"Infinity" {
                if self.byte() != Some(expected) {
                    return Ok(None);
                }
                self.advance()?;
            }
            Some(f64::INFINITY)
        } else {
            self.decimal(mode, digits)?
        };
        Ok(magnitude.map(|value| if negative { -value } else { value }))
    }

    fn decimal(&mut self, mode: DecimalMode, digits: &mut Decimal) -> Result<Option<f64>, E> {
        let mut any_digit = matches!(mode, DecimalMode::AfterZero);
        let mut fraction = false;
        while let Some(byte) = self.byte() {
            if byte.is_ascii_digit() {
                any_digit = true;
                digits.push(byte, fraction);
            } else if byte == b'.' && !fraction {
                fraction = true;
            } else {
                break;
            }
            self.advance()?;
        }
        if !any_digit {
            return Ok(None);
        }
        let exponent = match self.exponent()? {
            Some(exponent) => exponent,
            // An incomplete exponent is outside parseFloat's longest prefix.
            None if matches!(mode, DecimalMode::Prefix) => 0,
            None => return Ok(None),
        };
        Ok(digits.finish(exponent))
    }

    fn exponent(&mut self) -> Result<Option<i128>, E> {
        if !matches!(self.byte(), Some(b'e' | b'E')) {
            return Ok(Some(0));
        }
        self.advance()?;
        let negative = self.negative()?;
        if !matches!(self.byte(), Some(b'0'..=b'9')) {
            return Ok(None);
        }
        // The decimal point can move by at most the input slice length.
        // An exponent saturated at i128::MAX still dominates that shift.
        let mut exponent = 0_i128;
        while let Some(byte @ b'0'..=b'9') = self.byte() {
            let digit = i128::from(byte.saturating_sub(b'0'));
            exponent = exponent.saturating_mul(10).saturating_add(digit);
            self.advance()?;
        }
        Ok(Some(if negative {
            exponent.saturating_neg()
        } else {
            exponent
        }))
    }

    fn integer(&mut self, radix: u8, words: &mut [u64; 16]) -> Result<Option<f64>, E> {
        let mut any_digit = false;
        let mut overflow = false;
        while let Some(byte) = self.byte() {
            let digit = match byte.to_ascii_lowercase() {
                b'0'..=b'9' => byte.saturating_sub(b'0'),
                letter @ b'a'..=b'z' => letter.saturating_sub(b'a').saturating_add(10),
                _ => break,
            };
            if digit >= radix {
                break;
            }
            any_digit = true;
            if !overflow {
                let mut carry = u64::from(digit);
                for word in &mut *words {
                    (*word, carry) = word.carrying_mul(u64::from(radix), carry);
                }
                overflow = carry != 0;
            }
            self.advance()?;
        }
        if !any_digit {
            return Ok(None);
        }
        Ok(Some(if overflow {
            f64::INFINITY
        } else {
            rounded(words)
        }))
    }
}

#[derive(Clone, Copy)]
enum Parsed {
    Decimal(f64),
    Integer(f64),
}

impl Parsed {
    const fn number(self) -> f64 {
        match self {
            Self::Decimal(number) | Self::Integer(number) => number,
        }
    }

    fn intl<'a>(
        self,
        digits: &mut Decimal,
        words: &mut [u64; 16],
        output: &'a mut [u8],
    ) -> Option<Intl<'a>> {
        let number = self.number();
        // ToIntlMathematicalValue consults RoundMVResult only at the
        // underflow and overflow boundaries. Keep the original digits.
        if !number.is_finite() || number.abs().to_bits() == 0 {
            return Some(Intl::Special(number));
        }
        if output.is_empty() {
            return None;
        }
        let (source, exponent) = match self {
            Self::Decimal(_) => {
                let exponent = i32::try_from(digits.shift).ok()?.checked_sub(1)?;
                (digits.bytes.get(1..digits.end)?, exponent)
            }
            Self::Integer(_) => {
                let source = integer_digits(words, &mut digits.bytes)?;
                let exponent = i32::try_from(source.len()).ok()?.checked_sub(1)?;
                (source, exponent)
            }
        };
        let (prefix, tail) = source.split_at_checked(output.len().min(source.len()))?;
        let output = output.get_mut(..prefix.len())?;
        output.copy_from_slice(prefix);
        Some(Intl::Exact {
            digits: output,
            exponent,
            negative: number.is_sign_negative(),
            sticky: digits.sticky || tail.iter().any(|digit| *digit != b'0'),
        })
    }
}

#[derive(Clone, Copy)]
enum DecimalMode {
    Whole,
    AfterZero,
    Prefix,
}

struct Decimal {
    // A point, the significant digits, a sticky digit and "e±ddd".
    bytes: [u8; SIGNIFICANT + 7],
    end: usize,
    shift: i128,
    sticky: bool,
}

impl Decimal {
    const fn new() -> Self {
        Self {
            bytes: [b'.'; SIGNIFICANT + 7],
            end: 1,
            shift: 0,
            sticky: false,
        }
    }

    fn push(&mut self, byte: u8, fraction: bool) {
        if self.end == 1 && byte == b'0' {
            if fraction {
                self.shift = self.shift.saturating_sub(1);
            }
            return;
        }
        if !fraction {
            self.shift = self.shift.saturating_add(1);
        }
        if self.end <= SIGNIFICANT
            && let Some(slot) = self.bytes.get_mut(self.end)
        {
            *slot = byte;
            self.end = self.end.saturating_add(1);
        } else if byte != b'0' {
            self.sticky = true;
        }
    }

    fn finish(&mut self, exponent: i128) -> Option<f64> {
        let exponent = self.shift.saturating_add(exponent);
        self.shift = exponent;
        if self.end == 1 || exponent < -323 {
            return Some(0.0);
        }
        if exponent > 309 {
            return Some(f64::INFINITY);
        }
        let end = self.end.checked_add(6)?;
        let [sticky, marker, sign, digits @ ..] = self.bytes.get_mut(self.end..end)? else {
            return None;
        };
        *sticky = if self.sticky { b'1' } else { b'0' };
        *marker = b'e';
        *sign = if exponent < 0 { b'-' } else { b'+' };
        let mut magnitude = exponent.unsigned_abs();
        for digit in digits.iter_mut().rev() {
            *digit = b'0'.checked_add(u8::try_from(magnitude.checked_rem(10)?).ok()?)?;
            magnitude = magnitude.checked_div(10)?;
        }
        str::from_utf8(self.bytes.get(..end)?).ok()?.parse().ok()
    }
}

/// Parse a complete signed decimal without whitespace, separators or Infinity.
/// Callers such as JSON must also apply their own lexical restrictions.
pub fn decimal<T, E>(input: &[T], charge: impl FnMut() -> Result<(), E>) -> Result<Option<f64>, E>
where
    T: Copy + Into<u16>,
{
    let mut cursor = Cursor::new(input, false, charge)?;
    let negative = cursor.negative()?;
    let magnitude = cursor.decimal(DecimalMode::Whole, &mut Decimal::new())?;
    if cursor.current.is_some() {
        return Ok(None);
    }
    Ok(magnitude.map(|value| if negative { -value } else { value }))
}

/// Convert a lexically valid, unsigned Number literal. Remove any radix
/// prefix first. The lexer determines the radix (including legacy octal)
/// and checks separator placement. This conversion ignores underscores.
pub fn literal<T, E>(
    input: &[T],
    radix: u8,
    charge: impl FnMut() -> Result<(), E>,
) -> Result<Option<f64>, E>
where
    T: Copy + Into<u16>,
{
    let mut cursor = Cursor::new(input, true, charge)?;
    let value = match radix {
        10 => cursor.decimal(DecimalMode::Whole, &mut Decimal::new())?,
        2 | 8 | 16 => cursor.integer(radix, &mut [0; 16])?,
        _ => return Ok(None),
    };
    if cursor.current.is_some() {
        return Ok(None);
    }
    Ok(value)
}

/// ECMA-262 `StringToNumber`. Nondecimal prefixes are exclusively unsigned.
pub fn string_to_number<E>(input: &[u16], charge: impl FnMut() -> Result<(), E>) -> Result<f64, E> {
    let mut cursor = Cursor::new(input, false, charge)?;
    Ok(cursor
        .string_number(&mut Decimal::new(), &mut [0; 16])?
        .number())
}

/// ECMA-402 `ToIntlMathematicalValue` for a string. Write up to 768
/// significant digits, limited by the output capacity. Empty storage for
/// a finite nonzero value yields `None`. Invalid input denotes NaN.
pub fn intl<'a, E>(
    input: &[u16],
    output: &'a mut [u8],
    charge: impl FnMut() -> Result<(), E>,
) -> Result<Option<Intl<'a>>, E> {
    let mut cursor = Cursor::new(input, false, charge)?;
    let mut digits = Decimal::new();
    let mut words = [0; 16];
    let parsed = cursor.string_number(&mut digits, &mut words)?;
    Ok(parsed.intl(&mut digits, &mut words, output))
}

/// ECMA-262 `parseFloat` after `ToString`. Accept the longest decimal prefix.
pub fn parse_float<E>(input: &[u16], charge: impl FnMut() -> Result<(), E>) -> Result<f64, E> {
    let mut cursor = Cursor::new(input, false, charge)?;
    cursor.trim()?;
    Ok(cursor
        .string_decimal(DecimalMode::Prefix, &mut Decimal::new())?
        .unwrap_or(f64::NAN))
}

/// ECMA-262 `parseInt` after `ToString` and `ToInt32`, in that order. All
/// radices use the exact integer value before rounding to binary64.
pub fn parse_int<E>(
    input: &[u16],
    radix: i32,
    charge: impl FnMut() -> Result<(), E>,
) -> Result<f64, E> {
    let Ok(mut radix @ (0 | 2..=36)) = u8::try_from(radix) else {
        return Ok(f64::NAN);
    };
    let mut cursor = Cursor::new(input, false, charge)?;
    cursor.trim()?;
    let negative = cursor.negative()?;
    let mut leading_zero = false;
    if matches!(radix, 0 | 16) && cursor.byte() == Some(b'0') {
        cursor.advance()?;
        if matches!(cursor.byte(), Some(b'x' | b'X')) {
            radix = 16;
            cursor.advance()?;
        } else {
            leading_zero = true;
        }
    }
    if radix == 0 {
        radix = 10;
    }
    let value = match cursor.integer(radix, &mut [0; 16])? {
        Some(value) => value,
        None if leading_zero => 0.0,
        None => return Ok(f64::NAN),
    };
    Ok(if negative { -value } else { value })
}

/// Convert a nonzero 1024-bit integer in at most 309 division passes.
fn integer_digits<'a>(words: &mut [u64; 16], scratch: &'a mut [u8]) -> Option<&'a [u8]> {
    let mut start = scratch.len();
    while words.iter().any(|word| *word != 0) {
        let mut remainder = 0_u128;
        for word in words.iter_mut().rev() {
            let n = (remainder << 64) | u128::from(*word);
            *word = u64::try_from(n.checked_div(10)?).ok()?;
            remainder = n.checked_rem(10)?;
        }
        start = start.checked_sub(1)?;
        *scratch.get_mut(start)? = b'0'.checked_add(u8::try_from(remainder).ok()?)?;
    }
    scratch.get(start..)
}

/// Round a 1024-bit integer once, preserving the low bits for halfway cases.
fn rounded(words: &[u64; 16]) -> f64 {
    let mut words = words.iter().rev().copied();
    // Start at the largest binade, minus one because the significand
    // includes the implicit leading bit. A carry may round to infinity.
    let mut exponent = 2045_u64;
    while let Some(high) = words.next() {
        let shift = high.leading_zeros();
        exponent = exponent.saturating_sub(u64::from(shift));
        if high == 0 {
            continue;
        }
        let low = words.next().unwrap_or_default();
        let head = high.unbounded_shl(shift) | low.unbounded_shr(64_u32.saturating_sub(shift));
        let sticky = low.unbounded_shl(shift) != 0 || words.any(|word| word != 0);
        let significand = head >> 11;
        let tail = head & 0x7ff;
        let round_up = tail > 0x400 || tail == 0x400 && (sticky || significand & 1 != 0);
        let bits = (exponent << 52)
            .saturating_add(significand)
            .saturating_add(u64::from(round_up));
        return f64::from_bits(bits);
    }
    0.0
}
