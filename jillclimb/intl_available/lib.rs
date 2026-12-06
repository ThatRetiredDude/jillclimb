//! Available locales shared by Intl constructors and `supportedLocalesOf`.
#![no_std]
#![forbid(unsafe_code)]

/// Each regional or script-specific locale has an available base
/// language. Both matchers use prefix lookup, so filtering a validated
/// request needs only its canonical primary language.
#[derive(Clone, Copy, Debug)]
pub enum Available {
    English,
    Number,
    Plural,
}

impl Available {
    /// Check a canonical zero-padded ASCII primary language.
    pub fn supports(self, language: [u8; 8]) -> bool {
        let units = language.map(u16::from);
        self.primary(units.split(|unit| *unit == 0).next().unwrap_or_default())
    }

    /// Check a canonical spelling without scanning unbounded extensions.
    pub fn matches(self, canonical: &[u16]) -> bool {
        let head = canonical.get(..8).unwrap_or(canonical);
        self.primary(head.split(|unit| *unit == 0x2d).next().unwrap_or_default())
    }

    fn primary(self, language: &[u16]) -> bool {
        match self {
            Self::English | Self::Number | Self::Plural => language == [0x65, 0x6e],
        }
    }
}
