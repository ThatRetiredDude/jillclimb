//! Resolved slots for an English `Intl.RelativeTimeFormat`.
#![no_std]
#![forbid(unsafe_code)]

use numbering_system::System;

pub use list_style::Style;

/// The retained extension always identifies the resolved digit system.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Options {
    pub style: Style,
    pub numeric: Numeric,
    pub system: System,
    pub extension: bool,
}

impl Options {
    pub const fn locale(self) -> &'static str {
        if self.extension {
            self.system.locale()
        } else {
            "en"
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Numeric {
    #[default]
    Always,
    Auto,
}

impl Numeric {
    pub fn parse(units: &[u16]) -> Option<Self> {
        [Self::Always, Self::Auto]
            .into_iter()
            .find(|mode| mode.name().encode_utf16().eq(units.iter().copied()))
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Auto => "auto",
        }
    }
}
