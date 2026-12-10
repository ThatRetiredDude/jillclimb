//! ECMA-402 currency codes and sanctioned measurement units.
#![no_std]

use core::iter::Copied;
use core::slice::Iter;
use core::str;

/// Capacity for the longest compound unit identifier in ECMA-402 Table 2.
pub const UNIT_WIDTH: usize = b"mile-scandinavian-per-mile-scandinavian".len();

// Keep the table in code unit order for both binary search and
// Intl.supportedValuesOf. Its indices are private to this implementation.
const UNITS: &[&str] = &[
    "acre",
    "bit",
    "byte",
    "celsius",
    "centimeter",
    "day",
    "degree",
    "fahrenheit",
    "fluid-ounce",
    "foot",
    "gallon",
    "gigabit",
    "gigabyte",
    "gram",
    "hectare",
    "hour",
    "inch",
    "kilobit",
    "kilobyte",
    "kilogram",
    "kilometer",
    "liter",
    "megabit",
    "megabyte",
    "meter",
    "microsecond",
    "mile",
    "mile-scandinavian",
    "milliliter",
    "millimeter",
    "millisecond",
    "minute",
    "month",
    "nanosecond",
    "ounce",
    "percent",
    "petabyte",
    "pound",
    "second",
    "stone",
    "terabit",
    "terabyte",
    "week",
    "yard",
    "year",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Unit {
    numerator: u8,
    denominator: Option<u8>,
}

impl Unit {
    /// Resolve a single sanctioned unit for an internal Intl formatter.
    pub fn single(name: &str) -> Option<Self> {
        Some(Self {
            numerator: index(name)?,
            denominator: None,
        })
    }

    pub fn parse(input: &[u16]) -> Option<Self> {
        let mut buffer = [0; UNIT_WIDTH];
        let bytes = buffer.get_mut(..input.len())?;
        for (byte, &unit) in bytes.iter_mut().zip(input) {
            *byte = u8::try_from(unit).ok()?;
        }
        let spelling = str::from_utf8(bytes).ok()?;
        let separator = "-per-";
        let split = bytes
            .windows(separator.len())
            .position(|part| part == separator.as_bytes());
        let (first, denominator) = match split {
            None => (spelling, None),
            Some(at) => {
                let (first, suffix) = spelling.split_at_checked(at)?;
                (first, Some(index(suffix.strip_prefix(separator)?)?))
            }
        };
        Some(Self {
            numerator: index(first)?,
            denominator,
        })
    }

    pub fn names(self) -> Option<(&'static str, Option<&'static str>)> {
        let first = *UNITS.get(usize::from(self.numerator))?;
        let last = match self.denominator {
            Some(i) => Some(*UNITS.get(usize::from(i))?),
            None => None,
        };
        Some((first, last))
    }

    pub fn identifier(self, output: &mut [u8; UNIT_WIDTH]) -> Option<&str> {
        let (first, last) = self.names()?;
        let Some(last) = last else {
            return Some(first);
        };
        let mut end = 0_usize;
        for part in [first, "-per-", last] {
            let start = end;
            end = end.checked_add(part.len())?;
            output.get_mut(start..end)?.copy_from_slice(part.as_bytes());
        }
        str::from_utf8(output.get(..end)?).ok()
    }
}

/// Well-formed codes need not designate an assigned or active currency.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Currency([u8; 3]);

impl Currency {
    pub fn parse(input: &[u16]) -> Option<Self> {
        let mut code = [0; 3];
        if input.len() != code.len() {
            return None;
        }
        for (letter, &unit) in code.iter_mut().zip(input) {
            let byte = u8::try_from(unit).ok()?;
            if !byte.is_ascii_alphabetic() {
                return None;
            }
            *letter = byte.to_ascii_uppercase();
        }
        Some(Self(code))
    }

    pub fn code(&self) -> Option<&str> {
        str::from_utf8(&self.0).ok()
    }
}

pub fn available_units() -> Copied<Iter<'static, &'static str>> {
    UNITS.iter().copied()
}

fn index(name: &str) -> Option<u8> {
    u8::try_from(UNITS.binary_search(&name).ok()?).ok()
}
