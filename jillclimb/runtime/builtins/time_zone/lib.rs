//! Named time zone identities for ECMA-402. No host clock or zone database
//! access is required. Transition data is independent of name resolution.
#![no_std]

use core::fmt;

const TABLES: Tables = include!("tables.in");

/// An IANA Zone or Link with the original identifier's case restored.
#[derive(Clone, Copy)]
pub struct Zone(&'static Identity);

impl Zone {
    /// Revision of both tzdb and the token mapping. Increment when either
    /// changes. Snapshots must save this revision with the token.
    pub const VERSION: u32 = 1;
    pub const UTC: Self = TABLES.utc;
    /// Maximum length of any available identifier in ASCII or UTF-16 units.
    pub const WIDTH: usize = TABLES.width;

    /// ASCII-case-insensitive lookup, with a bound derived from tzdb.
    /// Numeric offsets are separate from named time zone identifiers.
    pub fn parse(input: &[u16]) -> Option<Self> {
        if input.is_empty() || input.len() > Self::WIDTH {
            return None;
        }
        let fold =
            |unit: u16| u8::try_from(unit).map_or(unit, |b| u16::from(b.to_ascii_lowercase()));
        let index = TABLES
            .identifiers
            .binary_search_by(|row| {
                row.name
                    .bytes()
                    .map(|b| u16::from(b.to_ascii_lowercase()))
                    .cmp(input.iter().copied().map(fold))
            })
            .ok()?;
        TABLES.identifiers.get(index).map(Self)
    }

    pub const fn name(self) -> &'static str {
        self.0.name
    }

    /// Resolve a Link without crossing country boundaries. All UTC and
    /// GMT aliases resolve to UTC. The result is itself primary.
    pub const fn primary(self) -> Self {
        match self.0.primary {
            Some(zone) => zone,
            None => self,
        }
    }

    pub const fn token(self) -> u16 {
        self.0.token
    }

    /// Accept only tokens belonging to this data and identifier revision.
    pub fn from_token(version: u32, token: u16) -> Option<Self> {
        if version != Self::VERSION {
            return None;
        }
        TABLES.identifiers.get(usize::from(token)).map(Self)
    }
}

impl PartialEq for Zone {
    fn eq(&self, other: &Self) -> bool {
        self.token() == other.token()
    }
}

impl Eq for Zone {}

impl fmt::Debug for Zone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Generated IANA names never need escaping. General str Debug retains
        // a slice bounds panic while searching for characters to escape.
        f.debug_tuple("Zone")
            .field(&format_args!("\"{}\"", self.name()))
            .finish()
    }
}

struct Identity {
    name: &'static str,
    token: u16,
    primary: Option<Zone>,
}

struct Tables {
    identifiers: &'static [Identity],
    primary: &'static [&'static str],
    territories: &'static [([u8; 2], &'static [&'static str])],
    utc: Zone,
    width: usize,
}

/// Unique primary identifiers in lexicographic code unit order.
pub const fn primary_names() -> &'static [&'static str] {
    TABLES.primary
}

/// Unique common time zones of a canonical region. Macroregions and
/// unrecognized codes have no entries in the tzdb country table.
pub fn region_names(region: &[u16]) -> &'static [&'static str] {
    let [first, second] = region else { return &[] };
    let (Ok(a), Ok(b)) = (u8::try_from(*first), u8::try_from(*second)) else {
        return &[];
    };
    let Ok(index) = TABLES
        .territories
        .binary_search_by_key(&[a, b], |&(key, _)| key)
    else {
        return &[];
    };
    TABLES
        .territories
        .get(index)
        .map_or(&[], |&(_, names)| names)
}
