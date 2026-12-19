//! Signed arbitrary-precision ECMAScript integers over host-provided storage.
#![no_std]

use core::cmp::Ordering;
use core::convert::Infallible;
use core::fmt;
use core::future::Future;
use core::num::{NonZeroU32, NonZeroUsize};
use core::pin::pin;

use jillclimb_bigint_square::Square;

// At this width a direct square takes at least eight times as many
// word products as there are steps in the exact transform.
const TRANSFORM_LIMBS: usize = 1024;

/// Admit the next arithmetic step before it changes the provisional result.
pub trait Work<E> {
    fn step(&mut self) -> impl Future<Output = Result<(), E>> + Send;
}

impl<E, F> Work<E> for F
where
    F: FnMut() -> Result<(), E> + Send,
{
    async fn step(&mut self) -> Result<(), E> {
        self()
    }
}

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

    /// Trim a computed magnitude without losing the scan position on suspension.
    pub async fn normalize<E>(
        negative: bool,
        mut limbs: &'a [u32],
        tick: &mut impl Work<E>,
    ) -> Result<Self, Error<E>> {
        while let Some((0, tail)) = limbs.split_last() {
            tick.step().await.map_err(Error::Interrupted)?;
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
    pub async fn compare<E>(self, other: Self, tick: &mut impl Work<E>) -> Result<Ordering, E> {
        tick.step().await?;
        if self.negative != other.negative {
            return Ok(other.negative.cmp(&self.negative));
        }
        let order = pin!(compare(self.limbs, other.limbs, tick)).await?;
        Ok(if self.negative {
            order.reverse()
        } else {
            order
        })
    }

    /// Copy into the initialized prefix of a reservation.
    pub async fn copy_into<'b, E>(
        self,
        buffer: &'b mut [u32],
        tick: &mut impl Work<E>,
    ) -> Result<BigInt<'b>, Error<E>> {
        tick.step().await.map_err(Error::Interrupted)?;
        let limbs = buffer.get_mut(..self.limbs.len()).ok_or(Error::Capacity)?;
        for (dest, src) in limbs.iter_mut().zip(self.limbs) {
            tick.step().await.map_err(Error::Interrupted)?;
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
    pub fn plan<'a>(self, left: BigInt<'a>, right: BigInt<'a>) -> Result<Calculation<'a>, Error> {
        let lhs = left.limbs.len();
        let rhs = right.limbs.len();
        let (method, capacity) = match self {
            Self::Add | Self::Subtract => {
                let right = if self == Self::Subtract {
                    right.negated()
                } else {
                    right
                };
                let grow = lhs > 0 && rhs > 0 && left.negative == right.negative;
                let capacity = lhs
                    .max(rhs)
                    .checked_add(usize::from(grow))
                    .ok_or(Error::SizeOverflow)?;
                (Method::Add(right), capacity)
            }
            Self::Multiply => return Calculation::product(left, right),
            Self::Divide => {
                let divisor = Divisor::new(right)?;
                let capacity = if lhs < rhs {
                    0
                } else {
                    lhs.checked_add(rhs).ok_or(Error::SizeOverflow)?
                };
                (Method::Quotient(divisor), capacity)
            }
            Self::Remainder => (Method::Remainder(Divisor::new(right)?), lhs.min(rhs)),
        };
        Ok(Calculation {
            left,
            method,
            capacity,
        })
    }
}

/// Arithmetic and its scratch requirement borrow the same immutable operands.
/// Execution cannot substitute another operand after resource admission.
pub struct Calculation<'a> {
    left: BigInt<'a>,
    method: Method<'a>,
    capacity: usize,
}

impl<'a> Calculation<'a> {
    fn product<E>(left: BigInt<'a>, right: BigInt<'a>) -> Result<Self, Error<E>> {
        let capacity = if left.limbs.is_empty() || right.limbs.is_empty() {
            0
        } else {
            left.limbs
                .len()
                .checked_add(right.limbs.len())
                .ok_or(Error::SizeOverflow)?
        };
        Ok(Self {
            left,
            method: Method::Multiply(right),
            capacity,
        })
    }

    /// Number of u32 limbs required for both output and temporary storage.
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Initialize a result at the start of `buffer`. The host must discard
    /// the buffer on error and commit only the returned prefix on success.
    pub async fn apply<'b, E>(
        &self,
        buffer: &'b mut [u32],
        tick: &mut impl Work<E>,
    ) -> Result<BigInt<'b>, Error<E>> {
        tick.step().await.map_err(Error::Interrupted)?;
        let buffer = buffer.get_mut(..self.capacity).ok_or(Error::Capacity)?;
        match self.method {
            Method::Add(right) => pin!(add(self.left, right, buffer, tick)).await,
            Method::Multiply(right) => pin!(multiply(self.left, right, buffer, tick)).await,
            Method::Quotient(right) => pin!(divide(self.left, right, true, buffer, tick)).await,
            Method::Remainder(right) => pin!(divide(self.left, right, false, buffer, tick)).await,
        }
    }
}

enum Method<'a> {
    Add(BigInt<'a>),
    Multiply(BigInt<'a>),
    Quotient(Divisor<'a>),
    Remainder(Divisor<'a>),
}

/// Every divisor has a significant high limb.
#[derive(Clone, Copy)]
struct Divisor<'a> {
    low: &'a [u32],
    high: NonZeroU32,
    negative: bool,
}

impl<'a> Divisor<'a> {
    fn new(value: BigInt<'a>) -> Result<Self, Error> {
        let (&high, low) = value.limbs.split_last().ok_or(Error::ZeroDivisor)?;
        let high = NonZeroU32::new(high).ok_or(Error::ZeroDivisor)?;
        Ok(Self {
            low,
            high,
            negative: value.negative,
        })
    }
}

/// A planned, nonnegative integer power. The exponent need only fit a
/// machine word when the magnitude of the base is greater than one.
pub struct Power<'a> {
    method: PowerMethod<'a>,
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
        let last_bit = upper.checked_sub(exponent).ok_or(Error::SizeOverflow)?;
        let lower = last_bit.checked_add(1).ok_or(Error::SizeOverflow)?;
        let minimum = lower.div_ceil(32);
        // A single set bit at k raised to n sets just bit k*n. Inspect
        // at most one machine word during unmetered size planning.
        if matches!(base.limbs, [word] | [0, word] if word.is_power_of_two()) {
            return Ok(Self {
                method: PowerMethod::Bit {
                    high: 1 << (last_bit & 31),
                    negative: base.negative && exponent & 1 != 0,
                },
                capacity: minimum,
                minimum,
            });
        }
        // Rounding the two operand lengths up independently can require
        // one additional word in a product before it is canonicalized.
        let window = upper
            .div_ceil(32)
            .checked_add(1)
            .ok_or(Error::SizeOverflow)?;
        let mut capacity = window.checked_mul(2).ok_or(Error::SizeOverflow)?;
        // The last square acts on base^floor(exponent/2). Enlarge the
        // shared workspace only when even its lower bound is large.
        // Smaller squares may still use a transform if it already fits.
        let prefix = exponent >> 1;
        let square_bits = bits.checked_mul(prefix).ok_or(Error::SizeOverflow)?;
        let low_bit = square_bits.checked_sub(prefix).ok_or(Error::SizeOverflow)?;
        if low_bit >> 5 >= TRANSFORM_LIMBS - 1
            && let Some(size) = Square::capacity(square_bits.div_ceil(32))
        {
            capacity = capacity.max(size);
        }
        let exponent = NonZeroUsize::new(exponent).ok_or(Error::SizeOverflow)?;
        Ok(Self {
            method: PowerMethod::Square { base, exponent },
            capacity,
            minimum,
        })
    }

    const fn copy(value: BigInt<'a>) -> Self {
        Self {
            method: PowerMethod::Copy(value),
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

    pub async fn apply<'b, E>(
        &self,
        buffer: &'b mut [u32],
        tick: &mut impl Work<E>,
    ) -> Result<BigInt<'b>, Error<E>> {
        tick.step().await.map_err(Error::Interrupted)?;
        let Some(buffer) = buffer.get_mut(..self.capacity) else {
            return Err(Error::Capacity);
        };
        let (base, exponent) = match self.method {
            PowerMethod::Copy(value) => return value.copy_into(buffer, tick).await,
            PowerMethod::Bit { high, negative } => {
                return bit_power(buffer, high, negative, tick).await;
            }
            PowerMethod::Square { base, exponent } => (base, exponent),
        };
        let mut len = base.copy_into(buffer, tick).await?.limbs.len();
        // Start with the leading 1 and consume each remaining exponent
        // bit by squaring, then multiplying by the base if the bit is set.
        let top = exponent.ilog2();
        for bit in (0..top).rev() {
            let factor = (exponent.get().unbounded_shr(bit) & 1 != 0).then_some(base);
            len = pin!(square_step(buffer, len, factor, tick)).await?;
        }
        let Some(limbs) = buffer.get(..len) else {
            return Err(Error::Capacity);
        };
        Ok(BigInt {
            negative: base.negative && exponent.get() & 1 != 0,
            limbs,
        })
    }
}

enum PowerMethod<'a> {
    Copy(BigInt<'a>),
    Bit {
        high: u32,
        negative: bool,
    },
    Square {
        base: BigInt<'a>,
        exponent: NonZeroUsize,
    },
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
    InvalidSyntax,
}

impl<E> From<jillclimb_bigint_square::Error> for Error<E> {
    fn from(error: jillclimb_bigint_square::Error) -> Self {
        match error {
            jillclimb_bigint_square::Error::Capacity => Self::Capacity,
            jillclimb_bigint_square::Error::Size => Self::SizeOverflow,
        }
    }
}

impl<E> fmt::Display for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Interrupted(_) => f.write_str("BigInt operation interrupted"),
            Self::Capacity => f.write_str("insufficient BigInt storage"),
            Self::SizeOverflow => f.write_str("BigInt size exceeds the representation"),
            Self::ZeroDivisor => f.write_str("BigInt division by zero"),
            Self::NegativeExponent => f.write_str("negative BigInt exponent"),
            Self::InvalidSyntax => f.write_str("invalid BigInt syntax"),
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
            | Self::InvalidSyntax => None,
        }
    }
}

async fn bit_power<'a, E>(
    buffer: &'a mut [u32],
    high: u32,
    negative: bool,
    tick: &mut impl Work<E>,
) -> Result<BigInt<'a>, Error<E>> {
    let Some((last, zeros)) = buffer.split_last_mut() else {
        return Err(Error::Capacity);
    };
    zero(zeros, tick).await?;
    tick.step().await.map_err(Error::Interrupted)?;
    *last = high;
    Ok(BigInt {
        negative,
        limbs: buffer,
    })
}

/// All transform work is provisional in the caller's one reservation.
/// Each advance, including expansion and carry propagation, needs a tick.
async fn transform<E>(
    buffer: &mut [u32],
    len: usize,
    tick: &mut impl Work<E>,
) -> Result<usize, Error<E>> {
    let mut square = Square::new(buffer, len)?;
    let count = loop {
        tick.step().await.map_err(Error::Interrupted)?;
        if let Some(count) = square.step()? {
            break count;
        }
    };
    let Some(limbs) = buffer.get(..count) else {
        return Err(Error::Capacity);
    };
    Ok(BigInt::normalize(false, limbs, tick).await?.limbs.len())
}

async fn square_step<E>(
    buffer: &mut [u32],
    mut len: usize,
    factor: Option<BigInt<'_>>,
    tick: &mut impl Work<E>,
) -> Result<usize, Error<E>> {
    let in_place =
        len >= TRANSFORM_LIMBS && Square::capacity(len).is_some_and(|size| size <= buffer.len());
    if in_place {
        len = pin!(transform(buffer, len, tick)).await?;
        if factor.is_none() {
            return Ok(len);
        }
    }
    let Some((result, scratch)) = buffer.split_at_mut_checked(buffer.len() >> 1) else {
        return Err(Error::Capacity);
    };
    let Some(limbs) = result.get(..len) else {
        return Err(Error::Capacity);
    };
    let current = BigInt {
        negative: false,
        limbs,
    };
    // The optional product needs its operands outside the result window.
    let square = if in_place {
        current.copy_into(scratch, tick).await
    } else {
        let product = Calculation::product(current, current)?;
        pin!(product.apply(scratch, tick)).await
    }?;
    let next = if let Some(base) = factor {
        let product = Calculation::product(square, base)?;
        pin!(product.apply(result, tick)).await
    } else {
        square.copy_into(result, tick).await
    };
    Ok(next?.limbs.len())
}

async fn add<'a, 'b, E>(
    mut left: BigInt<'b>,
    mut right: BigInt<'b>,
    buffer: &'a mut [u32],
    tick: &mut impl Work<E>,
) -> Result<BigInt<'a>, Error<E>> {
    let opposite = left.negative != right.negative;
    if opposite
        && pin!(compare(left.limbs, right.limbs, tick))
            .await
            .map_err(Error::Interrupted)?
            == Ordering::Less
    {
        core::mem::swap(&mut left, &mut right);
    }
    let mut carry = false;
    for (index, dest) in (0..buffer.len()).zip(buffer.iter_mut()) {
        tick.step().await.map_err(Error::Interrupted)?;
        let a = left.limb(index);
        let b = right.limb(index);
        (*dest, carry) = if opposite {
            a.borrowing_sub(b, carry)
        } else {
            a.carrying_add(b, carry)
        };
    }
    pin!(BigInt::normalize(left.negative, buffer, tick)).await
}

async fn zero<E>(buffer: &mut [u32], tick: &mut impl Work<E>) -> Result<(), Error<E>> {
    for limb in buffer {
        tick.step().await.map_err(Error::Interrupted)?;
        *limb = 0;
    }
    Ok(())
}

async fn multiply<'a, E>(
    left: BigInt<'_>,
    right: BigInt<'_>,
    buffer: &'a mut [u32],
    tick: &mut impl Work<E>,
) -> Result<BigInt<'a>, Error<E>> {
    if left.limbs.is_empty() || right.limbs.is_empty() {
        return Ok(BigInt::ZERO);
    }
    pin!(zero(buffer, tick)).await?;
    for (index, a) in (0..left.limbs.len()).zip(left.limbs) {
        let row = buffer.get_mut(index..).ok_or(Error::Capacity)?;
        let mut carry = 0;
        for (dest, b) in row.iter_mut().zip(right.limbs) {
            tick.step().await.map_err(Error::Interrupted)?;
            (*dest, carry) = a.carrying_mul_add(*b, *dest, carry);
        }
        *row.get_mut(right.limbs.len()).ok_or(Error::Capacity)? = carry;
    }
    pin!(BigInt::normalize(
        left.negative != right.negative,
        buffer,
        tick
    ))
    .await
}

async fn divide<'a, E>(
    left: BigInt<'_>,
    right: Divisor<'_>,
    want_quotient: bool,
    buffer: &'a mut [u32],
    tick: &mut impl Work<E>,
) -> Result<BigInt<'a>, Error<E>> {
    if left.limbs.len() <= right.low.len() {
        if want_quotient {
            return Ok(BigInt::ZERO);
        }
        return left.copy_into(buffer, tick).await;
    }
    let quotient_len = if want_quotient { left.limbs.len() } else { 0 };
    let (quotient, remainder) = buffer
        .split_at_mut_checked(quotient_len)
        .ok_or(Error::Capacity)?;
    pin!(zero(remainder, tick)).await?;
    let (high, low) = remainder.split_last_mut().ok_or(Error::Capacity)?;
    for (index, &limb) in left.limbs.iter().enumerate().rev() {
        let mut dividend = limb;
        let mut result = 0;
        for _ in 0..u32::BITS {
            // The old remainder is smaller than the divisor. Doubling it
            // and adding the next bit needs at most one extra bit, held in
            // carry. One subtraction restores the invariant.
            let mut carry = dividend & 0x8000_0000 != 0;
            dividend <<= 1;
            for digit in low.iter_mut().chain(core::iter::once(&mut *high)) {
                tick.step().await.map_err(Error::Interrupted)?;
                (*digit, carry) = digit.carrying_add(*digit, carry);
            }
            result <<= 1;
            if !carry {
                tick.step().await.map_err(Error::Interrupted)?;
                if *high < right.high.get()
                    || (*high == right.high.get()
                        && pin!(compare(low, right.low, tick))
                            .await
                            .map_err(Error::Interrupted)?
                            == Ordering::Less)
                {
                    continue;
                }
            }
            result |= 1;
            let mut borrow = false;
            for (digit, divisor) in low.iter_mut().zip(right.low) {
                tick.step().await.map_err(Error::Interrupted)?;
                (*digit, borrow) = digit.borrowing_sub(*divisor, borrow);
            }
            tick.step().await.map_err(Error::Interrupted)?;
            *high = high.borrowing_sub(right.high.get(), borrow).0;
        }
        if want_quotient {
            *quotient.get_mut(index).ok_or(Error::Capacity)? = result;
        }
    }
    if want_quotient {
        pin!(BigInt::normalize(
            left.negative != right.negative,
            quotient,
            tick
        ))
        .await
    } else {
        pin!(BigInt::normalize(left.negative, remainder, tick)).await
    }
}

async fn compare<E>(lhs: &[u32], rhs: &[u32], tick: &mut impl Work<E>) -> Result<Ordering, E> {
    if lhs.len() != rhs.len() {
        return Ok(lhs.len().cmp(&rhs.len()));
    }
    for (left, right) in lhs.iter().zip(rhs).rev() {
        tick.step().await?;
        if left != right {
            return Ok(left.cmp(right));
        }
    }
    Ok(Ordering::Equal)
}
