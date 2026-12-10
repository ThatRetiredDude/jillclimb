//! Exact, in-place convolution for large integer squares.
//!
//! Expand a base-2³² magnitude into base-2¹⁶ digits and pad to a power
//! of two at least twice their count. This makes cyclic convolution
//! equal to ordinary polynomial multiplication. The prime p = 2⁶⁴−2³²+1
//! admits transforms through length 2³². Each coefficient sums at
//! most 2³¹ products of 16-bit digits, so it is less than 2⁶³ < p.
//! No rounding or modular reconstruction is needed.
#![no_std]

use core::fmt;

const P: u64 = 0xffff_ffff_0000_0001;
const EPSILON: u64 = 0xffff_ffff;
// 7^((p−1)/2³²) mod p and its multiplicative inverse. The order is 2³².
const ROOT: Field = Field(1_753_635_133_440_165_772);
const INVERSE: Field = Field(8_554_224_884_056_360_729);

/// An unfinished square exclusively borrows its scratch, including the
/// input prefix. The caller must discard the scratch on interruption.
pub struct Square<'a> {
    words: &'a mut [u32],
    input: usize,
    length: usize,
    phase: Phase,
}

impl<'a> Square<'a> {
    /// Scratch in u32 words, or `None` outside the transform domain.
    pub fn capacity(input: usize) -> Option<usize> {
        if input == 0 || input > 1 << 30 {
            return None;
        }
        input.checked_next_power_of_two()?.checked_mul(8)
    }

    /// The low `input` words are the unsigned multiplicand. The
    /// remaining words may have any contents.
    pub fn new(words: &'a mut [u32], input: usize) -> Result<Self, Error> {
        let capacity = Self::capacity(input).ok_or(Error::Size)?;
        let words = words.get_mut(..capacity).ok_or(Error::Capacity)?;
        Ok(Self {
            words,
            input,
            length: capacity >> 1,
            phase: Phase::Expand(capacity >> 2),
        })
    }

    /// The caller pays for each step before calling. A completed
    /// transform returns the length of the product prefix, including
    /// leading zeros. Until then all writes are provisional.
    pub fn step(&mut self) -> Result<Option<usize>, Error> {
        match &mut self.phase {
            Phase::Expand(next) => {
                // Expand backwards so no write overlaps unread input.
                let index = next.checked_sub(1).ok_or(Error::Size)?;
                let source = if index < self.input {
                    *self.words.get(index).ok_or(Error::Capacity)?
                } else {
                    0
                };
                let out = self
                    .words
                    .as_chunks_mut::<4>()
                    .0
                    .get_mut(index)
                    .ok_or(Error::Capacity)?;
                *out = [source & 0xffff, 0, source >> 16, 0];
                *next = index;
                if index == 0 {
                    self.phase = Phase::Forward(Layer::new(self.length, ROOT));
                }
            }
            Phase::Forward(layer) => {
                layer.butterfly(self.words, false)?;
                if layer.index == self.length >> 1 {
                    if layer.width == 2 {
                        self.phase = Phase::Products(0);
                    } else {
                        *layer = Layer::new(layer.width >> 1, ROOT);
                    }
                }
            }
            Phase::Products(index) => {
                let cell = self
                    .words
                    .as_chunks_mut::<2>()
                    .0
                    .get_mut(*index)
                    .ok_or(Error::Capacity)?;
                let value = Field::read(*cell);
                *cell = value.product(value).words();
                *index = index.checked_add(1).ok_or(Error::Size)?;
                if *index == self.length {
                    self.phase = Phase::Inverse(Layer::new(2, INVERSE));
                }
            }
            Phase::Inverse(layer) => {
                layer.butterfly(self.words, true)?;
                if layer.index == self.length >> 1 {
                    if layer.width == self.length {
                        // Because length divides p−1, its inverse mod p
                        // is p−(p−1)/length.
                        let quotient = (P - 1)
                            .checked_shr(self.length.trailing_zeros())
                            .ok_or(Error::Size)?;
                        let scale = Field(P.wrapping_sub(quotient));
                        self.phase = Phase::Carry {
                            index: 0,
                            carry: 0,
                            scale,
                        };
                    } else {
                        *layer =
                            Layer::new(layer.width.checked_mul(2).ok_or(Error::Size)?, INVERSE);
                    }
                }
            }
            Phase::Carry {
                index,
                carry,
                scale,
            } => {
                // Compact forwards, after reading both coefficients.
                let &[a, b, c, d] = self
                    .words
                    .as_chunks::<4>()
                    .0
                    .get(*index)
                    .ok_or(Error::Capacity)?;
                let low = Field::read([a, b]).digit(*scale, carry)?;
                let high = Field::read([c, d]).digit(*scale, carry)?;
                *self.words.get_mut(*index).ok_or(Error::Capacity)? = low | (high << 16);
                *index = index.checked_add(1).ok_or(Error::Size)?;
                if *index == self.input << 1 {
                    if *carry != 0 {
                        return Err(Error::Size);
                    }
                    let significant = *index;
                    self.phase = Phase::Complete(significant);
                    return Ok(Some(significant));
                }
            }
            Phase::Complete(len) => return Ok(Some(*len)),
        }
        Ok(None)
    }
}

enum Phase {
    Expand(usize),
    Forward(Layer),
    Products(usize),
    Inverse(Layer),
    Carry {
        index: usize,
        carry: u64,
        scale: Field,
    },
    Complete(usize),
}

/// The forward transform decimates in frequency. Its inverse decimates
/// in time, so the pointwise square needs no bit-reversal permutation.
struct Layer {
    width: usize,
    index: usize,
    root: Field,
    weight: Field,
}

impl Layer {
    fn new(width: usize, mut root: Field) -> Self {
        for _ in width.trailing_zeros()..32 {
            root = root.product(root);
        }
        Self {
            width,
            index: 0,
            root,
            weight: Field(1),
        }
    }

    fn butterfly(&mut self, words: &mut [u32], inverse: bool) -> Result<(), Error> {
        let half = self.width >> 1;
        let mask = half.checked_sub(1).ok_or(Error::Size)?;
        let i = self.index;
        let left = i.checked_add(i & !mask).ok_or(Error::Size)?;
        let right = left.checked_add(half).ok_or(Error::Size)?;
        let cells = words.as_chunks_mut::<2>().0;
        let [lhs, rhs] = cells
            .get_disjoint_mut([left, right])
            .map_err(|_| Error::Capacity)?;
        let a = Field::read(*lhs);
        let mut b = Field::read(*rhs);
        if inverse {
            b = b.product(self.weight);
        }
        let mut difference = a.difference(b);
        if !inverse {
            difference = difference.product(self.weight);
        }
        *lhs = a.sum(b).words();
        *rhs = difference.words();
        self.index = i.checked_add(1).ok_or(Error::Size)?;
        self.weight = if self.index & mask == 0 {
            Field(1)
        } else {
            self.weight.product(self.root)
        };
        Ok(())
    }
}

/// Only the expanded digits and this type's own outputs enter the
/// transform. All stored residues lie in [0, p).
#[derive(Clone, Copy)]
struct Field(u64);

impl Field {
    fn read([low, high]: [u32; 2]) -> Self {
        Self(u64::from(low) | (u64::from(high) << 32))
    }

    const fn words(self) -> [u32; 2] {
        let [l0, l1, l2, l3, h0, h1, h2, h3] = self.0.to_le_bytes();
        [
            u32::from_le_bytes([l0, l1, l2, l3]),
            u32::from_le_bytes([h0, h1, h2, h3]),
        ]
    }

    // Reduce a sum known to be less than 2p. A carry contributes
    // 2⁶⁴ ≡ 2³²−1 (mod p), and cannot cause a second carry.
    const fn sum(self, rhs: Self) -> Self {
        let (sum, carry) = self.0.overflowing_add(rhs.0);
        if carry {
            Self(sum.wrapping_add(EPSILON))
        } else if sum >= P {
            Self(sum.wrapping_sub(P))
        } else {
            Self(sum)
        }
    }

    const fn difference(self, rhs: Self) -> Self {
        let (diff, borrow) = self.0.overflowing_sub(rhs.0);
        Self(if borrow {
            diff.wrapping_sub(EPSILON)
        } else {
            diff
        })
    }

    // 2⁶⁴ ≡ 2³²−1 and 2⁹⁶ ≡ −1. The first term may exceed p
    // by less than 2³²−1 and the second is at most (2³²−1)².
    // Their sum is therefore less than 2p.
    fn product(self, rhs: Self) -> Self {
        let (low, high) = self.0.carrying_mul(rhs.0, 0);
        let first = Self(low).difference(Self(high >> 32));
        let second = (high & EPSILON).wrapping_mul(EPSILON);
        first.sum(Self(second))
    }

    fn digit(self, scale: Self, carry: &mut u64) -> Result<u32, Error> {
        let n = self
            .product(scale)
            .0
            .checked_add(*carry)
            .ok_or(Error::Size)?;
        *carry = n >> 16;
        u32::try_from(n & 0xffff).map_err(|_| Error::Size)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Capacity,
    Size,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Capacity => "short integer transform buffer",
            Self::Size => "integer transform exceeds its representation",
        })
    }
}

impl core::error::Error for Error {}
