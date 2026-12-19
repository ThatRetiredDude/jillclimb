//! Allocation-free conversion of ECMAScript numerals.
//!
//! Slice parsers charge once before examining each input unit, including
//! separators and lookahead. The final rounding step has bounded input.
#![no_std]

use jillclimb_binary_round::Magnitude;
use jillclimb_character::{is_line_terminator, is_white_space};

pub use jillclimb_character::{LiteralRadix, Radix};

// Every positive binary64 rounding boundary has the form m * 2^e with
// m < 2^54 and e >= -1075. For negative e its terminating decimal has at
// most 768 significant digits (2^54 * 5^1075 < 10^768). For nonnegative e
// it has at most 309. Beyond digit 768 only zero vs. nonzero matters.
const SIGNIFICANT: usize = 768;

// 5^22 fits in 53 bits, so powers of ten through 10^22 are exact.
const EXACT_POWERS: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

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
        while self.byte().is_some_and(|byte| digits.accept(byte)) {
            self.advance()?;
        }
        Ok(digits.magnitude(mode))
    }

    fn integer(&mut self, radix: Radix, words: &mut [u64; 16]) -> Result<Option<f64>, E> {
        let mut integer = Integer::new(radix);
        while let Some(byte) = self.byte() {
            if !integer.accept(byte, words) {
                break;
            }
            self.advance()?;
        }
        Ok(integer.magnitude(words))
    }
}

struct Integer {
    radix: Radix,
    any_digit: bool,
    overflow: bool,
}

impl Integer {
    const fn new(radix: Radix) -> Self {
        Self {
            radix,
            any_digit: false,
            overflow: false,
        }
    }

    fn accept(&mut self, byte: u8, words: &mut [u64; 16]) -> bool {
        let digit = match byte.to_ascii_lowercase() {
            b'0'..=b'9' => byte.saturating_sub(b'0'),
            letter @ b'a'..=b'z' => letter.saturating_sub(b'a').saturating_add(10),
            _ => return false,
        };
        if digit >= self.radix.base() {
            return false;
        }
        self.any_digit = true;
        if !self.overflow {
            self.overflow =
                multiply_add(words, u64::from(self.radix.base()), u64::from(digit)).is_none();
        }
        true
    }

    fn magnitude(&self, words: &[u64; 16]) -> Option<f64> {
        if !self.any_digit {
            None
        } else if self.overflow {
            Some(f64::INFINITY)
        } else {
            Some(Magnitude::from_words(words).integer().0)
        }
    }
}

/// ECMA-262 `StringNumericLiteral`. Only the decimal prefix and integer
/// magnitude needed for rounding survive a fuel wait.
pub struct StringNumber {
    phase: NumberPhase,
    digits: Decimal,
    words: [u64; 16],
    negative: bool,
}

enum NumberPhase {
    Leading,
    Signed,
    Zero,
    Decimal,
    Integer(Integer),
    Infinity(&'static [u8]),
    Trailing(Parsed),
}

impl StringNumber {
    pub const fn start() -> Self {
        Self {
            phase: NumberPhase::Leading,
            digits: Decimal::new(),
            words: [0; 16],
            negative: false,
        }
    }

    /// Returns false on a syntax error. The result then stays NaN.
    pub fn push(&mut self, unit: u16) -> bool {
        if self.accept(unit) {
            return true;
        }
        self.phase = NumberPhase::Trailing(Parsed::Decimal(f64::NAN));
        false
    }

    pub fn finish(mut self) -> f64 {
        self.end().number()
    }

    fn read<E>(
        &mut self,
        input: &[u16],
        mut charge: impl FnMut() -> Result<(), E>,
    ) -> Result<Parsed, E> {
        for &unit in input {
            charge()?;
            if !self.push(unit) {
                break;
            }
        }
        Ok(self.end())
    }

    fn accept(&mut self, unit: u16) -> bool {
        if let Ok(byte) = u8::try_from(unit) {
            match &mut self.phase {
                NumberPhase::Leading if matches!(byte, b'+' | b'-') => {
                    self.negative = byte == b'-';
                    self.phase = NumberPhase::Signed;
                    return true;
                }
                NumberPhase::Leading if byte == b'0' => {
                    self.phase = NumberPhase::Zero;
                    self.digits.any_digit = true;
                    return true;
                }
                NumberPhase::Leading | NumberPhase::Signed if byte == b'I' => {
                    self.phase = NumberPhase::Infinity(b"nfinity");
                    return true;
                }
                NumberPhase::Leading
                | NumberPhase::Signed
                | NumberPhase::Zero
                | NumberPhase::Decimal => {
                    // A radix prefix must follow a single unsigned zero.
                    if matches!(self.phase, NumberPhase::Zero)
                        && let Some(radix) = LiteralRadix::prefix(char::from(byte))
                    {
                        self.phase = NumberPhase::Integer(Integer::new(radix.into()));
                        return true;
                    }
                    if self.digits.accept(byte) {
                        self.phase = NumberPhase::Decimal;
                        return true;
                    }
                }
                NumberPhase::Integer(integer) => {
                    if integer.accept(byte, &mut self.words) {
                        return true;
                    }
                }
                NumberPhase::Infinity(rest) => {
                    if let Some((&expected, tail)) = rest.split_first()
                        && byte == expected
                    {
                        *rest = tail;
                        return true;
                    }
                }
                NumberPhase::Trailing(_) => {}
            }
        }
        if !char::from_u32(u32::from(unit))
            .is_some_and(|c| is_white_space(c) || is_line_terminator(c))
        {
            return false;
        }
        if !matches!(self.phase, NumberPhase::Leading | NumberPhase::Trailing(_)) {
            let parsed = self.end();
            if parsed.number().is_nan() {
                return false;
            }
            self.phase = NumberPhase::Trailing(parsed);
        }
        true
    }

    fn end(&mut self) -> Parsed {
        let magnitude = match &self.phase {
            NumberPhase::Leading | NumberPhase::Zero => 0.0,
            NumberPhase::Integer(integer) => {
                return Parsed::Integer(integer.magnitude(&self.words).unwrap_or(f64::NAN));
            }
            NumberPhase::Decimal => self
                .digits
                .magnitude(DecimalMode::Whole)
                .unwrap_or(f64::NAN),
            NumberPhase::Infinity([]) => f64::INFINITY,
            NumberPhase::Infinity(_) | NumberPhase::Signed => f64::NAN,
            NumberPhase::Trailing(number) => return *number,
        };
        Parsed::Decimal(if self.negative && !magnitude.is_nan() {
            -magnitude
        } else {
            magnitude
        })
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
                (digits.bytes.get(..digits.end)?, exponent)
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
    Prefix,
}

/// Signed decimal input split across fuel grants. The caller charges
/// each unit before passing it here. No digit prefix needs to be replayed.
pub struct DecimalToken {
    digits: Decimal,
    negative: Option<bool>,
}

impl DecimalToken {
    pub const fn start() -> Self {
        Self {
            digits: Decimal::new(),
            negative: None,
        }
    }

    pub fn push(&mut self, unit: u16) -> Option<()> {
        let byte = u8::try_from(unit).ok()?;
        if self.negative.is_none() {
            self.negative = Some(byte == b'-');
            if matches!(byte, b'-' | b'+') {
                return Some(());
            }
        }
        self.digits.accept(byte).then_some(())
    }

    pub fn finish(mut self) -> Option<f64> {
        let value = self.digits.magnitude(DecimalMode::Whole)?;
        Some(if self.negative? { -value } else { value })
    }
}

#[derive(Clone, Copy)]
enum Part {
    Integer,
    Fraction,
    ExponentSign,
    Exponent { negative: bool, value: Option<i128> },
}

struct Decimal {
    any_digit: bool,
    part: Part,
    bytes: [u8; SIGNIFICANT],
    end: usize,
    shift: i128,
    sticky: bool,
}

impl Decimal {
    const fn new() -> Self {
        Self {
            any_digit: false,
            part: Part::Integer,
            bytes: [0; SIGNIFICANT],
            end: 0,
            shift: 0,
            sticky: false,
        }
    }

    // Return false without consuming a terminator. A prefix parse can
    // still accept the mantissa when an exponent is incomplete.
    fn accept(&mut self, byte: u8) -> bool {
        match self.part {
            Part::Integer | Part::Fraction => {
                if byte.is_ascii_digit() {
                    self.any_digit = true;
                    self.push(byte, matches!(self.part, Part::Fraction));
                } else if byte == b'.' && matches!(self.part, Part::Integer) {
                    self.part = Part::Fraction;
                } else if matches!(byte, b'e' | b'E') && self.any_digit {
                    self.part = Part::ExponentSign;
                } else {
                    return false;
                }
            }
            Part::ExponentSign if matches!(byte, b'+' | b'-') => {
                self.part = Part::Exponent {
                    negative: byte == b'-',
                    value: None,
                };
            }
            Part::ExponentSign | Part::Exponent { .. } => {
                if !byte.is_ascii_digit() {
                    return false;
                }
                let (negative, prior) = if let Part::Exponent { negative, value } = self.part {
                    (negative, value.unwrap_or(0))
                } else {
                    (false, 0)
                };
                // Even a saturated exponent dominates any possible decimal shift.
                let digit = i128::from(byte.saturating_sub(b'0'));
                self.part = Part::Exponent {
                    negative,
                    value: Some(prior.saturating_mul(10).saturating_add(digit)),
                };
            }
        }
        true
    }

    fn magnitude(&mut self, mode: DecimalMode) -> Option<f64> {
        if !self.any_digit {
            return None;
        }
        let power = match self.part {
            Part::Integer | Part::Fraction => 0,
            Part::Exponent {
                negative,
                value: Some(n),
            } => {
                if negative {
                    n.saturating_neg()
                } else {
                    n
                }
            }
            Part::ExponentSign | Part::Exponent { value: None, .. } => {
                if !matches!(mode, DecimalMode::Prefix) {
                    return None;
                }
                0
            }
        };
        self.finish(power)
    }

    fn push(&mut self, byte: u8, fraction: bool) {
        if self.end == 0 && byte == b'0' {
            if fraction {
                self.shift = self.shift.saturating_sub(1);
            }
            return;
        }
        if !fraction {
            self.shift = self.shift.saturating_add(1);
        }
        if let Some(slot) = self.bytes.get_mut(self.end) {
            *slot = byte;
            self.end = self.end.saturating_add(1);
        } else if byte != b'0' {
            self.sticky = true;
        }
    }

    fn finish(&mut self, exponent: i128) -> Option<f64> {
        let exponent = self.shift.saturating_add(exponent);
        self.shift = exponent;
        if self.end == 0 || exponent < -323 {
            return Some(0.0);
        }
        if exponent > 309 {
            return Some(f64::INFINITY);
        }
        let digits = self.bytes.get(..self.end)?;
        let power = i32::try_from(exponent)
            .ok()?
            .checked_sub(i32::try_from(self.end).ok()?)?;
        round_decimal(digits, power, self.sticky)
    }
}

/// Round the retained coefficient times 10^power. The decimal tail
/// cannot cross a midpoint because we retained SIGNIFICANT digits.
fn round_decimal(digits: &[u8], power: i32, mut sticky: bool) -> Option<f64> {
    // A single binary64 operation rounds correctly when both operands are exact.
    if digits.len() <= 19 {
        let (value, order) = Magnitude::from_words(&[coefficient(digits)?]).integer();
        if power == 0 {
            return Some(value);
        }
        if order.is_eq()
            && let Some(&scale) = EXACT_POWERS.get(usize::try_from(power.unsigned_abs()).ok()?)
        {
            return Some(if power < 0 {
                value / scale
            } else {
                value * scale
            });
        }
    }

    // Count half-subnormal units (2^-1075) before dividing so all
    // rounding boundaries stay integral. 10^768 * 2^1075 < 2^(57*64).
    // Positive powers never extend the coefficient past 309 digits.
    // The initial shift is 16 whole words followed by 51 more bits.
    let mut words = [0; 57];
    let high = words.get_mut(16..)?;
    for chunk in digits.chunks(19) {
        let scale = 10_u64.checked_pow(u32::try_from(chunk.len()).ok()?)?;
        multiply_add(high, scale, coefficient(chunk)?)?;
    }
    multiply_add(high, 1 << 51, 0)?;
    let mut remaining = power.unsigned_abs();
    while remaining != 0 {
        let places = remaining.min(19);
        let scale = 10_u64.checked_pow(places)?;
        if power < 0 {
            // Successive floor divisions give the same integer quotient
            // as one division by their product. Keep every lost remainder.
            sticky |= divide(&mut words, scale)? != 0;
        } else {
            multiply_add(&mut words, scale, 0)?;
        }
        remaining = remaining.checked_sub(places)?;
    }
    Some(Magnitude::from_words(&words).half_subnormal_units(sticky))
}

fn coefficient(digits: &[u8]) -> Option<u64> {
    let mut value = 0_u64;
    for digit in digits {
        value = value
            .checked_mul(10)?
            .checked_add(u64::from(digit.checked_sub(b'0')?))?;
    }
    Some(value)
}

fn multiply_add(words: &mut [u64], scale: u64, mut carry: u64) -> Option<()> {
    for word in words {
        (*word, carry) = word.carrying_mul(scale, carry);
    }
    (carry == 0).then_some(())
}

fn divide(words: &mut [u64], divisor: u64) -> Option<u64> {
    let mut remainder = 0_u128;
    for word in words.iter_mut().rev().skip_while(|word| **word == 0) {
        let n = (remainder << 64) | u128::from(*word);
        *word = u64::try_from(n.checked_div(u128::from(divisor))?).ok()?;
        remainder = n.checked_rem(u128::from(divisor))?;
    }
    u64::try_from(remainder).ok()
}

/// Parse a complete signed decimal without whitespace, separators or Infinity.
/// Callers such as JSON must also apply their own lexical restrictions.
pub fn decimal<T, E>(
    input: &[T],
    mut charge: impl FnMut() -> Result<(), E>,
) -> Result<Option<f64>, E>
where
    T: Copy + Into<u16>,
{
    let mut token = DecimalToken::start();
    for &unit in input {
        charge()?;
        if token.push(unit.into()).is_none() {
            return Ok(None);
        }
    }
    Ok(token.finish())
}

/// Convert a lexically valid, unsigned Number literal. Remove any radix
/// prefix first. The lexer determines the radix (including legacy octal)
/// and checks separator placement. This conversion ignores underscores.
pub fn literal<T, E>(
    input: &[T],
    radix: LiteralRadix,
    charge: impl FnMut() -> Result<(), E>,
) -> Result<Option<f64>, E>
where
    T: Copy + Into<u16>,
{
    let mut cursor = Cursor::new(input, true, charge)?;
    let value = match radix {
        LiteralRadix::Decimal => cursor.decimal(DecimalMode::Whole, &mut Decimal::new())?,
        LiteralRadix::Binary | LiteralRadix::Octal | LiteralRadix::Hexadecimal => {
            cursor.integer(radix.into(), &mut [0; 16])?
        }
    };
    if cursor.current.is_some() {
        return Ok(None);
    }
    Ok(value)
}

/// ECMA-262 `StringToNumber`. Nondecimal prefixes are exclusively unsigned.
pub fn string_to_number<E>(input: &[u16], charge: impl FnMut() -> Result<(), E>) -> Result<f64, E> {
    Ok(StringNumber::start().read(input, charge)?.number())
}

/// ECMA-402 `ToIntlMathematicalValue` for a string. Write up to 768
/// significant digits, limited by the output capacity. Empty storage for
/// a finite nonzero value yields `None`. Invalid input denotes NaN.
pub fn intl<'a, E>(
    input: &[u16],
    output: &'a mut [u8],
    charge: impl FnMut() -> Result<(), E>,
) -> Result<Option<Intl<'a>>, E> {
    let mut token = StringNumber::start();
    let parsed = token.read(input, charge)?;
    Ok(parsed.intl(&mut token.digits, &mut token.words, output))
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
    let base = if radix == 0 {
        None
    } else if let Some(base) = Radix::new(i64::from(radix)) {
        Some(base)
    } else {
        return Ok(f64::NAN);
    };
    parse_int_prefix(input, base, charge)
}

/// Scan with an admitted base. An absent base allows a hexadecimal prefix
/// and otherwise selects decimal.
pub fn parse_int_prefix<E>(
    input: &[u16],
    mut radix: Option<Radix>,
    charge: impl FnMut() -> Result<(), E>,
) -> Result<f64, E> {
    let mut cursor = Cursor::new(input, false, charge)?;
    cursor.trim()?;
    let negative = cursor.negative()?;
    let mut leading_zero = false;
    if matches!(radix, None | Some(Radix::HEXADECIMAL)) && cursor.byte() == Some(b'0') {
        cursor.advance()?;
        if matches!(cursor.byte(), Some(b'x' | b'X')) {
            radix = Some(Radix::HEXADECIMAL);
            cursor.advance()?;
        } else {
            leading_zero = true;
        }
    }
    let radix = radix.unwrap_or(Radix::DECIMAL);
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
        let remainder = divide(words, 10)?;
        start = start.checked_sub(1)?;
        *scratch.get_mut(start)? = b'0'.checked_add(u8::try_from(remainder).ok()?)?;
    }
    scratch.get(start..)
}
