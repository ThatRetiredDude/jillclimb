//! Canonical locale identities for resolved number formatters.
#![no_std]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Locale {
    German,
    #[default]
    English,
    IndianEnglish,
    AmericanEnglish,
    Spanish,
    Japanese,
    Korean,
    Portuguese,
    EuropeanPortuguese,
    Chinese,
    TraditionalChinese,
    Taiwan,
}

impl Locale {
    pub const ALL: &'static [Self] = &[
        Self::German,
        Self::English,
        Self::IndianEnglish,
        Self::AmericanEnglish,
        Self::Spanish,
        Self::Japanese,
        Self::Korean,
        Self::Portuguese,
        Self::EuropeanPortuguese,
        Self::Chinese,
        Self::TraditionalChinese,
        Self::Taiwan,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::German => "de",
            Self::English => "en",
            Self::IndianEnglish => "en-IN",
            Self::AmericanEnglish => "en-US",
            Self::Spanish => "es",
            Self::Japanese => "ja",
            Self::Korean => "ko",
            Self::Portuguese => "pt",
            Self::EuropeanPortuguese => "pt-PT",
            Self::Chinese => "zh",
            Self::TraditionalChinese => "zh-Hant",
            Self::Taiwan => "zh-TW",
        }
    }

    /// Accept only an exact canonical spelling. The caller resolves
    /// language tags and excludes extensions before lookup.
    pub fn lookup(units: &[u16]) -> Option<Self> {
        for &locale in Self::ALL {
            let name = locale.name();
            if units.len() == name.len() && name.encode_utf16().eq(units.iter().copied()) {
                return Some(locale);
            }
        }
        None
    }
}
