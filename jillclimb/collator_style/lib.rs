//! Resolved options for deterministic English collation.

#![forbid(unsafe_code)]
#![no_std]

use core::fmt::{self, Write};

// Use one spelling and one stable snapshot tag per choice.
macro_rules! choices {
    ($name:ident { $($tag:literal $variant:ident $text:literal;)+ }) => {
        impl $name {
            pub fn parse(units: &[u16]) -> Option<Self> {
                $(if units.iter().copied().eq($text.encode_utf16()) {
                    return Some(Self::$variant);
                })+
                None
            }

            pub const fn name(self) -> &'static str {
                match self { $(Self::$variant => $text,)+ }
            }

            pub const fn tag(self) -> u8 {
                match self { $(Self::$variant => $tag,)+ }
            }

            pub const fn from_tag(tag: u8) -> Option<Self> {
                match tag { $($tag => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

/// Keywords from the selected locale remain in its spelling only when the
/// corresponding settings were not overridden. Derive their values from
/// the effective settings so snapshots cannot encode contradictory options.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Options {
    pub settings: Settings,
    pub retain_case_first: bool,
    pub retain_numeric: bool,
}

impl Options {
    pub const LOCALE_WIDTH: usize = "en-u-kf-upper-kn-false".len();

    pub fn write_locale(self, output: &mut impl Write) -> fmt::Result {
        output.write_str("en")?;
        if self.retain_case_first || self.retain_numeric {
            output.write_str("-u")?;
        }
        if self.retain_case_first {
            output.write_str("-kf-")?;
            output.write_str(self.settings.case_first.name())?;
        }
        if self.retain_numeric {
            output.write_str(if self.settings.numeric {
                "-kn"
            } else {
                "-kn-false"
            })?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Settings {
    pub usage: Usage,
    pub sensitivity: Sensitivity,
    pub ignore_punctuation: bool,
    pub numeric: bool,
    pub case_first: CaseFirst,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Usage {
    #[default]
    Sort,
    Search,
}

choices!(Usage {
    0 Sort "sort";
    1 Search "search";
});

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Sensitivity {
    Base,
    Accent,
    Case,
    #[default]
    Variant,
}

choices!(Sensitivity {
    0 Base "base";
    1 Accent "accent";
    2 Case "case";
    3 Variant "variant";
});

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CaseFirst {
    #[default]
    False,
    Lower,
    Upper,
}

choices!(CaseFirst {
    0 False "false";
    1 Lower "lower";
    2 Upper "upper";
});
