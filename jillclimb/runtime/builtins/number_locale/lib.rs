//! Canonical locale identities for resolved number formatters.
#![no_std]

use jillclimb_numbering_system::System;

const KEY: &str = "-u-nu-";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Locale {
    German,
    #[default]
    English,
    IndianEnglish,
    AmericanEnglish,
    Spanish,
    Hindi,
    Japanese,
    Korean,
    Polish,
    Portuguese,
    EuropeanPortuguese,
    Serbian,
    LatinSerbian,
    Chinese,
    TraditionalChinese,
    Taiwan,
    Arabic,
    SaudiArabic,
    SouthSudaneseArabic,
    Turkish,
}

impl Locale {
    pub const ALL: &'static [Self] = &[
        Self::Arabic,
        Self::SaudiArabic,
        Self::SouthSudaneseArabic,
        Self::German,
        Self::English,
        Self::IndianEnglish,
        Self::AmericanEnglish,
        Self::Spanish,
        Self::Hindi,
        Self::Japanese,
        Self::Korean,
        Self::Polish,
        Self::Portuguese,
        Self::EuropeanPortuguese,
        Self::Serbian,
        Self::LatinSerbian,
        Self::Turkish,
        Self::Chinese,
        Self::TraditionalChinese,
        Self::Taiwan,
    ];

    /// Maximum UTF-16 length of a supported locale with its optional
    /// numbering-system extension. All identifiers are ASCII.
    pub const WIDTH: usize = {
        let mut names = Self::ALL;
        let mut width = 0;
        while let Some((locale, rest)) = names.split_first() {
            let size = locale.name().len();
            if size > width {
                width = size;
            }
            names = rest;
        }
        width + KEY.len() + System::WIDTH
    };

    pub const fn name(self) -> &'static str {
        match self {
            Self::Arabic => "ar",
            Self::SaudiArabic => "ar-SA",
            Self::SouthSudaneseArabic => "ar-SS",
            Self::German => "de",
            Self::English => "en",
            Self::IndianEnglish => "en-IN",
            Self::AmericanEnglish => "en-US",
            Self::Spanish => "es",
            Self::Hindi => "hi",
            Self::Japanese => "ja",
            Self::Korean => "ko",
            Self::Polish => "pl",
            Self::Portuguese => "pt",
            Self::EuropeanPortuguese => "pt-PT",
            Self::Serbian => "sr",
            Self::LatinSerbian => "sr-Latn",
            Self::Turkish => "tr",
            Self::Chinese => "zh",
            Self::TraditionalChinese => "zh-Hant",
            Self::Taiwan => "zh-TW",
        }
    }

    /// A supported extension takes precedence over the locale default.
    /// The CLDR table generator checks each default against the LDML.
    pub const fn system(self, extension: Option<System>) -> System {
        if let Some(requested) = extension {
            requested
        } else if matches!(self, Self::SaudiArabic | Self::SouthSudaneseArabic) {
            System::Arab
        } else {
            System::Latn
        }
    }

    /// Include a numbering system only when the requested extension
    /// survives option resolution.
    pub fn units(self, extension: Option<System>) -> impl Iterator<Item = u16> {
        let (key, value) = match extension {
            Some(system) => (KEY, system.name()),
            None => ("", ""),
        };
        self.name()
            .encode_utf16()
            .chain(key.encode_utf16())
            .chain(value.encode_utf16())
    }

    /// Write the complete resolved name, leaving short buffers unchanged.
    pub fn spell(self, extension: Option<System>, out: &mut [u16]) -> Option<&[u16]> {
        let len = self
            .units(extension)
            .try_fold(0_usize, |len, _| len.checked_add(1))?;
        let text = out.get_mut(..len)?;
        for (slot, unit) in text.iter_mut().zip(self.units(extension)) {
            *slot = unit;
        }
        Some(text)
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

/// A generated table for each distinct CLDR pattern family. The compiler
/// requires every generator to supply the same language and script keys.
pub struct Families<T> {
    pub ar: T,
    pub ar_sa: T,
    pub ar_ss: T,
    pub de: T,
    pub en: T,
    pub en_in: T,
    pub es: T,
    pub hi: T,
    pub ja: T,
    pub ko: T,
    pub pl: T,
    pub pt: T,
    pub pt_pt: T,
    pub sr: T,
    pub sr_latn: T,
    pub tr: T,
    pub zh: T,
    pub zh_hant: T,
}

impl<T> Families<T> {
    /// US English and Taiwanese Chinese retain their resolved locale names
    /// while inheriting the English and traditional Chinese patterns.
    pub const fn get(&self, locale: Locale) -> &T {
        match locale {
            Locale::Arabic => &self.ar,
            Locale::SaudiArabic => &self.ar_sa,
            Locale::SouthSudaneseArabic => &self.ar_ss,
            Locale::German => &self.de,
            Locale::English | Locale::AmericanEnglish => &self.en,
            Locale::IndianEnglish => &self.en_in,
            Locale::Spanish => &self.es,
            Locale::Hindi => &self.hi,
            Locale::Japanese => &self.ja,
            Locale::Korean => &self.ko,
            Locale::Polish => &self.pl,
            Locale::Portuguese => &self.pt,
            Locale::EuropeanPortuguese => &self.pt_pt,
            Locale::Serbian => &self.sr,
            Locale::LatinSerbian => &self.sr_latn,
            Locale::Turkish => &self.tr,
            Locale::Chinese => &self.zh,
            Locale::TraditionalChinese | Locale::Taiwan => &self.zh_hant,
        }
    }
}
