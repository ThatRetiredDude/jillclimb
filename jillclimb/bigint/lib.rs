//! Signed arbitrary-precision ECMAScript integers over host-provided storage.
#![no_std]
#![forbid(unsafe_code)]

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

    pub const fn negated(self) -> Self {
        Self {
            negative: !self.negative && !self.limbs.is_empty(),
            ..self
        }
    }

    pub fn compare<E>(
        self,
        other: Self,
        tick: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Ordering, Error<E>> {
        tick().map_err(Error::Interrupted)?;
        if self.negative != other.negative {
            return Ok(other.negative.cmp(&self.negative));
        }
        let order = self.compare_magnitude(other, tick)?;
        Ok(if self.negative {
            order.reverse()
        } else {
            order
        })
    }

    fn compare_magnitude<E>(
        self,
        other: Self,
        tick: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<Ordering, Error<E>> {
        if self.limbs.len() != other.limbs.len() {
            return Ok(self.limbs.len().cmp(&other.limbs.len()));
        }
        for (left, right) in self.limbs.iter().zip(other.limbs).rev() {
            tick().map_err(Error::Interrupted)?;
            if left != right {
                return Ok(left.cmp(right));
            }
        }
        Ok(Ordering::Equal)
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

impl<E: fmt::Display> fmt::Display for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Interrupted(error) => write!(f, "BigInt operation interrupted: {error}"),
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
        if let Self::Interrupted(error) = self {
            Some(error)
        } else {
            None
        }
    }
}
