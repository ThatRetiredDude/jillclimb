//! List patterns for the built-in English locale, from CLDR `en.xml`.

#![no_std]
#![forbid(unsafe_code)]

/// Resolved options shared by list formatting and its parts.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Format {
    kind: Type,
    style: Style,
}

impl Format {
    pub const fn new(kind: Type, style: Style) -> Self {
        Self { kind, style }
    }

    pub const fn kind(self) -> Type {
        self.kind
    }

    pub const fn style(self) -> Style {
        self.style
    }

    /// The literal preceding the element at `index`. English patterns always
    /// retain both placeholders in order, with a single literal between them.
    pub const fn separator(self, count: usize, index: usize) -> Option<&'static str> {
        if index == 0 || index >= count {
            return None;
        }
        let separator = match (self.kind, self.style, count == 2) {
            (Type::Unit, style, _) => style.unit_separator(),
            _ if index != count.saturating_sub(1) => ", ",
            (Type::Disjunction, _, true) => " or ",
            (Type::Disjunction, _, false) => ", or ",
            (Type::Conjunction, Style::Long, true) => " and ",
            (Type::Conjunction, Style::Long, false) => ", and ",
            (Type::Conjunction, Style::Short, true) => " & ",
            (Type::Conjunction, Style::Short, false) => ", & ",
            (Type::Conjunction, Style::Narrow, _) => ", ",
        };
        Some(separator)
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
        match self {
            Self::Long | Self::Short => ", ",
            Self::Narrow => " ",
        }
    }
}
