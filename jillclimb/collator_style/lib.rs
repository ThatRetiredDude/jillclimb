//! Resolved options for deterministic English collation.

#![forbid(unsafe_code)]
#![no_std]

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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Sensitivity {
    Base,
    Accent,
    Case,
    #[default]
    Variant,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CaseFirst {
    #[default]
    False,
    Lower,
    Upper,
}
