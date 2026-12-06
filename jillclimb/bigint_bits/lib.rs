//! Infinite two's complement operations on signed integer magnitudes.
#![no_std]
#![forbid(unsafe_code)]

use bigint::{BigInt, Error};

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

    pub fn apply<'a, E>(
        self,
        left: BigInt<'_>,
        right: BigInt<'_>,
        buffer: &'a mut [u32],
        tick: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<BigInt<'a>, Error<E>> {
        tick().map_err(Error::Interrupted)?;
        let size = self.required(left, right).ok_or(Error::SizeOverflow)?;
        let buffer = buffer.get_mut(..size).ok_or(Error::Capacity)?;
        let mut lhs = Complement::new(left.negative());
        let mut rhs = Complement::new(right.negative());
        let negative = self.negative(left, right);
        let mut output = Complement::new(negative);
        for (index, word) in buffer.iter_mut().enumerate() {
            tick().map_err(Error::Interrupted)?;
            let a = lhs.word(left.limbs().get(index).copied().unwrap_or(0));
            let b = rhs.word(right.limbs().get(index).copied().unwrap_or(0));
            *word = output.word(self.combine(a, b));
        }
        BigInt::finish(negative, buffer, tick)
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

    pub fn apply<'a, E>(
        self,
        value: BigInt<'_>,
        buffer: &'a mut [u32],
        tick: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<BigInt<'a>, Error<E>> {
        tick().map_err(Error::Interrupted)?;
        let words = self.capacity(value);
        if words == 0 {
            return Ok(BigInt::ZERO);
        }
        if words < self.bits().div_ceil(32) {
            return value.copy_into(buffer, tick);
        }
        let buffer = buffer.get_mut(..words).ok_or(Error::Capacity)?;
        let mut input = Complement::new(value.negative());
        for (index, word) in buffer.iter_mut().enumerate() {
            tick().map_err(Error::Interrupted)?;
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
                tick().map_err(Error::Interrupted)?;
                *word = output.word(*word);
            }
        } else {
            *top &= mask;
        }
        BigInt::finish(negative, buffer, tick)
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
