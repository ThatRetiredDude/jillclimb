//! Named time zone identities for ECMA-402. No host clock or zone database
//! access is required. Transition data is independent of name resolution.
#![no_std]

use core::fmt;

// Closed discriminants keep handles compact. Literal indices into fixed-size
// arrays make lookup exhaustive even in core-only builds without unwinding.
macro_rules! table_keys {
    ($ty:ident, $idx:ident, $scope:vis fn select; $($zone:ident = $pos:literal,)+) => {
        #[repr(u16)]
        #[derive(Clone, Copy, Eq, PartialEq)]
        enum $idx {
            $($zone = $pos,)+
        }

        impl $ty {
            /// Select the matching row from a complete table.
            $scope const fn select<T>(self, rows: &[T; Self::COUNT]) -> &T {
                // The discriminant range lets optimized builds replace the
                // large switch with direct addressing.
                let position = match self.0 {
                    $($idx::$zone => $pos,)+
                };
                if let Some((_, [row, ..])) = rows.split_at_checked(position) {
                    return row;
                }
                match self.0 {
                    $($idx::$zone => &rows[$pos],)+
                }
            }
        }
    };
}

macro_rules! zones {
    ($($zone:ident = $token:literal,)+) => {
        table_keys!(Zone, Index, fn select; $($zone = $token,)+);
        impl Zone {
            pub const fn token(self) -> u16 {
                match self.0 {
                    $(Index::$zone => $token,)+
                }
            }
        }
    };
}

macro_rules! primaries {
    ($($zone:ident = $pos:literal,)+) => {
        table_keys!(Primary, Resolved, pub fn select; $($zone = $pos,)+);
        impl Primary {
            pub const fn zone(self) -> Zone {
                match self.0 {
                    $(Resolved::$zone => Zone(Index::$zone),)+
                }
            }
        }
    };
}

include!("tables.in");

/// An IANA Zone or Link with the original identifier's case restored.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Zone(Index);

impl Zone {
    /// Number of available named identifiers, including links.
    pub const COUNT: usize = COUNT;
    /// Revision of both tzdb and the token mapping. Increment when either
    /// changes. Snapshots must save this revision with the token.
    pub const VERSION: u32 = 2;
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
        TABLES.identifiers.get(index).map(|row| row.zone)
    }

    pub const fn name(self) -> &'static str {
        self.select(TABLES.identifiers).name
    }

    /// Resolve a Link without crossing country boundaries. All UTC and
    /// GMT aliases resolve to UTC. The result is itself primary.
    pub const fn primary(self) -> Primary {
        self.select(TABLES.identifiers).primary
    }

    /// Accept only tokens belonging to this data and identifier revision.
    pub fn from_token(version: u32, token: u16) -> Option<Self> {
        if version != Self::VERSION {
            return None;
        }
        TABLES
            .identifiers
            .get(usize::from(token))
            .map(|row| row.zone)
    }
}

impl fmt::Debug for Zone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Generated IANA names never need escaping. General str Debug retains
        // a slice bounds panic while searching for characters to escape.
        f.debug_tuple("Zone")
            .field(&format_args!("\"{}\"", self.name()))
            .finish()
    }
}

/// A resolved identity for historical offsets and localized names. A Link
/// retains its requested spelling as a Zone but cannot select these rows.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Primary(Resolved);

impl Primary {
    pub const COUNT: usize = PRIMARY_COUNT;

    pub const fn name(self) -> &'static str {
        self.zone().name()
    }
}

impl fmt::Debug for Primary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Primary").field(&self.zone()).finish()
    }
}

struct Identity {
    name: &'static str,
    zone: Zone,
    primary: Primary,
}

struct Tables {
    identifiers: &'static [Identity; COUNT],
    primary: &'static [&'static str; PRIMARY_COUNT],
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
