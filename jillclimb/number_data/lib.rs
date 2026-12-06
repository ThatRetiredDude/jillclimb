//! English number formatting data from the pinned CLDR release.
#![no_std]
#![forbid(unsafe_code)]

use core::iter::Copied;
use core::slice::Iter;

const TABLES: Tables = include!("tables.in");

/// Upper bound in UTF-8 bytes for two unit labels joined by " per ".
pub const LABEL_WIDTH: usize = TABLES.width;

pub struct Currency {
    code: &'static str,
    pub digits: u8,
    pub symbol: &'static str,
    pub narrow: &'static str,
    pub one: &'static str,
    pub other: &'static str,
    pub display: &'static str,
}

impl Currency {
    pub fn get(code: &str) -> Option<&'static Self> {
        let index = TABLES
            .currencies
            .binary_search_by_key(&code, |c| c.code)
            .ok()?;
        TABLES.currencies.get(index)
    }
}

pub struct Unit {
    name: &'static str,
    pub short: Patterns,
    pub narrow: Patterns,
    pub long: Patterns,
}

impl Unit {
    /// Some complete ratios have patterns of their own, such as "mph".
    pub fn get(name: &str) -> Option<&'static Self> {
        let index = TABLES.units.binary_search_by_key(&name, |u| u.name).ok()?;
        TABLES.units.get(index)
    }
}

/// Suffixes including spacing. All three follow the number in English.
pub struct Patterns {
    pub one: &'static str,
    pub other: &'static str,
    pub per: Option<&'static str>,
}

struct Tables {
    currencies: &'static [Currency],
    active: &'static [&'static str],
    units: &'static [Unit],
    width: usize,
}

/// Currencies with an open-ended tender record in the pinned data.
/// This list is independent of the wall clock.
pub fn available_currencies() -> Copied<Iter<'static, &'static str>> {
    TABLES.active.iter().copied()
}
