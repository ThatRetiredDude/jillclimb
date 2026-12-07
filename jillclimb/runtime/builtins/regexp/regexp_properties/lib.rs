//! Unicode properties accepted in `ECMAScript` regular expression escapes.

#![no_std]
#![forbid(unsafe_code)]

static TABLES: Tables = include!("tables.inc");

/// Maximum ASCII length of a supported expression, excluding the braces.
pub const MAX_EXPRESSION_LEN: usize = TABLES.max_expression_len;

/// Maximum UTF-16 length of a member of a property of strings.
pub const MAX_SEQUENCE_UNITS: usize = TABLES.max_sequence_units;

/// A resolved property expression. Aliases of the same property compare equal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Property(u16);

impl Property {
    /// Resolve the exact expression between the braces, without Unicode loose matching.
    /// The caller must reject properties of strings outside positive Unicode sets escapes.
    pub fn parse(expression: &str) -> Option<Self> {
        if expression.len() > MAX_EXPRESSION_LEN {
            return None;
        }
        let index = TABLES
            .expressions
            .binary_search_by_key(&expression, |&(name, _)| name)
            .ok()?;
        Some(Self(TABLES.expressions.get(index)?.1))
    }

    pub const fn may_contain_strings(self) -> bool {
        self.0 >= TABLES.first_string
    }

    /// Test a single code point, including a lone surrogate. The caller handles
    /// case folding and negation, whose order depends on the Unicode mode.
    pub fn contains(self, code_point: u32) -> bool {
        let Some(ranges) = TABLES.ranges.get(usize::from(self.0)) else {
            return false;
        };
        let next = ranges.partition_point(|&(_, end)| end < code_point);
        ranges
            .get(next)
            .is_some_and(|&(start, _)| start <= code_point)
    }

    /// Test an entire string of at least two code points, in text order even
    /// when matching backwards. Single code points use [`Self::contains`].
    pub fn contains_sequence(self, text: &[u16], ignore_case: bool) -> bool {
        if !self.may_contain_strings() || text.len() > MAX_SEQUENCE_UNITS {
            return false;
        }
        let Ok(index) = TABLES.sequences.binary_search_by_key(&text, |s| s.units) else {
            return false;
        };
        TABLES.sequences.get(index).is_some_and(|s| {
            (s.property == self.0 || self.0 == TABLES.rgi_emoji) && (ignore_case || !s.case_variant)
        })
    }
}

struct Tables {
    max_expression_len: usize,
    max_sequence_units: usize,
    expressions: &'static [(&'static str, u16)],
    ranges: &'static [&'static [(u32, u32)]],
    sequences: &'static [Sequence],
    first_string: u16,
    rgi_emoji: u16,
}

struct Sequence {
    units: &'static [u16],
    property: u16,
    case_variant: bool,
}
