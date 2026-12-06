//! Exact streaming arithmetic for `Math.sumPrecise`.
#![no_std]
#![forbid(unsafe_code)]

use call::ErrorKind;
use value::Value;

const HIDDEN_BIT: u64 = 1 << 52;

// In units of 2^-1074 each finite term needs at most 2098 magnitude
// bits. ECMA-262 limits the input to 2^53 - 1 terms, so 34 words
// suffice for the exact sum and a sign bit even at maximum count.
const WORDS: usize = 34;
const MAX_TERMS: u64 = (1 << 53) - 1;

/// A signed integer in two's complement, plus the ECMAScript special
/// values which have no integer representation.
pub struct Sum {
    words: [u64; WORDS],
    count: u64,
    special: f64,
}

impl Sum {
    /// Accept one iterator value without coercion. The caller must
    /// close the iterator on either error, even following a NaN.
    pub fn add(&mut self, value: Value) -> Result<(), ErrorKind> {
        if self.count >= MAX_TERMS {
            return Err(ErrorKind::Range);
        }
        let Value::Number(number) = value else {
            return Err(ErrorKind::Type);
        };
        self.count = self.count.saturating_add(1);
        if !number.is_finite() {
            self.special += number;
        } else if self.special.is_finite() && number.to_bits() != (-0.0_f64).to_bits() {
            self.special = 0.0;
            self.accumulate(number);
        }
        Ok(())
    }

    pub fn result(mut self) -> f64 {
        if self.special.is_nan() {
            return f64::NAN;
        }
        if !self.special.is_finite() || self.special.is_sign_negative() {
            return self.special;
        }

        let negative = self.words.last().is_some_and(|last| last >> 63 != 0);
        if negative {
            let mut carry = true;
            for word in &mut self.words {
                (*word, carry) = (!*word).overflowing_add(u64::from(carry));
            }
        }
        let magnitude = self.rounded();
        if negative { -magnitude } else { magnitude }
    }

    fn accumulate(&mut self, number: f64) {
        let bits = number.abs().to_bits();
        let exponent = u16::try_from(bits >> 52).unwrap_or_default();
        let mut significand = bits & (HIDDEN_BIT - 1);
        if exponent != 0 {
            significand |= HIDDEN_BIT;
        }

        let shift = exponent.saturating_sub(1);
        let first = usize::from(shift >> 6);
        let offset = u32::from(shift & 63);
        let mut term = u128::from(significand).wrapping_shl(offset);
        let negative = number.is_sign_negative();
        let mut carry = negative;
        for word in self.words.iter_mut().skip(first) {
            let low = u64::try_from(term & u128::from(u64::MAX)).unwrap_or_default();
            term >>= 64;
            let delta = if negative { !low } else { low };
            (*word, carry) = word.carrying_add(delta, carry);
        }
    }

    // Read the leading 53 bits, a round bit and all remaining sticky
    // bits. A carry out of the significand advances the encoded exponent,
    // including the final transition from the greatest finite value to infinity.
    fn rounded(&self) -> f64 {
        let mut words = self.words.iter().rev().copied();
        let mut length = 2176_u32;
        while let Some(high) = words.next() {
            if high == 0 {
                length = length.saturating_sub(64);
                continue;
            }
            let leading = high.leading_zeros();
            length = length.saturating_sub(leading);
            if length < 53 {
                return f64::from_bits(high);
            }
            if length > 2098 {
                return f64::INFINITY;
            }

            let low = words.next().unwrap_or_default();
            let window = ((u128::from(high) << 64) | u128::from(low)).wrapping_shl(leading);
            let significand = u64::try_from(window >> 75).unwrap_or_default();
            let remainder = window & ((1 << 75) - 1);
            let halfway = 1 << 74;
            let round_up = remainder > halfway
                || (remainder == halfway && (significand & 1 != 0 || words.any(|word| word != 0)));
            let exponent = u64::from(length.saturating_sub(53)) << 52;
            return f64::from_bits(
                exponent
                    .saturating_add(significand)
                    .saturating_add(u64::from(round_up)),
            );
        }
        0.0
    }
}

impl Default for Sum {
    fn default() -> Self {
        Self {
            words: [0; WORDS],
            count: 0,
            special: -0.0,
        }
    }
}
