//! Immutable number patterns and labels from the pinned CLDR release.
#![no_std]
#![forbid(unsafe_code)]

use core::iter::Copied;
use core::slice::Iter;

use number_locale::Locale;
use plural_rules::Category;

const TABLES: &Tables = &include!("tables.in");

/// Maximum UTF-8 storage needed to compose a numerator and denominator.
pub const LABEL_WIDTH: usize = TABLES.width;

pub struct Table {
    pub plural: &'static [u16],
    pub decimal: &'static str,
    pub group: &'static str,
    pub nan: &'static str,
    pub approx: &'static str,
    pub range: &'static str,
    pub spaced_range: &'static str,
    pub percent_space: &'static str,
    pub name_space: &'static str,
    pub secondary: usize,
    pub minimum: usize,
    pub standard: CurrencyPattern,
    pub accounting: CurrencyPattern,
    pub arabic: CurrencyPattern,
    pub arab: Signs,
    pub arabext: Signs,
    short: &'static [Compact],
    long: &'static [Compact],
    currencies: &'static [Currency],
    units: &'static [Unit],
}

impl Table {
    pub const fn get(locale: Locale) -> &'static Self {
        match locale {
            Locale::German => &TABLES.de,
            Locale::English | Locale::AmericanEnglish => &TABLES.en,
            Locale::Spanish => &TABLES.es,
            Locale::IndianEnglish => &TABLES.en_in,
            Locale::Japanese => &TABLES.ja,
            Locale::Korean => &TABLES.ko,
            Locale::Portuguese => &TABLES.pt,
            Locale::EuropeanPortuguese => &TABLES.pt_pt,
            Locale::Chinese => &TABLES.zh,
            Locale::TraditionalChinese | Locale::Taiwan => &TABLES.zh_hant,
        }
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
    pub fn compact(&self, magnitude: i32, long: bool) -> Option<&'static Compact> {
        let scales = if long { self.long } else { self.short };
        scales.iter().rev().find(|scale| scale.first <= magnitude)
    }

    /// Select a label for the rounded coefficient without changing its scale.
    /// Directed rounding can place it below the first row with this power.
    pub fn compact_label(
        &self,
        power: i32,
        magnitude: i32,
        long: bool,
    ) -> Option<&'static Compact> {
        let scales = if long { self.long } else { self.short };
        let mut selected = None;
        for row in scales.iter().rev() {
            if row.power == power {
                selected = Some(row);
                if row.first <= magnitude {
                    break;
                }
            }
        }
        selected
    }
}

pub struct Compact {
    // The first decimal magnitude selecting this row may exceed its exponent.
    pub first: i32,
    pub power: i32,
    pub one: &'static str,
    pub other: &'static str,
}

impl Compact {
    pub fn label(&self, category: Category) -> &'static str {
        singular(category, self.one, self.other)
    }

    pub fn varies(&self) -> bool {
        self.one != self.other
    }
}

pub struct CurrencyPattern {
    pub placement: Placement,
    pub parentheses: bool,
    pub secondary: usize,
}

/// Directional literals surrounding the sign of a number or exponent.
pub struct Signs {
    pub minus: Label,
    pub plus: Label,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Placement {
    Prefix,
    SpacedPrefix,
    Suffix,
}

pub struct Currency {
    code: &'static str,
    pub digits: u8,
    pub symbol: &'static str,
    pub narrow: &'static str,
    pub one: &'static str,
    pub other: &'static str,
    /// A translated name can be absent even when fraction digits are known.
    pub display: Option<&'static str>,
}

impl Currency {
    pub fn get(code: &str) -> Option<&'static Self> {
        TABLES.en.currency(code)
    }

    pub fn name(&self, category: Category) -> &'static str {
        singular(category, self.one, self.other)
    }

    pub fn varies(&self) -> bool {
        self.one != self.other
    }
}

pub struct Unit {
    name: &'static str,
    pub short: Patterns,
    pub narrow: Patterns,
    pub long: Patterns,
}

pub struct Patterns {
    pub one: Label,
    pub other: Label,
    pub per: Label,
}

impl Patterns {
    pub fn label(&self, category: Category) -> Label {
        singular(category, self.one, self.other)
    }
}

/// A localized value and the plural categories that override its default.
/// Generated tables include each differing category at most once.
#[derive(Clone, Copy, Debug)]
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
    width: usize,
    de: Table,
    en: Table,
    en_in: Table,
    es: Table,
    ja: Table,
    ko: Table,
    pt: Table,
    pt_pt: Table,
    zh: Table,
    zh_hant: Table,
}

// TODO(anp) Use Forms when the label generator emits additional categories.
fn singular<T>(category: Category, one: T, other: T) -> T {
    if category == Category::One {
        one
    } else {
        other
    }
}

/// Currencies with an open-ended tender record in the pinned data.
/// This list is independent of the wall clock.
pub fn available_currencies() -> Copied<Iter<'static, &'static str>> {
    TABLES.active.iter().copied()
}
