//! Locale profiles for grapheme, word and sentence boundaries.
#![no_std]
#![forbid(unsafe_code)]

/// These profiles use the default Unicode boundaries and applicable
/// CLDR break rules. They do not enable optional abbreviation
/// suppressions or dictionary-based word breaks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Locale(&'static str);

impl Locale {
    pub const ENGLISH: Self = Self("en");
    pub const GREEK: Self = Self("el");
    pub const JAPANESE: Self = Self("ja");

    const PROFILES: &[Self] = &[
        Self("ar"),
        Self("de"),
        Self::GREEK,
        Self::ENGLISH,
        Self("en-US"),
        Self("es"),
        Self("fr"),
        Self("it"),
        Self::JAPANESE,
        Self("pl"),
        Self("pt"),
        Self("pt-PT"),
        Self("ru"),
        Self("sr"),
        Self("sr-Latn"),
        Self("zh"),
        Self("zh-Hant"),
    ];

    /// Match only a canonical identity, including when restoring a cursor.
    pub fn lookup(units: &[u16]) -> Option<Self> {
        Self::PROFILES.iter().copied().find(|locale| {
            units.len() == locale.0.len() && locale.0.encode_utf16().eq(units.iter().copied())
        })
    }

    pub const fn name(self) -> &'static str {
        self.0
    }
}
