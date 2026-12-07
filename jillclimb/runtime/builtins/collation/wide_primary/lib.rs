//! Wide primary weights for implicit characters and tailored ideographs.
#![forbid(unsafe_code)]
#![no_std]

use core::ops::Range;

pub const HAN: Range<u16> = 0xfb38..0xfbc0;
pub const JIS_LEAD: u16 = 0xfb3f;

#[derive(Clone, Copy)]
pub struct Wide(u16, u16);

impl Wide {
    /// Ordered ideograph lists precede implicit Han and start after
    /// assigned siniform scripts. Their final lead is below the JIS prefix.
    pub fn ideograph(ordinal: u32) -> Option<Self> {
        let primary = Self::offset(HAN.start, ordinal)?;
        (primary.0 < JIS_LEAD).then_some(primary)
    }

    pub const fn jis(trail: u16) -> Self {
        Self(JIS_LEAD, trail)
    }

    /// UTS #10 table 16. Ranges contain only assigned Unicode 18 siniform
    /// characters and unified Han. Other points include lone surrogate units.
    pub fn implicit(point: u32) -> Option<Self> {
        let (lead, origin): (u16, u32) = match point {
            0x17000..=0x187ff | 0x18d00..=0x18d20 => (0xfb00, 0x17000),
            0x18800..=0x18aff | 0x18d80..=0x18df2 => (0xfb01, 0x18800),
            0x1b170..=0x1b2fb => (0xfb02, 0x1b170),
            0x18b00..=0x18cda | 0x18cff => (0xfb03, 0x18b00),
            0x18e00..=0x19191 | 0x191a0..=0x191d2 => (0xfb04, 0x18e00),
            0x3d000..=0x3fc3f => (0xfb05, 0x3d000),
            0x4e00..=0x9fff
            | 0xfa0e..=0xfa0f
            | 0xfa11
            | 0xfa13..=0xfa14
            | 0xfa1f
            | 0xfa21
            | 0xfa23..=0xfa24
            | 0xfa27..=0xfa29 => (0xfb40, 0),
            0x3400..=0x4dbf
            | 0x20000..=0x2a6df
            | 0x2a700..=0x2b81e
            | 0x2b820..=0x2cead
            | 0x2ceb0..=0x2ebe0
            | 0x2ebf0..=0x2ee5d
            | 0x30000..=0x3134a
            | 0x31350..=0x33479 => (0xfb80, 0),
            _ => (0xfbc0, 0),
        };
        Self::offset(lead, point.checked_sub(origin)?)
    }

    fn offset(base: u16, ordinal: u32) -> Option<Self> {
        let high = u16::try_from(ordinal >> 15).ok()?;
        let low = u16::try_from(ordinal & 0x7fff).ok()?;
        Some(Self(base.checked_add(high)?, 0x8000 | low))
    }

    pub const fn split(self) -> (u16, u16) {
        (self.0, self.1)
    }
}
