//! Decimal integer output and sign, point placement and exponent spelling for Number.
#![no_std]

use core::error::Error;
use core::fmt;
use core::slice::IterMut;

/// ASCII representation held inline until the runtime creates the guest string.
/// The caller selects a compile-time capacity from the bounds on its notation.
#[derive(Debug, PartialEq, Eq)]
pub struct Decimal<const N: usize> {
    bytes: [u8; N],
    length: usize,
}

impl<const N: usize> Decimal<N> {
    /// Copy an existing spelling, such as `Infinity`.
    pub fn new(ascii: &[u8]) -> Result<Self, Capacity> {
        let mut bytes = [0; N];
        let output = bytes.get_mut(..ascii.len()).ok_or(Capacity)?;
        output.copy_from_slice(ascii);
        Ok(Self {
            bytes,
            length: ascii.len(),
        })
    }

    pub fn write(
        negative: bool,
        digits: &[u8],
        exponent: i32,
        notation: Notation,
    ) -> Result<Self, Capacity> {
        let mut bytes = [0; N];
        let length = write_into(&mut bytes, negative, digits, exponent, notation)?;
        Ok(Self { bytes, length })
    }

    pub fn as_bytes(&self) -> &[u8] {
        // Both constructors obtain the length from a checked subslice of bytes.
        self.bytes.get(..self.length).unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notation {
    Fixed,
    Scientific,
}

/// A digit sequence has an invalid length or does not fit its destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capacity;

impl fmt::Display for Capacity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid number output length")
    }
}

impl Error for Capacity {}

/// Write precomputed ASCII digits. The exponent gives the radix power of
/// the first digit. Fixed notation works for any radix. The caller supplies
/// the sign after handling negative zero and all rounding decisions.
///
/// An error leaves the entire destination unchanged.
pub fn write_into(
    mut destination: &mut [u8],
    negative: bool,
    digits: &[u8],
    exponent: i32,
    notation: Notation,
) -> Result<usize, Capacity> {
    if digits.is_empty() {
        return Err(Capacity);
    }
    // Ten decimal digits suffice for the magnitude of any i32.
    let mut suffix_bytes = [0; 12];
    let (power, suffix) = match notation {
        Notation::Fixed => (exponent, b"".as_slice()),
        Notation::Scientific => (0, exponent_text(&mut suffix_bytes, exponent)?),
    };
    let magnitude = usize::try_from(power.unsigned_abs()).map_err(|_| Capacity)?;
    let (integer, integer_zeros, fraction_zeros, fraction) = if power < 0 {
        (
            b"0".as_slice(),
            0,
            magnitude.checked_sub(1).ok_or(Capacity)?,
            digits,
        )
    } else {
        let width = magnitude.checked_add(1).ok_or(Capacity)?;
        let (integer, fraction) = digits
            .split_at_checked(width.min(digits.len()))
            .ok_or(Capacity)?;
        (integer, width.saturating_sub(digits.len()), 0, fraction)
    };

    // Reserve every part before mutation. Each copy below has equal lengths.
    let capacity = destination.len();
    let sign = destination
        .split_off_mut(..usize::from(negative))
        .ok_or(Capacity)?;
    let left = destination.split_off_mut(..integer.len()).ok_or(Capacity)?;
    let trailing = destination.split_off_mut(..integer_zeros).ok_or(Capacity)?;
    let point = destination
        .split_off_mut(..usize::from(!fraction.is_empty()))
        .ok_or(Capacity)?;
    let leading = destination
        .split_off_mut(..fraction_zeros)
        .ok_or(Capacity)?;
    let right = destination
        .split_off_mut(..fraction.len())
        .ok_or(Capacity)?;
    let tail = destination.split_off_mut(..suffix.len()).ok_or(Capacity)?;
    let length = capacity.checked_sub(destination.len()).ok_or(Capacity)?;
    sign.fill(b'-');
    left.copy_from_slice(integer);
    trailing.fill(b'0');
    point.fill(b'.');
    leading.fill(b'0');
    right.copy_from_slice(fraction);
    tail.copy_from_slice(suffix);
    Ok(length)
}

/// Emit an unsigned 64-bit integer. Source offsets and ISO duration fields
/// fit in twenty digits. The core wide-integer formatter retains a bounds panic.
pub fn write_unsigned(out: &mut impl fmt::Write, value: impl TryInto<u64>) -> fmt::Result {
    let mut bytes = [0; 20];
    let mut places = bytes.iter_mut();
    digits(value.try_into().map_err(|_| fmt::Error)?, &mut places).map_err(|_| fmt::Error)?;
    let start = places.len();
    let text = bytes.get(start..).ok_or(fmt::Error)?;
    out.write_str(str::from_utf8(text).map_err(|_| fmt::Error)?)
}

fn digits(mut magnitude: u64, places: &mut IterMut<'_, u8>) -> Result<(), Capacity> {
    loop {
        let digit = u8::try_from(magnitude.rem_euclid(10)).map_err(|_| Capacity)?;
        *places.next_back().ok_or(Capacity)? = b'0'.checked_add(digit).ok_or(Capacity)?;
        magnitude = magnitude.div_euclid(10);
        if magnitude == 0 {
            return Ok(());
        }
    }
}

fn exponent_text(bytes: &mut [u8; 12], exponent: i32) -> Result<&[u8], Capacity> {
    let mut places = bytes.iter_mut();
    digits(u64::from(exponent.unsigned_abs()), &mut places)?;
    *places.next_back().ok_or(Capacity)? = if exponent < 0 { b'-' } else { b'+' };
    *places.next_back().ok_or(Capacity)? = b'e';
    let start = places.len();
    bytes.get(start..).ok_or(Capacity)
}
