//! Numeric keys of ECMAScript integer-indexed exotic objects.
#![no_std]
#![forbid(unsafe_code)]

use length::Length;
use policy::Fault;

/// Both variants suppress ordinary property traversal.
/// `At` requires a fresh bounds check on the current buffer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Index {
    Invalid,
    At(usize),
}

/// Apply `CanonicalNumericIndexString`. Only `None` denotes an ordinary key.
/// The caller meters each property operation. Classification reads at most
/// 25 units, the maximum length of `number::Decimal`.
pub fn classify<E>(units: &[u16]) -> Result<Option<Index>, Fault<E>> {
    if units.len() > 25 || units.is_empty() {
        return Ok(None);
    }
    if units == [u16::from(b'-'), u16::from(b'0')] {
        return Ok(Some(Index::Invalid));
    }
    if let Some(index) = property::array_index(units) {
        let index = usize::try_from(index).map_err(|_| Fault::Overflow)?;
        return Ok(Some(Index::At(index)));
    }
    let n = number_parse::string_to_number(units, || Ok(()))?;
    let spelling = number::decimal(n).map_err(|_| Fault::InvalidState)?;
    if !units
        .iter()
        .copied()
        .eq(spelling.as_bytes().iter().copied().map(u16::from))
    {
        return Ok(None);
    }
    match Length::from_index(n) {
        Some(index) if index.number().to_bits() == n.to_bits() => Ok(Some(Index::At(index.get()))),
        _ => Ok(Some(Index::Invalid)),
    }
}
