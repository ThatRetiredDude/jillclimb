//! Bounded lane positions for Wasm SIMD operations.
#![no_std]
#![forbid(unsafe_code)]

use willclimb_real::Signedness::{Signed, Unsigned};
use willclimb_real::{Float, Signedness};
use willclimb_value::Trap;

use self::Width::{Byte, Double, Half, Word};

/// The lane number in a v128 instruction, not a bit or byte offset.
/// The instruction determines the valid range.
#[derive(Clone, Copy)]
pub struct LaneIndex(u32);

impl From<u32> for LaneIndex {
    fn from(lane: u32) -> Self {
        Self(lane)
    }
}

#[derive(Clone, Copy)]
pub enum Width {
    Byte,
    Half,
    Word,
    Double,
}

impl Width {
    pub const fn bits(self) -> u32 {
        match self {
            Self::Byte => u8::BITS,
            Self::Half => u16::BITS,
            Self::Word => u32::BITS,
            Self::Double => u64::BITS,
        }
    }

    const fn lanes(self) -> u32 {
        u128::BITS.div_ceil(self.bits())
    }

    pub const fn mask(self) -> u64 {
        u64::MAX.unbounded_shr(u64::BITS.wrapping_sub(self.bits()))
    }

    pub const fn signed(self, bits: u64) -> i64 {
        let shift = u64::BITS.wrapping_sub(self.bits());
        bits.cast_signed().wrapping_shl(shift).wrapping_shr(shift)
    }

    pub fn saturate(self, n: i64, signedness: Signedness) -> u64 {
        match signedness {
            Signed => {
                let max = (self.mask() >> 1).cast_signed();
                n.clamp(!max, max).cast_unsigned()
            }
            Unsigned => n.max(0).cast_unsigned().min(self.mask()),
        }
    }

    pub const fn lane(self, index: LaneIndex) -> Result<Lane, Trap> {
        if index.0 >= self.lanes() {
            return Err(Trap::InvalidState);
        }
        Ok(Lane {
            width: self,
            index: index.0,
        })
    }

    pub fn indices(self) -> impl Iterator<Item = Lane> {
        (0..self.lanes()).map(move |index| Lane { width: self, index })
    }
}

impl From<Float> for Width {
    fn from(shape: Float) -> Self {
        match shape {
            Float::Single => Self::Word,
            Float::Double => Self::Double,
        }
    }
}

/// A lane proved to be in range for its own width.
#[derive(Clone, Copy)]
pub struct Lane {
    width: Width,
    index: u32,
}

impl Lane {
    pub const fn width(self) -> Width {
        self.width
    }

    pub const fn index(self) -> u32 {
        self.index
    }

    pub const fn shift(self) -> u32 {
        self.index.wrapping_mul(self.width.bits())
    }
}

/// Two narrow lanes per wide lane, either adjacent or in opposite halves.
#[derive(Clone, Copy)]
pub enum Pair {
    Bytes,
    Halves,
    Words,
}

impl Pair {
    const fn widths(self) -> (Width, Width) {
        match self {
            Self::Bytes => (Byte, Half),
            Self::Halves => (Half, Word),
            Self::Words => (Word, Double),
        }
    }

    pub fn halves(self) -> impl Iterator<Item = (Lane, [Lane; 2])> {
        let (width, wide) = self.widths();
        wide.indices().map(move |lane| {
            let low = Lane {
                width,
                index: lane.index,
            };
            let high = Lane {
                width,
                index: lane.index.wrapping_add(wide.lanes()),
            };
            (lane, [low, high])
        })
    }

    pub fn adjacent(self) -> impl Iterator<Item = (Lane, [Lane; 2])> {
        let (width, wide) = self.widths();
        wide.indices().map(move |lane| {
            let index = lane.index.wrapping_mul(2);
            (
                lane,
                [
                    Lane { width, index },
                    Lane {
                        width,
                        index: index.wrapping_add(1),
                    },
                ],
            )
        })
    }
}

pub fn word_bytes() -> impl Iterator<Item = (Lane, [Lane; 4])> {
    Word.indices().map(|word| {
        let start = word.index.wrapping_mul(4);
        let bytes = [0, 1, 2, 3].map(|offset| Lane {
            width: Byte,
            index: start.wrapping_add(offset),
        });
        (word, bytes)
    })
}
