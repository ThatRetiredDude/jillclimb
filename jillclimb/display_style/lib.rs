//! Installed locales and resolved options for `Intl.DisplayNames`.
#![forbid(unsafe_code)]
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
                $(if input.iter().copied().eq($name.encode_utf16()) {
                    return Some(Self::$variant);
                })+
                None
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
    /// Two locale bits preserve the original English snapshot encodings.
    pub const fn token(self) -> u8 {
        let locale = match self.locale {
            Locale::English => 0,
            Locale::Arabic => 64,
            Locale::Spanish => 128,
            Locale::French => 192,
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
            Fallback::None => 32,
        };
        locale | kind | style | fallback
    }

    pub const fn from_token(token: u8) -> Option<Self> {
        let locale = match token >> 6 {
            0 => Locale::English,
            1 => Locale::Arabic,
            2 => Locale::Spanish,
            _ => Locale::French,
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
        let style = match token & 24 {
            0 => Style::Long,
            8 => Style::Short,
            16 => Style::Narrow,
            _ => return None,
        };
        let fallback = if token & 32 == 0 {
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
        let choices = [
            Self::Language(LanguageDisplay::Dialect),
            Self::Region,
            Self::Script,
            Self::Currency,
            Self::Calendar,
            Self::DateTimeField,
        ];
        choices
            .into_iter()
            .find(|kind| input.iter().copied().eq(kind.name().encode_utf16()))
    }
}

choices!(Style {Long => "long", Short => "short", Narrow => "narrow"});
choices!(Fallback {Code => "code", None => "none"});
choices!(LanguageDisplay {Dialect => "dialect", Standard => "standard"});
choices!(Locale {English => "en", Arabic => "ar", Spanish => "es", French => "fr"});
