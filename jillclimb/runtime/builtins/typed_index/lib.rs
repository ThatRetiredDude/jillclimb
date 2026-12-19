//! Numeric keys of ECMAScript integer-indexed exotic objects.
#![no_std]

use core::convert::Infallible;

use jillclimb_length::Length;
use jillclimb_policy::Fault;

/// Both variants suppress ordinary property traversal.
/// `At` requires a fresh bounds check on the current buffer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Index {
    Invalid,
    At(usize),
}

impl Index {
    /// A Number property key has its own shortest decimal spelling.
    /// Negative zero as a Number spells "0" and denotes the first element.
    pub fn number(n: f64) -> Self {
        if n == 0.0 {
            return Self::At(0);
        }
        match Length::from_index(n) {
            Some(index) if index.number().to_bits() == n.to_bits() => Self::At(index.get()),
            _ => Self::Invalid,
        }
    }
}

/// Apply `CanonicalNumericIndexString`. Only `None` denotes an ordinary key.
/// The caller meters each property operation. Classification reads at most
/// 25 units, the maximum length of `jillclimb_number::Decimal`.
pub fn classify<E>(units: &[u16]) -> Result<Option<Index>, Fault<E>> {
    if units.len() > 25 || units.is_empty() {
        return Ok(None);
    }
    if units == [u16::from(b'-'), u16::from(b'0')] {
        return Ok(Some(Index::Invalid));
    }
    if let Some(index) = jillclimb_property::array_index(units) {
        let index = usize::try_from(index.get()).map_err(|_| Fault::Overflow)?;
        return Ok(Some(Index::At(index)));
    }
    // The caller already metered this bounded spelling. Parsing cannot
    // fail and should never carry the embedding host's error payload.
    let n = match jillclimb_number_parse::string_to_number(units, || Ok::<_, Infallible>(())) {
        Ok(n) => n,
        Err(never) => match never {},
    };
    let spelling = jillclimb_number::decimal(n).map_err(|_| Fault::InvalidState)?;
    if !units
        .iter()
        .copied()
        .eq(spelling.as_bytes().iter().copied().map(u16::from))
    {
        return Ok(None);
    }
    Ok(Some(Index::number(n)))
}
