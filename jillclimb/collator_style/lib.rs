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

/// Canonical sort specializations in lexicographic order.
pub const COLLATIONS: &[&str] = &[Collation::Emoji.name(), Collation::Eor.name()];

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
    pub const LOCALE_WIDTH: usize = "en-u-co-emoji-kf-upper-kn-false".len();

    pub fn write_locale(self, output: &mut impl Write) -> fmt::Result {
        output.write_str("en")?;
        if let Usage::Locale(collation) = self.settings.usage {
            output.write_str("-u-co-")?;
            output.write_str(collation.name())?;
        } else if self.retain_case_first || self.retain_numeric {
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
    /// Sort specialization chosen by an explicit option.
    SortBy(Collation),
    /// Sort specialization retained from a Unicode locale extension.
    Locale(Collation),
}

impl Usage {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Sort | Self::SortBy(_) | Self::Locale(_) => "sort",
        }
    }

    pub const fn collation(self) -> &'static str {
        match self {
            Self::Sort | Self::Search => "default",
            Self::SortBy(order) | Self::Locale(order) => order.name(),
        }
    }

    pub const fn tag(self) -> u8 {
        match self {
            Self::Sort => 0,
            Self::Search => 1,
            Self::SortBy(Collation::Emoji) => 2,
            Self::SortBy(Collation::Eor) => 3,
            Self::Locale(Collation::Emoji) => 4,
            Self::Locale(Collation::Eor) => 5,
        }
    }

    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Sort),
            1 => Some(Self::Search),
            2 => Some(Self::SortBy(Collation::Emoji)),
            3 => Some(Self::SortBy(Collation::Eor)),
            4 => Some(Self::Locale(Collation::Emoji)),
            5 => Some(Self::Locale(Collation::Eor)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Collation {
    Emoji,
    Eor,
}

impl Collation {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Emoji => "emoji",
            Self::Eor => "eor",
        }
    }

    pub fn parse(units: &[u16]) -> Option<Self> {
        // CanonicalizeUValue lowercases ASCII before matching.
        for order in [Self::Emoji, Self::Eor] {
            let lower = units.iter().map(|&unit| {
                if (0x41..=0x5a).contains(&unit) {
                    unit | 0x20
                } else {
                    unit
                }
            });
            if lower.eq(order.name().encode_utf16()) {
                return Some(order);
            }
        }
        None
    }
}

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
