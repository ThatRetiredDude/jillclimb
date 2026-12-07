//! Borrowed formatter parts and their positions in a localized range.
#![no_std]
#![forbid(unsafe_code)]

/// Labels are UTF-8. Prepared digits may include supplementary code points
/// and use the same UTF-16 representation as guest strings.
#[derive(Clone, Copy, Debug)]
pub enum Part<'a> {
    Text(&'a str),
    Digits(&'a [u16]),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Start,
    End,
    Shared,
}

impl Source {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Start => "startRange",
            Self::End => "endRange",
            Self::Shared => "shared",
        }
    }
}
