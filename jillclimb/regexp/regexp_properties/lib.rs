//! Unicode properties accepted in `ECMAScript` regular expression escapes.

#![no_std]
#![forbid(unsafe_code)]

static TABLES: Tables = include!("tables.inc");

/// Maximum ASCII length of a supported expression, excluding the braces.
pub const MAX_EXPRESSION_LEN: usize = TABLES.max_expression_len;

/// Maximum UTF-16 length of a member of a property of strings.
pub const MAX_SEQUENCE_UNITS: usize = 15;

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
}

struct Tables {
    max_expression_len: usize,
    expressions: &'static [(&'static str, u16)],
    first_string: u16,
}
