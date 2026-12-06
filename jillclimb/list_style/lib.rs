//! ECMA-402 list patterns for the bundled CLDR locales.

#![no_std]
#![forbid(unsafe_code)]

pub use number_locale::Locale;

const TABLES: &Tables = &include!("tables.in");

/// Resolved options shared by list formatting and its parts.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Format {
    locale: Locale,
    kind: Type,
    style: Style,
}

impl Format {
    pub const fn new(kind: Type, style: Style) -> Self {
        Self {
            locale: Locale::English,
            kind,
            style,
        }
    }

    #[must_use]
    pub const fn with_locale(self, locale: Locale) -> Self {
        Self { locale, ..self }
    }

    pub const fn locale(self) -> Locale {
        self.locale
    }

    pub const fn kind(self) -> Type {
        self.kind
    }

    pub const fn style(self) -> Style {
        self.style
    }

    /// The literal preceding the element at `index`. Adjacent placeholders
    /// have no literal part. Empty elements are the caller's to preserve.
    pub const fn separator(self, count: usize, index: usize) -> Option<&'static str> {
        if index == 0 || index >= count {
            return None;
        }
        let &[start, middle, end, pair] = self.pattern();
        let separator = if count == 2 {
            pair
        } else if index == 1 {
            start
        } else if index == count.saturating_sub(1) {
            end
        } else {
            middle
        };
        if separator.is_empty() {
            None
        } else {
            Some(separator)
        }
    }

    const fn pattern(self) -> &'static Pattern {
        let [and, or, unit] = match self.locale {
            Locale::German => &TABLES.de,
            Locale::English | Locale::AmericanEnglish => &TABLES.en,
            Locale::Spanish => &TABLES.es,
            Locale::IndianEnglish => &TABLES.en_in,
            Locale::Japanese => &TABLES.ja,
            Locale::Korean => &TABLES.ko,
            Locale::Portuguese => &TABLES.pt,
            Locale::EuropeanPortuguese => &TABLES.pt_pt,
            Locale::Chinese => &TABLES.zh,
            Locale::TraditionalChinese | Locale::Taiwan => &TABLES.zh_hant,
        };
        let [long, short, narrow] = match self.kind {
            Type::Conjunction => and,
            Type::Disjunction => or,
            Type::Unit => unit,
        };
        match self.style {
            Style::Long => long,
            Style::Short => short,
            Style::Narrow => narrow,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Type {
    #[default]
    Conjunction,
    Disjunction,
    Unit,
}

impl Type {
    /// Stable token used by the snapshot codec.
    pub const fn tag(self) -> u8 {
        match self {
            Self::Conjunction => 0,
            Self::Disjunction => 1,
            Self::Unit => 2,
        }
    }

    pub const fn from_tag(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Conjunction),
            1 => Some(Self::Disjunction),
            2 => Some(Self::Unit),
            _ => None,
        }
    }

    pub fn parse(units: &[u16]) -> Option<Self> {
        [Self::Conjunction, Self::Disjunction, Self::Unit]
            .into_iter()
            .find(|kind| kind.name().encode_utf16().eq(units.iter().copied()))
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Conjunction => "conjunction",
            Self::Disjunction => "disjunction",
            Self::Unit => "unit",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Style {
    #[default]
    Long,
    Short,
    Narrow,
}

impl Style {
    /// Stable token used by the snapshot codec.
    pub const fn tag(self) -> u8 {
        match self {
            Self::Long => 0,
            Self::Short => 1,
            Self::Narrow => 2,
        }
    }

    pub const fn from_tag(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Long),
            1 => Some(Self::Short),
            2 => Some(Self::Narrow),
            _ => None,
        }
    }

    pub fn parse(units: &[u16]) -> Option<Self> {
        [Self::Long, Self::Short, Self::Narrow]
            .into_iter()
            .find(|style| style.name().encode_utf16().eq(units.iter().copied()))
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Long => "long",
            Self::Short => "short",
            Self::Narrow => "narrow",
        }
    }

    /// English uses the same unit separator in every list position.
    pub const fn unit_separator(self) -> &'static str {
        let &[_, _, _, pair] = Format::new(Type::Unit, self).pattern();
        pair
    }
}

type Pattern = [&'static str; 4];
type Patterns = [[Pattern; 3]; 3];

struct Tables {
    de: Patterns,
    en: Patterns,
    en_in: Patterns,
    es: Patterns,
    ja: Patterns,
    ko: Patterns,
    pt: Patterns,
    pt_pt: Patterns,
    zh: Patterns,
    zh_hant: Patterns,
}
