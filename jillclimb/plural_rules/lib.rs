//! CLDR cardinal, ordinal and plural range selection on rounded decimals.
#![no_std]
#![forbid(unsafe_code)]

use core::fmt;

const DATA: Data = include!("tables.in");

/// All literal bounds in the pinned rules are smaller than this value.
/// Every modulus divides it. The generator checks both properties.
const MILLION: u32 = 1_000_000;

/// An exact, canonical locale with bundled plural rules.
#[derive(Clone, Copy)]
pub struct Locale(&'static Language);

impl Locale {
    pub const ENGLISH: Self = DATA.english;

    pub fn lookup(units: &[u16]) -> Option<Self> {
        let index = DATA
            .locales
            .binary_search_by(|locale| locale.name().encode_utf16().cmp(units.iter().copied()))
            .ok()?;
        DATA.locales.get(index).copied()
    }

    pub const fn name(self) -> &'static str {
        self.0.name
    }

    pub const fn categories(self, kind: Kind) -> &'static [Category] {
        self.rules(kind).categories
    }

    /// `digits` are normalized ASCII, with the first digit at `exponent`.
    /// `fraction` includes displayed trailing zeros. For compact numbers
    /// these describe the expanded value and `compact` gives the scale.
    pub fn select<D>(
        self,
        kind: Kind,
        digits: &[D],
        exponent: i32,
        fraction: u16,
        compact: u32,
    ) -> Category
    where
        D: Copy + Into<u16>,
    {
        let operands = Operands::new(digits, exponent, fraction, compact);
        for clause in self.rules(kind).clauses {
            if clause.tests.iter().all(|test| test.accepts(&operands)) {
                return clause.category;
            }
        }
        Category::Other
    }

    /// Call only for endpoints with distinct formatted strings. CLDR
    /// supplies cardinal tables and defaults an unlisted pair to its end.
    pub fn range(self, kind: Kind, start: Category, end: Category) -> Category {
        if kind == Kind::Ordinal {
            return Category::Other;
        }
        for &(left, right, result) in self.0.ranges {
            if start == left && end == right {
                return result;
            }
        }
        end
    }

    const fn rules(self, kind: Kind) -> &'static Rules {
        match kind {
            Kind::Cardinal => self.0.cardinal,
            Kind::Ordinal => self.0.ordinal,
        }
    }
}

impl Default for Locale {
    fn default() -> Self {
        Self::ENGLISH
    }
}

impl PartialEq for Locale {
    fn eq(&self, other: &Self) -> bool {
        self.name() == other.name()
    }
}

impl Eq for Locale {}

impl fmt::Debug for Locale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Kind {
    #[default]
    Cardinal,
    Ordinal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Category {
    Zero,
    One,
    Two,
    Few,
    Many,
    Other,
}

impl Category {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Zero => "zero",
            Self::One => "one",
            Self::Two => "two",
            Self::Few => "few",
            Self::Many => "many",
            Self::Other => "other",
        }
    }
}

struct Data {
    english: Locale,
    locales: &'static [Locale],
}

struct Language {
    name: &'static str,
    cardinal: &'static Rules,
    ordinal: &'static Rules,
    ranges: &'static [(Category, Category, Category)],
}

struct Rules {
    categories: &'static [Category],
    clauses: &'static [Clause],
}

struct Clause {
    category: Category,
    tests: &'static [Relation],
}

struct Relation {
    operand: Operand,
    modulus: u32,
    negated: bool,
    values: &'static [(u32, u32)],
}

impl Relation {
    fn accepts(&self, operands: &Operands) -> bool {
        // LDML "=" is integer range membership, including after modulus.
        // A nonzero fractional part survives every integer modulus.
        let value = match self.operand {
            Operand::N if operands.f != 0 => return self.negated,
            Operand::N | Operand::I => operands.i,
            Operand::F => operands.f,
            Operand::T => operands.t,
            Operand::V => operands.v,
            Operand::E => operands.e,
        };
        // Zero represents an absent modulus.
        let value = value.checked_rem(self.modulus).unwrap_or(value);
        for &(low, high) in self.values {
            if (low..=high).contains(&value) {
                return !self.negated;
            }
        }
        self.negated
    }
}

enum Operand {
    N,
    I,
    F,
    T,
    V,
    E,
}

/// Preserve exact small values and encode large values as one million
/// plus their residue. This preserves every pinned comparison, even for
/// integer spellings much longer than a machine word.
struct Operands {
    i: u32,
    f: u32,
    t: u32,
    v: u32,
    e: u32,
}

impl Operands {
    fn new<D>(digits: &[D], exponent: i32, fraction: u16, compact: u32) -> Self
    where
        D: Copy + Into<u16>,
    {
        let digit = |position: i32| {
            let offset = i64::from(exponent).saturating_sub(i64::from(position));
            let Ok(offset) = usize::try_from(offset) else {
                return 0;
            };
            let Some(unit) = digits.get(offset) else {
                return 0;
            };
            u32::from((*unit).into()).saturating_sub(u32::from(b'0'))
        };
        let mut i = 0_u32;
        for position in (0..6).rev() {
            i = i.saturating_mul(10).saturating_add(digit(position));
        }
        if exponent >= 6 {
            i = i.saturating_add(MILLION);
        }
        let mut f = 0_u32;
        let mut t = 0;
        for position in 1..=fraction {
            let next = digit(i32::from(position).saturating_neg());
            f = f.saturating_mul(10).saturating_add(next);
            if f >= MILLION {
                f = MILLION.saturating_add(f.rem_euclid(MILLION));
            }
            if next != 0 {
                t = f;
            }
        }
        Self {
            i,
            f,
            t,
            v: u32::from(fraction),
            e: compact,
        }
    }
}
