//! Available locales shared by Intl constructors and `supportedLocalesOf`.
#![no_std]
#![forbid(unsafe_code)]

/// Available names have a language (up to eight letters), an optional
/// four-letter script and an optional region of up to three characters.
pub const NAME_WIDTH: usize = 8 + 1 + 4 + 1 + 3;

/// Each regional or script-specific locale has an available base
/// language. Both matchers use prefix lookup, so filtering a validated
/// request needs only its canonical primary language.
#[derive(Clone, Copy, Debug)]
pub enum Available {
    English,
    DateTime,
    Segmenter,
    Collator,
    Number,
    Plural,
    Display,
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
            Self::Segmenter => segment_locale::Locale::lookup(language).is_some(),
            Self::DateTime => date_language::Language::parse(language).is_some(),
            Self::English => language == [0x65, 0x6e],
            Self::Collator => collator_style::Locale::parse(language).is_some(),
            Self::Number => number_locale::Locale::lookup(language).is_some(),
            Self::Plural => plural_rules::Locale::lookup(language).is_some(),
            Self::Display => display_style::Locale::parse(language).is_some(),
        }
    }
}

/// Find the longest available subtag prefix of a canonicalized request.
/// Extensions and variants may be arbitrarily long. No available name
/// contains either, so no search needs to traverse them.
pub fn lookup<T>(canonical: &[u16], exact: impl Fn(&[u16]) -> Option<T>) -> Option<T> {
    for end in (2..=canonical.len().min(NAME_WIDTH)).rev() {
        if canonical.get(end).is_none_or(|unit| *unit == 0x2d)
            && let Some(found) = exact(canonical.get(..end)?)
        {
            return Some(found);
        }
    }
    None
}
