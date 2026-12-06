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
