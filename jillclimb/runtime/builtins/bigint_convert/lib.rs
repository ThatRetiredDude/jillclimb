//! ECMAScript `BigInt` conversions. Only the returned prefix of an output buffer
//! is a result. On failure callers must discard the uncommitted output.
#![no_std]

use core::cmp::Ordering;
use core::fmt;
use core::mem;

use jillclimb_bigint::{BigInt, Error, Work};
use jillclimb_binary_round::Magnitude;
use jillclimb_character::{LiteralRadix, is_line_terminator, is_white_space};

pub use jillclimb_character::Radix;

const SIGN: u64 = 1 << 63;
const FRACTION_BITS: u16 = 52;
const LIMB_BITS: u16 = 32;
const HIDDEN_BIT: u64 = 1 << FRACTION_BITS;
const FRACTION: u64 = HIDDEN_BIT - 1;
const BIAS: u16 = 1023;
const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";

/// An exact `NumberToBigInt` plan. Both zeros have zero significant
/// bits. All other magnitudes have at most 53 consecutive significant
/// bits; keep lower zero limbs implicit until storage is admitted.
#[derive(Clone, Copy)]
pub struct Integral {
    significant: u64,
    exponent: u16,
    negative: bool,
}

impl Integral {
    /// Nonfinite and fractional Numbers cause a guest `RangeError`.
    pub fn new(number: f64) -> Option<Self> {
        let bits = number.to_bits() & !SIGN;
        if bits == 0 {
            return Some(Self {
                significant: 0,
                exponent: 0,
                negative: false,
            });
        }
        if !number.is_finite() {
            return None;
        }
        let biased = u16::try_from(bits >> FRACTION_BITS).ok()?;
        let exponent = biased.checked_sub(BIAS)?;
        let significand = HIDDEN_BIT | (bits & FRACTION);
        let fractional = FRACTION_BITS.saturating_sub(exponent);
        if significand.trailing_zeros() < u32::from(fractional) {
            return None;
        }
        Some(Self {
            significant: significand.checked_shr(u32::from(fractional))?,
            exponent,
            negative: number.is_sign_negative(),
        })
    }

    /// The exponent is the highest set bit, at most 1023.
    pub fn capacity(self) -> usize {
        if self.significant == 0 {
            return 0;
        }
        usize::from(self.exponent >> LIMB_BITS.ilog2()).saturating_add(1)
    }

    /// Fill only the planned prefix. Interruptions leave the plan reusable.
    pub fn write<'a, E>(
        self,
        output: &'a mut [u32],
        tick: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<BigInt<'a>, Error<E>> {
        tick().map_err(Error::Interrupted)?;
        let words = output.get_mut(..self.capacity()).ok_or(Error::Capacity)?;
        let shift = self.exponent.saturating_sub(FRACTION_BITS);
        let zeros = usize::from(shift >> LIMB_BITS.ilog2());
        let mut significant = u128::from(self.significant) << (shift & (LIMB_BITS - 1));
        for (index, word) in words.iter_mut().enumerate() {
            tick().map_err(Error::Interrupted)?;
            if index < zeros {
                *word = 0;
            } else {
                *word = u32::try_from(significant & u128::from(u32::MAX))
                    .map_err(|_| Error::SizeOverflow)?;
                significant >>= LIMB_BITS;
            }
        }
        BigInt::finish(self.negative, words, tick)
    }
}

/// Sign and radix of a nonempty string integer. Only decimal digits
/// are permitted after a sign. Whitespace-only strings represent zero.
struct StringDigits<'a> {
    negative: bool,
    radix: LiteralRadix,
    body: &'a [u16],
}

impl<'a> StringDigits<'a> {
    fn new<E>(
        mut input: &'a [u16],
        tick: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Option<Self>, ParseError<E>> {
        tick().map_err(ParseError::Interrupted)?;
        while let Some(rest) = trim_unit(input) {
            tick().map_err(ParseError::Interrupted)?;
            input = rest;
        }
        Self::trimmed(input)
    }

    fn trimmed<E>(input: &'a [u16]) -> Result<Option<Self>, ParseError<E>> {
        let Some((&first, rest)) = input.split_first() else {
            return Ok(None);
        };
        let negative = first == u16::from(b'-');
        let (radix, body) = if negative || first == u16::from(b'+') {
            (LiteralRadix::Decimal, rest)
        } else {
            unprefixed(input)
        };
        if body.is_empty() {
            return Err(ParseError::InvalidSyntax);
        }
        Ok(Some(Self {
            negative,
            radix,
            body,
        }))
    }
}

/// A fixed-width `StringToBigInt` conversion needs no limb storage.
/// Only malformed input and the caller's meter can fail.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ParseError<E> {
    InvalidSyntax,
    Interrupted(E),
}

impl<E> fmt::Debug for ParseError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSyntax => f.write_str("InvalidSyntax"),
            Self::Interrupted(_) => f.write_str("Interrupted(..)"),
        }
    }
}

impl<E> fmt::Display for ParseError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let error = match self {
            Self::InvalidSyntax => Error::InvalidSyntax,
            Self::Interrupted(cause) => Error::Interrupted(cause),
        };
        error.fmt(f)
    }
}

impl<E: core::error::Error + 'static> core::error::Error for ParseError<E> {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::InvalidSyntax => None,
            Self::Interrupted(cause) => Some(cause),
        }
    }
}

impl<E> From<ParseError<E>> for Error<E> {
    fn from(error: ParseError<E>) -> Self {
        match error {
            ParseError::InvalidSyntax => Self::InvalidSyntax,
            ParseError::Interrupted(cause) => Self::Interrupted(cause),
        }
    }
}

/// Accumulate digits in the caller's native magnitude or bytecode pool.
trait Limb: Copy {
    fn read(self) -> u32;
    fn encode(word: u32) -> Self;
}

impl Limb for u32 {
    fn read(self) -> u32 {
        self
    }

    fn encode(word: u32) -> Self {
        word
    }
}

impl Limb for [u8; 4] {
    fn read(self) -> u32 {
        u32::from_le_bytes(self)
    }

    fn encode(word: u32) -> Self {
        word.to_le_bytes()
    }
}

/// Formatting a validated integer in an admitted base can fail only
/// through work interruption or the bounds of the destination.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FormatError<E> {
    Interrupted(E),
    Capacity,
    SizeOverflow,
}

impl<E> fmt::Debug for FormatError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Interrupted(_) => f.write_str("Interrupted(..)"),
            Self::Capacity => f.write_str("Capacity"),
            Self::SizeOverflow => f.write_str("SizeOverflow"),
        }
    }
}

impl<E> fmt::Display for FormatError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let error = match self {
            Self::Interrupted(cause) => Error::Interrupted(cause),
            Self::Capacity => Error::Capacity,
            Self::SizeOverflow => Error::SizeOverflow,
        };
        error.fmt(f)
    }
}

impl<E: core::error::Error + 'static> core::error::Error for FormatError<E> {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Interrupted(cause) => Some(cause),
            Self::Capacity | Self::SizeOverflow => None,
        }
    }
}

/// Explicit conversion by the Number function rounds once, ties to even.
/// Only the caller's work meter can fail.
pub fn to_number<E>(value: BigInt<'_>, tick: &mut impl FnMut() -> Result<(), E>) -> Result<f64, E> {
    Ok(nearest(value, tick)?.0)
}

/// Mathematical ordering of a `BigInt` and a Number for relational and loose
/// equality operators. NaN is unordered. Rounding is monotone, so only a
/// rounded tie needs the direction of the rounding error to disambiguate it.
pub fn compare_number<E>(
    value: BigInt<'_>,
    number: f64,
    tick: &mut impl FnMut() -> Result<(), E>,
) -> Result<Option<Ordering>, E> {
    let (rounded, exact_order) = nearest(value, tick)?;
    Ok(match rounded.partial_cmp(&number) {
        Some(Ordering::Equal) => Some(exact_order),
        order => order,
    })
}

/// Return the nearest Number and the order of the exact value relative to it.
fn nearest<E>(
    value: BigInt<'_>,
    tick: &mut impl FnMut() -> Result<(), E>,
) -> Result<(f64, Ordering), E> {
    tick()?;
    let limbs = value.limbs();
    if limbs.is_empty() {
        return Ok((0.0, Ordering::Equal));
    }
    if limbs.len() > 32 {
        return Ok(if value.negative() {
            (f64::NEG_INFINITY, Ordering::Greater)
        } else {
            (f64::INFINITY, Ordering::Less)
        });
    }
    let mut magnitude = Magnitude::default();
    for word in limbs.iter().rev() {
        tick()?;
        magnitude.push_limb(*word);
    }
    let (rounded, order) = magnitude.integer();
    Ok(if value.negative() {
        (-rounded, order.reverse())
    } else {
        (rounded, order)
    })
}

/// Sufficient limb count for a string or literal. A hexadecimal digit
/// contributes four bits, the maximum of the input radices.
pub const fn parse_capacity(input_len: usize) -> usize {
    input_len.div_ceil(8)
}

/// `StringToBigInt` on UTF-16. `InvalidSyntax` means unordered for
/// relations, unequal for loose equality, and `SyntaxError` in `ToBigInt`.
pub async fn parse<'a, E>(
    mut input: &[u16],
    output: &'a mut [u32],
    tick: &mut impl Work<E>,
) -> Result<BigInt<'a>, Error<E>> {
    tick.step().await.map_err(Error::Interrupted)?;
    while let Some(rest) = trim_unit(input) {
        tick.step().await.map_err(Error::Interrupted)?;
        input = rest;
    }
    let Some(StringDigits {
        negative,
        radix,
        body,
    }) = StringDigits::trimmed(input)?
    else {
        return Ok(BigInt::ZERO);
    };
    let mut len = 0;
    for &unit in body {
        tick.step().await.map_err(Error::Interrupted)?;
        let mut carry = digit(unit, radix).ok_or(Error::InvalidSyntax)?;
        let (words, spare) = output.split_at_mut_checked(len).ok_or(Error::Capacity)?;
        for word in words {
            tick.step().await.map_err(Error::Interrupted)?;
            carry = accumulate(word, radix, carry);
        }
        len = extend(spare, carry, len)?;
    }
    BigInt::normalize(negative, output.get(..len).ok_or(Error::Capacity)?, tick).await
}

/// `StringToBigInt` followed by reduction modulo 2⁶⁴, without storage.
/// Reduction commutes with each radix multiply and addition. Scan even
/// digits that cannot affect the low bits so invalid text still rejects.
pub fn parse_u64<E>(
    input: &[u16],
    tick: &mut impl FnMut() -> Result<(), E>,
) -> Result<u64, ParseError<E>> {
    let Some(StringDigits {
        negative,
        radix,
        body,
    }) = StringDigits::new(input, tick)?
    else {
        return Ok(0);
    };
    let mut result = 0_u64;
    for &unit in body {
        tick().map_err(ParseError::Interrupted)?;
        let next = digit(unit, radix).ok_or(ParseError::InvalidSyntax)?;
        result = result
            .wrapping_mul(u64::from(radix.base()))
            .wrapping_add(u64::from(next));
    }
    Ok(if negative {
        result.wrapping_neg()
    } else {
        result
    })
}

/// Parse the exact integer without storage. An out-of-range value
/// returns `None` only after checking all remaining digits for syntax.
pub fn parse_i128<E>(
    input: &[u16],
    tick: &mut impl FnMut() -> Result<(), E>,
) -> Result<Option<i128>, ParseError<E>> {
    let Some(digits) = StringDigits::new(input, tick)? else {
        return Ok(Some(0));
    };
    let mut result = Some(0i128);
    for &unit in digits.body {
        tick().map_err(ParseError::Interrupted)?;
        let n = i128::from(digit(unit, digits.radix).ok_or(ParseError::InvalidSyntax)?);
        if let Some(previous) = result {
            // Accumulate signed prefixes so the minimum also fits.
            let Some(prefix) = previous.checked_mul(i128::from(digits.radix.base())) else {
                result = None;
                continue;
            };
            result = if digits.negative {
                prefix.checked_sub(n)
            } else {
                prefix.checked_add(n)
            };
        }
    }
    Ok(result)
}

/// Convert a complete numeric token, including its trailing `n`. The sign
/// in source is a separate unary operator.
pub fn literal<'a, T, E>(
    input: &[T],
    output: &'a mut [u32],
    tick: &mut impl FnMut() -> Result<(), E>,
) -> Result<BigInt<'a>, Error<E>>
where
    T: Copy + Into<u16>,
{
    let len = literal_digits(input, output, tick)?;
    BigInt::finish(false, output.get(..len).ok_or(Error::Capacity)?, tick)
}

/// Encode a source token directly in the bytecode pool. The output must
/// contain whole four-byte little-endian limbs. Return the canonical limb
/// count, leaving any padding initialized by the builder untouched.
pub fn encode_literal<E>(
    input: &[u8],
    output: &mut [u8],
    tick: &mut impl FnMut() -> Result<(), E>,
) -> Result<usize, Error<E>> {
    let (words, tail) = output.as_chunks_mut::<4>();
    if !tail.is_empty() {
        return Err(Error::Capacity);
    }
    literal_digits(input, words, tick)
}

fn literal_digits<T, W, E>(
    input: &[T],
    output: &mut [W],
    tick: &mut impl FnMut() -> Result<(), E>,
) -> Result<usize, Error<E>>
where
    T: Copy + Into<u16>,
    W: Limb,
{
    tick().map_err(Error::Interrupted)?;
    let (&suffix, input) = input.split_last().ok_or(Error::InvalidSyntax)?;
    if suffix.into() != u16::from(b'n') {
        return Err(Error::InvalidSyntax);
    }
    let (radix, body) = unprefixed(input);
    if radix == LiteralRadix::Decimal
        && body.len() > 1
        && body.first().is_some_and(|&c| c.into() == u16::from(b'0'))
    {
        return Err(Error::InvalidSyntax);
    }
    digits(body, radix, output, tick)
}

fn trim_unit(input: &[u16]) -> Option<&[u16]> {
    let (&first, rest) = input.split_first()?;
    if space(first) {
        return Some(rest);
    }
    let (&last, rest) = input.split_last()?;
    space(last).then_some(rest)
}

fn space(unit: u16) -> bool {
    char::from_u32(u32::from(unit)).is_some_and(|c| is_white_space(c) || is_line_terminator(c))
}

fn unprefixed<T>(input: &[T]) -> (LiteralRadix, &[T])
where
    T: Copy + Into<u16>,
{
    if let [zero, prefix, rest @ ..] = input
        && (*zero).into() == u16::from(b'0')
        && let Some(letter) = char::from_u32(u32::from((*prefix).into()))
        && let Some(radix) = LiteralRadix::prefix(letter)
    {
        return (radix, rest);
    }
    (LiteralRadix::Decimal, input)
}

fn digit(unit: u16, radix: LiteralRadix) -> Option<u32> {
    radix.digit(char::from_u32(u32::from(unit))?)
}

fn digits<T, W, E>(
    input: &[T],
    radix: LiteralRadix,
    output: &mut [W],
    tick: &mut impl FnMut() -> Result<(), E>,
) -> Result<usize, Error<E>>
where
    T: Copy + Into<u16>,
    W: Limb,
{
    let mut len = 0;
    let mut needs_digit = true;
    for &unit in input {
        tick().map_err(Error::Interrupted)?;
        let unit = unit.into();
        if unit == u16::from(b'_') && !needs_digit {
            needs_digit = true;
            continue;
        }
        needs_digit = false;
        let mut carry = digit(unit, radix).ok_or(Error::InvalidSyntax)?;
        let (words, spare) = output.split_at_mut_checked(len).ok_or(Error::Capacity)?;
        for word in words {
            tick().map_err(Error::Interrupted)?;
            carry = accumulate(word, radix, carry);
        }
        len = extend(spare, carry, len)?;
    }
    if needs_digit {
        return Err(Error::InvalidSyntax);
    }
    Ok(len)
}

fn accumulate<W>(word: &mut W, radix: LiteralRadix, carry: u32) -> u32
where
    W: Limb,
{
    let (digit, next) = word.read().carrying_mul(u32::from(radix.base()), carry);
    *word = W::encode(digit);
    next
}

fn extend<W, E>(spare: &mut [W], carry: u32, len: usize) -> Result<usize, Error<E>>
where
    W: Limb,
{
    if carry == 0 {
        return Ok(len);
    }
    *spare.first_mut().ok_or(Error::Capacity)? = W::encode(carry);
    len.checked_add(1).ok_or(Error::SizeOverflow)
}

/// Sufficient UTF-16 units for `BigInt::toString`, including the sign.
/// Returns None if the bound exceeds the address space.
pub fn format_capacity(value: BigInt<'_>, radix: Radix) -> Option<usize> {
    let width = usize::try_from(radix.divisor().ilog2().max(1)).ok()?;
    let digits = value.bit_length()?.div_ceil(width).max(1);
    digits.checked_add(usize::from(value.negative()))
}

/// Write lowercase digits and an optional minus sign. Accumulate the
/// magnitude directly in the reserved output, least significant digit first.
pub fn format<'a, E>(
    value: BigInt<'_>,
    radix: Radix,
    output: &'a mut [u16],
    tick: &mut impl FnMut() -> Result<(), E>,
) -> Result<&'a [u16], FormatError<E>> {
    tick().map_err(FormatError::Interrupted)?;
    *output.first_mut().ok_or(FormatError::Capacity)? = 0;
    let mut len = 1;
    let radix = core::num::NonZeroU64::from(radix.divisor());
    for &word in value.limbs().iter().rev() {
        // Multiply the accumulated magnitude by 2^32 and add the limb.
        // Each digit stays below radix and the carry stays below 2^32.
        let mut carry = u64::from(word);
        let mut index = 0_usize;
        while index < len || carry != 0 {
            tick().map_err(FormatError::Interrupted)?;
            let digit = output.get_mut(index).ok_or(FormatError::Capacity)?;
            let high = if index < len { u64::from(*digit) } else { 0 };
            let n = (high << 32) | carry;
            carry = n / radix;
            let remainder = n % radix;
            *digit = u16::try_from(remainder).map_err(|_| FormatError::SizeOverflow)?;
            index = index.checked_add(1).ok_or(FormatError::SizeOverflow)?;
        }
        len = index;
    }
    for digit in output.get_mut(..len).ok_or(FormatError::Capacity)? {
        tick().map_err(FormatError::Interrupted)?;
        let code = DIGITS
            .get(usize::from(*digit))
            .ok_or(FormatError::SizeOverflow)?;
        *digit = u16::from(*code);
    }
    if value.negative() {
        *output.get_mut(len).ok_or(FormatError::Capacity)? = u16::from(b'-');
        len = len.checked_add(1).ok_or(FormatError::SizeOverflow)?;
    }
    let result = output.get_mut(..len).ok_or(FormatError::Capacity)?;
    let (front, back) = result
        .split_at_mut_checked(len >> 1)
        .ok_or(FormatError::Capacity)?;
    for (a, b) in front.iter_mut().zip(back.iter_mut().rev()) {
        tick().map_err(FormatError::Interrupted)?;
        mem::swap(a, b);
    }
    Ok(result)
}
