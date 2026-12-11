//! Installed date locales. Constructor lookup, locale filtering and
//! snapshot verification share the same canonical base names.

#![no_std]

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Language {
    #[default]
    English,
    German,
    AustrianGerman,
    French,
    Japanese,
    Chinese,
    Arabic,
    EgyptianArabic,
    Hindi,
    Italian,
    Korean,
}

impl Language {
    pub const ALL: &[Self] = &[
        Self::English,
        Self::German,
        Self::AustrianGerman,
        Self::French,
        Self::Japanese,
        Self::Chinese,
        Self::Arabic,
        Self::EgyptianArabic,
        Self::Hindi,
        Self::Italian,
        Self::Korean,
    ];

    pub const MAX_UNITS: usize = "de-AT".len();

    pub const fn name(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::German => "de",
            Self::AustrianGerman => "de-AT",
            Self::French => "fr",
            Self::Japanese => "ja",
            Self::Chinese => "zh",
            Self::Arabic => "ar",
            Self::EgyptianArabic => "ar-EG",
            Self::Hindi => "hi",
            Self::Italian => "it",
            Self::Korean => "ko",
        }
    }

    /// Only exact canonical names can occur in retained formatter records.
    pub fn parse(units: &[u16]) -> Option<Self> {
        Self::ALL.iter().copied().find(|language| {
            let name = language.name();
            name.len() == units.len() && units.iter().copied().eq(name.encode_utf16())
        })
    }

    pub const fn year_first(self) -> bool {
        matches!(self, Self::Japanese | Self::Chinese | Self::Korean)
    }
}
