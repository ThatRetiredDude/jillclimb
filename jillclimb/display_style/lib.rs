//! Resolved options for English `Intl.DisplayNames`.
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
    pub kind: Kind,
    pub style: Style,
    pub fallback: Fallback,
}

impl Settings {
    /// Stable snapshot encoding for the English data set. A new locale
    /// requires a distinct encoding so that old objects keep their locale.
    pub const fn token(self) -> u8 {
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
        kind | style | fallback
    }

    pub const fn from_token(token: u8) -> Option<Self> {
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
        let fallback = match token & !31 {
            0 => Fallback::Code,
            32 => Fallback::None,
            _ => return None,
        };
        Some(Self {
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
