//! Installed locales and resolved options for `Intl.DisplayNames`.
#![no_std]

macro_rules! choices {
    ($ty:ident { $($variant:ident => $name:literal),+ }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum $ty { $($variant),+ }

        impl $ty {
            pub const fn name(self) -> &'static str {
                match self { $(Self::$variant => $name,)+ }
            }

            pub fn parse(input: &[u16]) -> Option<Self> {
                jillclimb_intl_choice::exact(input, &[$(Self::$variant,)+], Self::name)
            }
        }
    };
}

/// Only the language type carries a language display preference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Settings {
    pub locale: Locale,
    pub kind: Kind,
    pub style: Style,
    pub fallback: Fallback,
}

impl Settings {
    /// Each locale has two fallback groups of three eight-kind style groups.
    pub const fn token(self) -> u8 {
        let locale: u8 = match self.locale {
            Locale::English => 0,
            Locale::Arabic => 48,
            Locale::Spanish => 96,
            Locale::French => 144,
            Locale::AmericanEnglish => 192,
        };
        let kind = match self.kind {
            Kind::Language(LanguageDisplay::Dialect) => 0,
            Kind::Language(LanguageDisplay::Standard) => 1,
            Kind::Region => 2,
            Kind::Script => 3,
            Kind::Currency => 4,
            Kind::Calendar => 5,
            Kind::DateTimeField => 6,
        };
        let style = match self.style {
            Style::Long => 0,
            Style::Short => 8,
            Style::Narrow => 16,
        };
        let fallback = match self.fallback {
            Fallback::Code => 0,
            Fallback::None => 24,
        };
        locale.saturating_add(fallback).saturating_add(style) | kind
    }

    pub const fn from_token(token: u8) -> Option<Self> {
        let locale = match token.div_euclid(48) {
            0 => Locale::English,
            1 => Locale::Arabic,
            2 => Locale::Spanish,
            3 => Locale::French,
            4 => Locale::AmericanEnglish,
            _ => return None,
        };
        let kind = match token & 7 {
            0 => Kind::Language(LanguageDisplay::Dialect),
            1 => Kind::Language(LanguageDisplay::Standard),
            2 => Kind::Region,
            3 => Kind::Script,
            4 => Kind::Currency,
            5 => Kind::Calendar,
            6 => Kind::DateTimeField,
            _ => return None,
        };
        let style = match token.rem_euclid(24) {
            0..=7 => Style::Long,
            8..=15 => Style::Short,
            _ => Style::Narrow,
        };
        let fallback = if token.rem_euclid(48) < 24 {
            Fallback::Code
        } else {
            Fallback::None
        };
        Some(Self {
            locale,
            kind,
            style,
            fallback,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Language(LanguageDisplay),
    Region,
    Script,
    Currency,
    Calendar,
    DateTimeField,
}

impl Kind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Language(_) => "language",
            Self::Region => "region",
            Self::Script => "script",
            Self::Currency => "currency",
            Self::Calendar => "calendar",
            Self::DateTimeField => "dateTimeField",
        }
    }

    pub fn parse(input: &[u16]) -> Option<Self> {
        let choices = &[
            Self::Language(LanguageDisplay::Dialect),
            Self::Region,
            Self::Script,
            Self::Currency,
            Self::Calendar,
            Self::DateTimeField,
        ];
        jillclimb_intl_choice::exact(input, choices, Self::name)
    }
}

choices!(Style {Long => "long", Short => "short", Narrow => "narrow"});
choices!(Fallback {Code => "code", None => "none"});
choices!(LanguageDisplay {Dialect => "dialect", Standard => "standard"});
choices!(Locale {English => "en", AmericanEnglish => "en-US", Arabic => "ar", Spanish => "es", French => "fr"});
