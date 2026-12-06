//! Allocation-free conversion of ECMAScript numerals to binary64.
//!
//! Each entry point charges once before examining each input unit, including
//! separators and lookahead. The final rounding step has bounded input.
#![no_std]
#![forbid(unsafe_code)]

// Every positive binary64 rounding boundary has the form m * 2^e with
// m < 2^54 and e >= -1075. For negative e its terminating decimal has at
// most 768 significant digits (2^54 * 5^1075 < 10^768). For nonnegative e
// it has at most 309. Beyond digit 768 only zero vs. nonzero matters.
const SIGNIFICANT: usize = 768;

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

    fn negative(&mut self) -> Result<bool, E> {
        if let Some(sign @ (b'+' | b'-')) = self.byte() {
            self.advance()?;
            return Ok(sign == b'-');
        }
        Ok(false)
    }

    fn decimal(&mut self) -> Result<Option<f64>, E> {
        let mut digits = Decimal::new();
        let mut any_digit = false;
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
        let Some(exponent) = self.exponent()? else {
            return Ok(None);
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

    fn integer(&mut self, radix: u8) -> Result<Option<f64>, E> {
        let mut words = [0_u64; 16];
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
                for word in &mut words {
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
            rounded(&words)
        }))
    }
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
    let magnitude = cursor.decimal()?;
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
        10 => cursor.decimal()?,
        2 | 8 | 16 => cursor.integer(radix)?,
        _ => return Ok(None),
    };
    if cursor.current.is_some() {
        return Ok(None);
    }
    Ok(value)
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
