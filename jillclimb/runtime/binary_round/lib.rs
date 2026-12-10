//! Round an exact binary magnitude once to the nearest binary64, ties to even.
#![no_std]

use core::cmp::Ordering;

/// The most significant 64 bits, left-aligned, and whether any lower
/// bit is set. All unit scales overflow long before the bit count saturates.
#[derive(Default)]
pub struct Magnitude {
    head: u64,
    bits: u32,
    sticky: bool,
}

impl Magnitude {
    /// Read a fixed-size little-endian accumulator.
    pub fn from_words<const N: usize>(words: &[u64; N]) -> Self {
        let mut value = Self::default();
        for &word in words.iter().rev() {
            value.append(word, 64);
        }
        value
    }

    /// Feed metered limbs from most to least significant.
    pub fn push_limb(&mut self, limb: u32) {
        self.append(u64::from(limb) << 32, 32);
    }

    /// Return the nearest Number and the exact integer's order relative to it.
    pub fn integer(&self) -> (f64, Ordering) {
        if self.bits == 0 {
            return (0.0, Ordering::Equal);
        }
        self.normal(self.bits.saturating_add(1022))
    }

    /// An exact sum counts units of 2^-1074. Subnormal sums need no rounding.
    pub fn subnormal_units(&self) -> f64 {
        if self.bits <= 52 {
            return f64::from_bits(self.head.unbounded_shr(64_u32.saturating_sub(self.bits)));
        }
        self.normal(self.bits.saturating_sub(52)).0
    }

    /// Round a magnitude truncated to units of 2^-1075. Every binary64
    /// midpoint is an integer number of these units. A nonzero remainder
    /// can only change the result by breaking a tie toward the larger value.
    pub fn half_subnormal_units(mut self, remainder: bool) -> f64 {
        if self.bits <= 53 {
            let units = self.head.unbounded_shr(64_u32.saturating_sub(self.bits));
            let up = units & 1 != 0 && (remainder || units & 2 != 0);
            return f64::from_bits((units >> 1).saturating_add(u64::from(up)));
        }
        self.sticky |= remainder;
        self.normal(self.bits.saturating_sub(53)).0
    }

    // Append a left-aligned word. Bits that fall off the right of the
    // window contribute only to the sticky bit.
    const fn append(&mut self, word: u64, width: u32) {
        if self.bits == 0 {
            let shift = word.leading_zeros();
            self.head = word.unbounded_shl(shift);
            self.bits = width.saturating_sub(shift);
            return;
        }
        self.head |= word.unbounded_shr(self.bits);
        self.sticky |= word.unbounded_shl(64_u32.saturating_sub(self.bits)) != 0;
        self.bits = self.bits.saturating_add(width);
    }

    fn normal(&self, exponent: u32) -> (f64, Ordering) {
        if exponent >= 2047 {
            return (f64::INFINITY, Ordering::Less);
        }
        let significand = self.head >> 11;
        let round = self.head & (1 << 10) != 0;
        let sticky = self.head & 0x3ff != 0 || self.sticky;
        let fraction = significand & ((1 << 52) - 1);
        let mut bits = (u64::from(exponent) << 52) | fraction;
        let order = if round && (sticky || significand & 1 != 0) {
            // A carry advances the exponent, including finite to infinite.
            bits = bits.saturating_add(1);
            Ordering::Less
        } else if round || sticky {
            Ordering::Greater
        } else {
            Ordering::Equal
        };
        (f64::from_bits(bits), order)
    }
}
