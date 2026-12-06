//! ECMA-402 and Temporal rounding of a nonzero remainder.

#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RoundingMode {
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    #[default]
    HalfExpand,
    HalfTrunc,
    HalfEven,
}

impl RoundingMode {
    pub fn parse(text: &[u16]) -> Option<Self> {
        [
            Self::Ceil,
            Self::Floor,
            Self::Expand,
            Self::Trunc,
            Self::HalfCeil,
            Self::HalfFloor,
            Self::HalfExpand,
            Self::HalfTrunc,
            Self::HalfEven,
        ]
        .into_iter()
        .find(|mode| text.iter().copied().eq(mode.name().encode_utf16()))
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Ceil => "ceil",
            Self::Floor => "floor",
            Self::Expand => "expand",
            Self::Trunc => "trunc",
            Self::HalfCeil => "halfCeil",
            Self::HalfFloor => "halfFloor",
            Self::HalfExpand => "halfExpand",
            Self::HalfTrunc => "halfTrunc",
            Self::HalfEven => "halfEven",
        }
    }

    /// Temporal `since` reverses the directed modes before negating the result.
    pub const fn negated(self) -> Self {
        match self {
            Self::Ceil => Self::Floor,
            Self::Floor => Self::Ceil,
            Self::HalfCeil => Self::HalfFloor,
            Self::HalfFloor => Self::HalfCeil,
            Self::Expand | Self::Trunc | Self::HalfExpand | Self::HalfTrunc | Self::HalfEven => {
                self
            }
        }
    }

    /// Whether to choose the larger *magnitude* when two increments bracket
    /// a value strictly. `halfway` compares the magnitude with the midpoint.
    /// `odd` means the smaller magnitude has an odd increment count.
    pub const fn increase(self, negative: bool, halfway: Ordering, odd: bool) -> bool {
        let tie = match self {
            Self::Ceil => return !negative,
            Self::Floor => return negative,
            Self::Expand => return true,
            Self::Trunc => return false,
            Self::HalfCeil => !negative,
            Self::HalfFloor => negative,
            Self::HalfExpand => true,
            Self::HalfTrunc => false,
            Self::HalfEven => odd,
        };
        halfway.is_gt() || (halfway.is_eq() && tie)
    }
}
