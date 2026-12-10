//! Infinite two's complement operations on signed integer magnitudes.
#![no_std]

use jillclimb_bigint::{BigInt, Error, Work};

#[derive(Clone, Copy, Debug)]
pub enum Bitwise {
    And,
    Or,
    Xor,
}

impl Bitwise {
    pub fn capacity(self, left: BigInt<'_>, right: BigInt<'_>) -> Result<usize, Error> {
        self.required(left, right).ok_or(Error::SizeOverflow)
    }

    pub async fn apply<'a, E>(
        self,
        left: BigInt<'_>,
        right: BigInt<'_>,
        buffer: &'a mut [u32],
        tick: &mut impl Work<E>,
    ) -> Result<BigInt<'a>, Error<E>> {
        tick.step().await.map_err(Error::Interrupted)?;
        let size = self.required(left, right).ok_or(Error::SizeOverflow)?;
        let buffer = buffer.get_mut(..size).ok_or(Error::Capacity)?;
        let mut lhs = Complement::new(left.negative());
        let mut rhs = Complement::new(right.negative());
        let negative = self.negative(left, right);
        let mut output = Complement::new(negative);
        for (index, word) in (0..buffer.len()).zip(buffer.iter_mut()) {
            tick.step().await.map_err(Error::Interrupted)?;
            let a = lhs.word(left.limbs().get(index).copied().unwrap_or(0));
            let b = rhs.word(right.limbs().get(index).copied().unwrap_or(0));
            *word = output.word(self.combine(a, b));
        }
        BigInt::normalize(negative, buffer, tick).await
    }

    fn required(self, left: BigInt<'_>, right: BigInt<'_>) -> Option<usize> {
        // Converting a negative result back to a magnitude may carry
        // into the next limb, as in ~(2^32 - 1).
        left.limbs()
            .len()
            .max(right.limbs().len())
            .checked_add(usize::from(self.negative(left, right)))
    }

    fn negative(self, left: BigInt<'_>, right: BigInt<'_>) -> bool {
        self.combine(u32::from(left.negative()), u32::from(right.negative())) != 0
    }

    const fn combine(self, left: u32, right: u32) -> u32 {
        match self {
            Self::And => left & right,
            Self::Or => left | right,
            Self::Xor => left ^ right,
        }
    }
}

/// Semantics of `BigInt.asIntN` and `BigInt.asUintN` after argument coercion.
#[derive(Clone, Copy, Debug)]
pub enum Width {
    Signed(usize),
    Unsigned(usize),
}

impl Width {
    pub fn capacity(self, value: BigInt<'_>) -> usize {
        let words = self.bits().div_ceil(32);
        if matches!(self, Self::Unsigned(_)) && value.negative() {
            words
        } else {
            words.min(value.limbs().len())
        }
    }

    const fn bits(self) -> usize {
        match self {
            Self::Signed(n) | Self::Unsigned(n) => n,
        }
    }

    pub async fn apply<'a, E>(
        self,
        value: BigInt<'_>,
        buffer: &'a mut [u32],
        tick: &mut impl Work<E>,
    ) -> Result<BigInt<'a>, Error<E>> {
        tick.step().await.map_err(Error::Interrupted)?;
        let words = self.capacity(value);
        if words == 0 {
            return Ok(BigInt::ZERO);
        }
        if words < self.bits().div_ceil(32) {
            return value.copy_into(buffer, tick).await;
        }
        let buffer = buffer.get_mut(..words).ok_or(Error::Capacity)?;
        let mut input = Complement::new(value.negative());
        for (index, word) in (0..buffer.len()).zip(buffer.iter_mut()) {
            tick.step().await.map_err(Error::Interrupted)?;
            *word = input.word(value.limbs().get(index).copied().unwrap_or(0));
        }
        let sign = 1_u32 << (self.bits().saturating_sub(1) & 31);
        let mask = sign | sign.saturating_sub(1);
        let top = buffer.last_mut().ok_or(Error::Capacity)?;
        let negative = matches!(self, Self::Signed(_)) && *top & sign != 0;
        if negative {
            *top |= !mask;
            let mut output = Complement::new(true);
            for word in &mut *buffer {
                tick.step().await.map_err(Error::Interrupted)?;
                *word = output.word(*word);
            }
        } else {
            *top &= mask;
        }
        BigInt::normalize(negative, buffer, tick).await
    }
}

/// A negative right operand reverses the shift direction. Shift counts
/// are arbitrary-precision integers and are never masked modulo 32.
#[derive(Clone, Copy, Debug)]
pub enum Shift {
    Left,
    Right,
}

impl Shift {
    pub fn capacity(self, value: BigInt<'_>, amount: BigInt<'_>) -> Result<usize, Error> {
        Ok(self.plan(value, amount)?.size)
    }

    pub async fn apply<'a, E>(
        self,
        value: BigInt<'_>,
        amount: BigInt<'_>,
        buffer: &'a mut [u32],
        tick: &mut impl Work<E>,
    ) -> Result<BigInt<'a>, Error<E>> {
        tick.step().await.map_err(Error::Interrupted)?;
        let plan = self.plan(value, amount)?;
        let buffer = buffer.get_mut(..plan.size).ok_or(Error::Capacity)?;
        if plan.size == 0 {
            return Ok(BigInt::ZERO);
        }
        if plan.left {
            plan.up(value, buffer, tick).await?;
        } else if plan.words >= value.limbs().len() {
            return BigInt::NEG_ONE.copy_into(buffer, tick).await;
        } else {
            plan.down(value, buffer, tick).await?;
        }
        BigInt::normalize(value.negative(), buffer, tick).await
    }

    fn plan<E>(self, value: BigInt<'_>, amount: BigInt<'_>) -> Result<ShiftPlan, Error<E>> {
        let left = matches!(self, Self::Left) != amount.negative();
        let bits = amount.limbs().first().copied().unwrap_or(0) & 31;
        // At most three limbs can describe a count whose whole-word
        // portion fits a 64-bit size. A larger distance exceeds any slice.
        let words = if amount.limbs().len() > 3 {
            usize::MAX
        } else {
            let mut count = 0_u128;
            for &word in amount.limbs().iter().rev() {
                count = (count << 32) | u128::from(word);
            }
            usize::try_from(count >> 5).unwrap_or(usize::MAX)
        };
        let len = value.limbs().len();
        let size = if len == 0 {
            0
        } else if left {
            let high = value.limbs().last().ok_or(Error::Capacity)?;
            let extra = bits > high.leading_zeros();
            len.checked_add(words)
                .and_then(|size| size.checked_add(usize::from(extra)))
                .ok_or(Error::SizeOverflow)?
        } else if words >= len {
            usize::from(value.negative())
        } else {
            // Rounding a negative integer down can carry into one more
            // word when the shift has no fractional word portion.
            let extra = value.negative() && words != 0 && bits == 0;
            len.saturating_sub(words)
                .checked_add(usize::from(extra))
                .ok_or(Error::SizeOverflow)?
        };
        Ok(ShiftPlan {
            left,
            words,
            bits,
            size,
        })
    }
}

struct ShiftPlan {
    left: bool,
    words: usize,
    bits: u32,
    size: usize,
}

impl ShiftPlan {
    async fn up<E>(
        &self,
        value: BigInt<'_>,
        buffer: &mut [u32],
        tick: &mut impl Work<E>,
    ) -> Result<(), Error<E>> {
        let (prefix, output) = buffer
            .split_at_mut_checked(self.words)
            .ok_or(Error::Capacity)?;
        for word in prefix {
            tick.step().await.map_err(Error::Interrupted)?;
            *word = 0;
        }
        let mut input = value.limbs().iter();
        let mut carry = 0;
        for dest in output {
            tick.step().await.map_err(Error::Interrupted)?;
            let word = input.next().copied().unwrap_or(0);
            *dest = word.unbounded_shl(self.bits) | carry;
            carry = word.unbounded_shr(32_u32.saturating_sub(self.bits));
        }
        Ok(())
    }

    async fn down<E>(
        &self,
        value: BigInt<'_>,
        buffer: &mut [u32],
        tick: &mut impl Work<E>,
    ) -> Result<(), Error<E>> {
        let (dropped, kept) = value
            .limbs()
            .split_at_checked(self.words)
            .ok_or(Error::Capacity)?;
        let mut input = kept.iter();
        let mut word = input.next().copied().ok_or(Error::Capacity)?;
        let mut carry = false;
        if value.negative() {
            // A nonzero discarded part rounds a negative result toward
            // minus infinity, increasing its truncated magnitude by one.
            carry = word.trailing_zeros() < self.bits;
            for &lost in dropped {
                tick.step().await.map_err(Error::Interrupted)?;
                carry |= lost != 0;
            }
        }
        for dest in buffer {
            tick.step().await.map_err(Error::Interrupted)?;
            let high = input.next().copied().unwrap_or(0);
            let digit = word.unbounded_shr(self.bits)
                | high.unbounded_shl(32_u32.saturating_sub(self.bits));
            (*dest, carry) = digit.carrying_add(0, carry);
            word = high;
        }
        Ok(())
    }
}

// Negation in two's complement, low words first. The same transform
// translates a magnitude to signed digits and signed digits to a magnitude.
struct Complement {
    negative: bool,
    carry: bool,
}

impl Complement {
    const fn new(negative: bool) -> Self {
        Self {
            negative,
            carry: true,
        }
    }

    fn word(&mut self, word: u32) -> u32 {
        if self.negative {
            let (digit, carry) = (!word).carrying_add(0, self.carry);
            self.carry = carry;
            digit
        } else {
            word
        }
    }
}
