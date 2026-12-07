//! Signed arbitrary-precision ECMAScript integers over host-provided storage.
#![no_std]

use core::cmp::Ordering;
use core::convert::Infallible;
use core::fmt;

/// A borrowed sign and little-endian magnitude in base 2³².
///
/// Zero has no limbs and is never negative. The last limb of every
/// nonzero integer is nonzero, so validation takes constant time.
#[derive(Clone, Copy, Debug)]
pub struct BigInt<'a> {
    negative: bool,
    limbs: &'a [u32],
}

impl<'a> BigInt<'a> {
    pub const ZERO: Self = Self {
        negative: false,
        limbs: &[],
    };
    pub const ONE: Self = Self {
        negative: false,
        limbs: &[1],
    };
    pub const NEG_ONE: Self = Self {
        negative: true,
        limbs: &[1],
    };

    pub const fn new(negative: bool, limbs: &'a [u32]) -> Option<Self> {
        match limbs.last() {
            Some(0) => None,
            None if negative => None,
            Some(_) | None => Some(Self { negative, limbs }),
        }
    }

    /// Borrow the canonical signed magnitude of a bounded integer.
    pub fn from_i128(number: i128, words: &'a mut [u32; 4]) -> Self {
        let bytes = number.unsigned_abs().to_le_bytes();
        for (word, chunk) in words.iter_mut().zip(bytes.as_chunks::<4>().0) {
            *word = u32::from_le_bytes(*chunk);
        }
        let mut limbs = words.as_slice();
        while let Some((0, tail)) = limbs.split_last() {
            limbs = tail;
        }
        Self {
            negative: number < 0,
            limbs,
        }
    }

    /// Return the exact value when it fits in a signed 128-bit integer.
    pub fn as_i128(self) -> Option<i128> {
        if self.limbs.len() > 4 {
            return None;
        }
        let mut result = 0i128;
        for &word in self.limbs.iter().rev() {
            let prefix = result.checked_mul(1 << 32)?;
            let digit = i128::from(word);
            result = if self.negative {
                prefix.checked_sub(digit)?
            } else {
                prefix.checked_add(digit)?
            };
        }
        Some(result)
    }

    /// Canonicalize the initialized portion of a calculation's output.
    pub fn finish<E>(
        negative: bool,
        mut limbs: &'a [u32],
        tick: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Self, Error<E>> {
        while let Some((0, tail)) = limbs.split_last() {
            tick().map_err(Error::Interrupted)?;
            limbs = tail;
        }
        Ok(Self {
            negative: negative && !limbs.is_empty(),
            limbs,
        })
    }

    pub const fn negative(self) -> bool {
        self.negative
    }

    pub const fn limbs(self) -> &'a [u32] {
        self.limbs
    }

    /// Number of significant bits of the magnitude.
    pub fn bit_length(self) -> Option<usize> {
        let Some((high, lower)) = self.limbs.split_last() else {
            return Some(0);
        };
        let leading = usize::try_from(high.leading_zeros()).ok()?;
        lower
            .len()
            .checked_mul(32)?
            .checked_add(32_usize.checked_sub(leading)?)
    }

    pub const fn negated(self) -> Self {
        Self {
            negative: !self.negative && !self.limbs.is_empty(),
            ..self
        }
    }

    /// Compare borrowed canonical values. Only the caller's work meter can fail.
    pub fn compare<E>(
        self,
        other: Self,
        tick: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Ordering, E> {
        tick()?;
        if self.negative != other.negative {
            return Ok(other.negative.cmp(&self.negative));
        }
        let order = compare(self.limbs, other.limbs, tick)?;
        Ok(if self.negative {
            order.reverse()
        } else {
            order
        })
    }

    /// Copy into the initialized prefix of a reservation.
    pub fn copy_into<'b, E>(
        self,
        buffer: &'b mut [u32],
        tick: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<BigInt<'b>, Error<E>> {
        tick().map_err(Error::Interrupted)?;
        let limbs = buffer.get_mut(..self.limbs.len()).ok_or(Error::Capacity)?;
        for (dest, src) in limbs.iter_mut().zip(self.limbs) {
            tick().map_err(Error::Interrupted)?;
            *dest = *src;
        }
        Ok(BigInt {
            negative: self.negative,
            limbs,
        })
    }

    fn limb(self, index: usize) -> u32 {
        self.limbs.get(index).copied().unwrap_or(0)
    }
}

/// Arithmetic on `BigInt` values. Division truncates toward zero and the remainder
/// has the sign of the dividend.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Arithmetic {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
}

impl Arithmetic {
    /// Number of u32 limbs required for both output and temporary storage.
    pub fn capacity(self, left: BigInt<'_>, right: BigInt<'_>) -> Result<usize, Error> {
        self.required(left, right)
    }

    /// Initialize a result at the start of `buffer`. The host must discard
    /// the buffer on error and commit only the returned prefix on success.
    pub fn apply<'a, E>(
        self,
        left: BigInt<'_>,
        right: BigInt<'_>,
        buffer: &'a mut [u32],
        tick: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<BigInt<'a>, Error<E>> {
        tick().map_err(Error::Interrupted)?;
        let size = self.required(left, right)?;
        let buffer = buffer.get_mut(..size).ok_or(Error::Capacity)?;
        match self {
            Self::Add => add(left, right, buffer, tick),
            Self::Subtract => add(left, right.negated(), buffer, tick),
            Self::Multiply => multiply(left, right, buffer, tick),
            Self::Divide | Self::Remainder => {
                divide(left, right, self == Self::Divide, buffer, tick)
            }
        }
    }

    fn required<E>(self, left: BigInt<'_>, right: BigInt<'_>) -> Result<usize, Error<E>> {
        let lhs = left.limbs.len();
        let rhs = right.limbs.len();
        match self {
            Self::Add | Self::Subtract => {
                let same_sign = left.negative == right.negative;
                let grow = lhs > 0 && rhs > 0 && same_sign == (self == Self::Add);
                lhs.max(rhs)
                    .checked_add(usize::from(grow))
                    .ok_or(Error::SizeOverflow)
            }
            Self::Multiply if lhs == 0 || rhs == 0 => Ok(0),
            Self::Divide | Self::Remainder if rhs == 0 => Err(Error::ZeroDivisor),
            Self::Divide if lhs < rhs => Ok(0),
            Self::Remainder => Ok(lhs.min(rhs)),
            Self::Multiply | Self::Divide => lhs.checked_add(rhs).ok_or(Error::SizeOverflow),
        }
    }
}

/// A planned, nonnegative integer power. The exponent need only fit a
/// machine word when the magnitude of the base is greater than one.
pub struct Power<'a> {
    base: BigInt<'a>,
    exponent: usize,
    capacity: usize,
    minimum: usize,
}

impl<'a> Power<'a> {
    pub fn new(base: BigInt<'a>, exponent: BigInt<'_>) -> Result<Self, Error> {
        if exponent.negative {
            return Err(Error::NegativeExponent);
        }
        let Some(&low) = exponent.limbs.first() else {
            return Ok(Self::copy(BigInt::ONE));
        };
        if base.limbs.is_empty() || exponent.limbs == [1] {
            return Ok(Self::copy(base));
        }
        if base.limbs == [1] {
            return Ok(Self::copy(if low & 1 != 0 { base } else { BigInt::ONE }));
        }

        let magnitude = match exponent.limbs {
            [low] => u64::from(*low),
            [low, high] => u64::from(*low) | (u64::from(*high) << 32),
            _ => return Err(Error::SizeOverflow),
        };
        let exponent = usize::try_from(magnitude).map_err(|_| Error::SizeOverflow)?;
        let bits = base.bit_length().ok_or(Error::SizeOverflow)?;
        // A k-bit base lies between 2^(k-1) inclusive and 2^k exclusive.
        // All intermediate powers are smaller than or equal to the result.
        let upper = bits.checked_mul(exponent).ok_or(Error::SizeOverflow)?;
        let lower = upper
            .checked_sub(exponent)
            .and_then(|n| n.checked_add(1))
            .ok_or(Error::SizeOverflow)?;
        // Rounding the two operand lengths up independently can require
        // one additional word in a product before it is canonicalized.
        let window = upper
            .div_ceil(32)
            .checked_add(1)
            .ok_or(Error::SizeOverflow)?;
        let capacity = window.checked_mul(2).ok_or(Error::SizeOverflow)?;
        Ok(Self {
            base,
            exponent,
            capacity,
            minimum: lower.div_ceil(32),
        })
    }

    const fn copy(value: BigInt<'a>) -> Self {
        Self {
            base: value,
            exponent: 1,
            capacity: value.limbs.len(),
            minimum: value.limbs.len(),
        }
    }

    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Lower bound on significant result limbs for representation preflight.
    pub const fn minimum(&self) -> usize {
        self.minimum
    }

    pub fn apply<'b, E>(
        &self,
        buffer: &'b mut [u32],
        tick: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<BigInt<'b>, Error<E>> {
        tick().map_err(Error::Interrupted)?;
        let buffer = buffer.get_mut(..self.capacity).ok_or(Error::Capacity)?;
        if self.exponent == 1 {
            return self.base.copy_into(buffer, tick);
        }
        let (result, scratch) = buffer
            .split_at_mut_checked(self.capacity >> 1)
            .ok_or(Error::Capacity)?;
        let mut len = self.base.copy_into(result, tick)?.limbs.len();
        // Start with the leading 1 and consume each remaining exponent
        // bit by squaring, then multiplying by the base if the bit is set.
        let top = self.exponent.checked_ilog2().ok_or(Error::SizeOverflow)?;
        for bit in (0..top).rev() {
            let current = BigInt {
                negative: false,
                limbs: result.get(..len).ok_or(Error::Capacity)?,
            };
            let square = Arithmetic::Multiply.apply(current, current, scratch, tick)?;
            let next = if self.exponent.unbounded_shr(bit) & 1 != 0 {
                Arithmetic::Multiply.apply(square, self.base, result, tick)?
            } else {
                square.copy_into(result, tick)?
            };
            len = next.limbs.len();
        }
        Ok(BigInt {
            negative: self.base.negative && self.exponent & 1 != 0,
            limbs: result.get(..len).ok_or(Error::Capacity)?,
        })
    }
}

/// Capacity, size overflow and interruption are terminal. Only the
/// remaining variants can represent guest errors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error<E = Infallible> {
    Interrupted(E),
    Capacity,
    SizeOverflow,
    ZeroDivisor,
    NegativeExponent,
    InvalidRadix,
    InvalidSyntax,
    NonIntegral,
}

impl<E> fmt::Display for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Interrupted(_) => f.write_str("BigInt operation interrupted"),
            Self::Capacity => f.write_str("insufficient BigInt storage"),
            Self::SizeOverflow => f.write_str("BigInt size exceeds the representation"),
            Self::ZeroDivisor => f.write_str("BigInt division by zero"),
            Self::NegativeExponent => f.write_str("negative BigInt exponent"),
            Self::InvalidRadix => f.write_str("BigInt radix outside 2 through 36"),
            Self::InvalidSyntax => f.write_str("invalid BigInt syntax"),
            Self::NonIntegral => f.write_str("cannot convert non-integral Number to BigInt"),
        }
    }
}

impl<E: core::error::Error + 'static> core::error::Error for Error<E> {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Interrupted(error) => Some(error),
            Self::Capacity
            | Self::SizeOverflow
            | Self::ZeroDivisor
            | Self::NegativeExponent
            | Self::InvalidRadix
            | Self::InvalidSyntax
            | Self::NonIntegral => None,
        }
    }
}

fn add<'a, 'b, E>(
    mut left: BigInt<'b>,
    mut right: BigInt<'b>,
    buffer: &'a mut [u32],
    tick: &mut impl FnMut() -> Result<(), E>,
) -> Result<BigInt<'a>, Error<E>> {
    let opposite = left.negative != right.negative;
    if opposite
        && compare(left.limbs, right.limbs, tick).map_err(Error::Interrupted)? == Ordering::Less
    {
        core::mem::swap(&mut left, &mut right);
    }
    let mut carry = false;
    for (index, dest) in buffer.iter_mut().enumerate() {
        tick().map_err(Error::Interrupted)?;
        let a = left.limb(index);
        let b = right.limb(index);
        (*dest, carry) = if opposite {
            a.borrowing_sub(b, carry)
        } else {
            a.carrying_add(b, carry)
        };
    }
    BigInt::finish(left.negative, buffer, tick)
}

fn zero<E>(buffer: &mut [u32], tick: &mut impl FnMut() -> Result<(), E>) -> Result<(), Error<E>> {
    for limb in buffer {
        tick().map_err(Error::Interrupted)?;
        *limb = 0;
    }
    Ok(())
}

fn multiply<'a, E>(
    left: BigInt<'_>,
    right: BigInt<'_>,
    buffer: &'a mut [u32],
    tick: &mut impl FnMut() -> Result<(), E>,
) -> Result<BigInt<'a>, Error<E>> {
    if left.limbs.is_empty() || right.limbs.is_empty() {
        return Ok(BigInt::ZERO);
    }
    zero(buffer, tick)?;
    for (index, a) in left.limbs.iter().enumerate() {
        let row = buffer.get_mut(index..).ok_or(Error::Capacity)?;
        let mut carry = 0;
        for (dest, b) in row.iter_mut().zip(right.limbs) {
            tick().map_err(Error::Interrupted)?;
            (*dest, carry) = a.carrying_mul_add(*b, *dest, carry);
        }
        *row.get_mut(right.limbs.len()).ok_or(Error::Capacity)? = carry;
    }
    BigInt::finish(left.negative != right.negative, buffer, tick)
}

fn divide<'a, E>(
    left: BigInt<'_>,
    right: BigInt<'_>,
    want_quotient: bool,
    buffer: &'a mut [u32],
    tick: &mut impl FnMut() -> Result<(), E>,
) -> Result<BigInt<'a>, Error<E>> {
    if left.limbs.len() < right.limbs.len() {
        if want_quotient {
            return Ok(BigInt::ZERO);
        }
        return left.copy_into(buffer, tick);
    }
    let quotient_len = if want_quotient { left.limbs.len() } else { 0 };
    let (quotient, remainder) = buffer
        .split_at_mut_checked(quotient_len)
        .ok_or(Error::Capacity)?;
    zero(remainder, tick)?;
    for (index, &limb) in left.limbs.iter().enumerate().rev() {
        let mut dividend = limb;
        let mut result = 0;
        for _ in 0..u32::BITS {
            // The old remainder is smaller than the divisor. Doubling it
            // and adding the next bit needs at most one extra bit, held in
            // carry. One subtraction restores the invariant.
            let mut carry = dividend & 0x8000_0000 != 0;
            dividend <<= 1;
            for digit in &mut *remainder {
                tick().map_err(Error::Interrupted)?;
                (*digit, carry) = digit.carrying_add(*digit, carry);
            }
            result <<= 1;
            if carry
                || compare(remainder, right.limbs, tick).map_err(Error::Interrupted)?
                    != Ordering::Less
            {
                result |= 1;
                let mut borrow = false;
                for (digit, divisor) in remainder.iter_mut().zip(right.limbs) {
                    tick().map_err(Error::Interrupted)?;
                    (*digit, borrow) = digit.borrowing_sub(*divisor, borrow);
                }
            }
        }
        if want_quotient {
            *quotient.get_mut(index).ok_or(Error::Capacity)? = result;
        }
    }
    if want_quotient {
        BigInt::finish(left.negative != right.negative, quotient, tick)
    } else {
        BigInt::finish(left.negative, remainder, tick)
    }
}

fn compare<E>(
    lhs: &[u32],
    rhs: &[u32],
    tick: &mut impl FnMut() -> Result<(), E>,
) -> Result<Ordering, E> {
    if lhs.len() != rhs.len() {
        return Ok(lhs.len().cmp(&rhs.len()));
    }
    for (left, right) in lhs.iter().zip(rhs).rev() {
        tick()?;
        if left != right {
            return Ok(left.cmp(right));
        }
    }
    Ok(Ordering::Equal)
}
