//! Immutable number patterns and labels from the pinned CLDR release.
#![no_std]

use core::iter::Copied;
use core::slice::Iter;

use jillclimb_number_locale::{Families, Locale};
use jillclimb_plural_rules::Category;

const TABLES: &Tables = &include!("tables.in");

/// Maximum UTF-8 storage needed to compose a numerator and denominator.
pub const LABEL_WIDTH: usize = TABLES.width;

/// ECMA-402 `AvailableCanonicalCurrencies`. Enumerate the sorted formatting
/// records with an English display name, including historical currencies.
pub const CANONICAL_CURRENCIES: &[&str] = TABLES.canonical;

pub struct Table {
    pub plural: &'static [u16],
    pub systems: &'static [&'static str],
    pub decimal: &'static str,
    pub group: &'static str,
    pub nan: &'static str,
    pub approx: &'static str,
    pub range: &'static str,
    pub spaced_range: &'static str,
    pub percent: PercentPlacement,
    pub name_space: &'static str,
    pub secondary: usize,
    pub minimum: usize,
    pub latn: Symbols,
    pub arab: Symbols,
    pub arabext: Symbols,
    short: &'static [Compact],
    long: &'static [Compact],
    currencies: &'static [Currency],
    units: &'static [Unit],
}

impl Table {
    pub const fn get(locale: Locale) -> &'static Self {
        TABLES.families.get(locale)
    }

    pub fn currency(&self, code: &str) -> Option<&'static Currency> {
        let index = self
            .currencies
            .binary_search_by_key(&code, |c| c.code)
            .ok()?;
        self.currencies.get(index)
    }

    /// Some complete ratios have their own patterns, such as "mph".
    pub fn unit(&self, name: &str) -> Option<&'static Unit> {
        let index = self.units.binary_search_by_key(&name, |u| u.name).ok()?;
        self.units.get(index)
    }

    /// Extend the largest available scale for arbitrarily large integers.
    pub fn compact(&self, magnitude: i32, long: bool) -> Option<CompactScale> {
        let rows = if long { self.long } else { self.short };
        let initial = rows.iter().rev().find(|scale| scale.first <= magnitude)?;
        Some(CompactScale { rows, initial })
    }
}

/// The selected power always has at least one row in these patterns.
#[derive(Clone, Copy)]
pub struct CompactScale {
    rows: &'static [Compact],
    initial: &'static Compact,
}

impl CompactScale {
    pub const fn power(self) -> i32 {
        self.initial.power
    }

    /// Directed rounding can place the coefficient below the first row
    /// for this power. In that case retain that first row.
    pub fn rounded(self, exponent: i32) -> &'static Compact {
        let magnitude = exponent.saturating_add(self.power());
        let mut selected = self.initial;
        for row in self.rows.iter().rev() {
            if row.power == self.power() {
                selected = row;
                if row.first <= magnitude {
                    break;
                }
            }
        }
        selected
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct Compact {
    // The first decimal magnitude selecting this row may exceed its exponent.
    first: i32,
    pub power: i32,
    forms: Forms<&'static str>,
}

impl Compact {
    pub fn label(&self, category: Category) -> &'static str {
        self.forms.get(category)
    }

    pub const fn varies(&self) -> bool {
        !self.forms.more.is_empty()
    }
}

pub struct CurrencyPattern {
    pub placement: Placement,
    pub secondary: usize,
    pub unsigned: &'static str,
    pub plus: Label,
    pub negative: Negative,
}

pub enum Negative {
    Minus(Label),
    Parentheses(&'static str),
}

/// Each pattern combines adjacent direction marks into a literal.
pub struct Symbols {
    pub minus: Label,
    pub plus: Label,
    pub percent: Label,
    pub percent_sign: &'static str,
    pub exponential: &'static str,
    pub standard: &'static CurrencyPattern,
    pub accounting: &'static CurrencyPattern,
    pub compact: &'static CurrencyPattern,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Placement {
    Prefix,
    SpacedPrefix,
    Suffix,
    SpacedSuffix,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum PercentPlacement {
    Prefix,
    Suffix,
    SpacedSuffix,
}

pub struct Currency {
    code: &'static str,
    pub digits: u8,
    pub symbol: &'static str,
    pub narrow: &'static str,
    forms: Forms<&'static str>,
    /// A translated name can be absent even when fraction digits are known.
    pub display: Option<&'static str>,
}

impl Currency {
    pub fn get(code: &str) -> Option<&'static Self> {
        Table::get(Locale::English).currency(code)
    }

    pub fn name(&self, category: Category) -> &'static str {
        self.forms.get(category)
    }

    pub const fn varies(&self) -> bool {
        !self.forms.more.is_empty()
    }
}

pub struct Unit {
    name: &'static str,
    pub short: Patterns,
    pub narrow: Patterns,
    pub long: Patterns,
}

pub struct Patterns {
    forms: Forms<Label>,
    pub per: Label,
}

impl Patterns {
    pub fn label(&self, category: Category) -> Label {
        self.forms.get(category)
    }
}

/// A localized value and the plural categories that override its default.
/// Generated tables include each differing category at most once.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Forms<T: 'static> {
    pub other: T,
    pub more: &'static [(Category, T)],
}

impl<T: Copy> Forms<T> {
    pub fn get(&self, category: Category) -> T {
        for &(key, value) in self.more {
            if key == category {
                return value;
            }
        }
        self.other
    }
}

/// A pattern split at its numeric placeholder, including spacing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Label {
    pub before: &'static str,
    pub after: &'static str,
}

struct Tables {
    active: &'static [&'static str],
    canonical: &'static [&'static str],
    width: usize,
    families: Families<Table>,
}

/// Currencies with an open-ended tender record in the pinned data.
/// This list is independent of the wall clock.
pub fn available_currencies() -> Copied<Iter<'static, &'static str>> {
    TABLES.active.iter().copied()
}
