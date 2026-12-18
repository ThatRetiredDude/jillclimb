//! Resolved Intl.DurationFormat options. A numeric subsecond
//! unit contributes to the preceding unit and cannot be shown separately.

#![no_std]

use jillclimb_duration::Unit;
use jillclimb_numbering_system::System;
use jillclimb_snapshot_derive::Snapshot;

pub use jillclimb_number_locale::Locale;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Options {
    locale: Locale,
    system: System,
    extension: bool,
    style: Style,
    units: [UnitOptions; 10],
    digits: Option<u8>,
}

impl Options {
    /// An omitted options object uses the requested system and default
    /// styles without consulting any inherited properties.
    pub fn for_locale(locale: Locale, extension: Option<System>) -> Self {
        Self {
            locale,
            system: locale.system(extension),
            extension: extension.is_some(),
            ..Self::default()
        }
    }

    pub const fn system(self) -> System {
        self.system
    }

    pub const fn locale(self) -> Locale {
        self.locale
    }

    pub fn extension(self) -> Option<System> {
        self.extension.then_some(self.system)
    }

    pub const fn style(self) -> Style {
        self.style
    }

    pub const fn units(self) -> [UnitOptions; 10] {
        self.units
    }

    pub const fn digits(self) -> Option<u8> {
        self.digits
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Builder {
    options: Options,
    count: usize,
}

impl Builder {
    pub fn new(locale: Locale, system: System, extension: bool, style: Style) -> Self {
        Self {
            options: Options {
                locale,
                system,
                extension,
                style,
                ..Options::default()
            },
            count: 0,
        }
    }

    pub fn unit(self) -> Option<Unit> {
        Unit::ALL.get(self.count).copied()
    }

    /// Check the allowed spelling before reading
    /// the display property, then resolve the pair here in table order.
    pub fn push(&mut self, style: Option<UnitStyle>, always: Option<bool>) -> Option<UnitOptions> {
        let unit = self.unit()?;
        let prev_numeric = self
            .count
            .checked_sub(1)
            .and_then(|index| self.options.units.get(index))
            .is_some_and(|prev| prev.style.numeric());
        let (mut style, default_always) = match style {
            Some(style) => (style, true),
            None if self.options.style == Style::Digital && unit >= Unit::Hour || prev_numeric => {
                (UnitStyle::Numeric, true)
            }
            None => (self.options.style.default_unit(), false),
        };
        let fractional = unit > Unit::Second && style.numeric();
        let always = always.unwrap_or(default_always && !fractional);
        if !style.allowed(unit) || fractional && always || prev_numeric && !style.numeric() {
            return None;
        }
        if prev_numeric && matches!(unit, Unit::Minute | Unit::Second) {
            style = UnitStyle::TwoDigit;
        }
        let options = UnitOptions { style, always };
        *self.options.units.get_mut(self.count)? = options;
        self.count = self.count.checked_add(1)?;
        Some(options)
    }

    pub fn finish(mut self, digits: Option<u8>) -> Option<Options> {
        if self.count != Unit::ALL.len() || digits.is_some_and(|d| d > 9) {
            return None;
        }
        self.options.digits = digits;
        Some(self.options)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Snapshot)]
pub enum Style {
    #[default]
    #[snapshot(tag = 0)]
    Short,
    #[snapshot(tag = 1)]
    Long,
    #[snapshot(tag = 2)]
    Narrow,
    #[snapshot(tag = 3)]
    Digital,
}

impl Style {
    pub const ALL: [Self; 4] = [Self::Short, Self::Long, Self::Narrow, Self::Digital];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Short => "short",
            Self::Long => "long",
            Self::Narrow => "narrow",
            Self::Digital => "digital",
        }
    }

    const fn default_unit(self) -> UnitStyle {
        match self {
            Self::Short | Self::Digital => UnitStyle::Short,
            Self::Long => UnitStyle::Long,
            Self::Narrow => UnitStyle::Narrow,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Snapshot)]
pub struct UnitOptions {
    pub style: UnitStyle,
    pub always: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Snapshot)]
pub enum UnitStyle {
    #[default]
    #[snapshot(tag = 0)]
    Short,
    #[snapshot(tag = 1)]
    Long,
    #[snapshot(tag = 2)]
    Narrow,
    #[snapshot(tag = 3)]
    Numeric,
    #[snapshot(tag = 4)]
    TwoDigit,
}

impl UnitStyle {
    pub const ALL: [Self; 5] = [
        Self::Short,
        Self::Long,
        Self::Narrow,
        Self::Numeric,
        Self::TwoDigit,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Short => "short",
            Self::Long => "long",
            Self::Narrow => "narrow",
            Self::Numeric => "numeric",
            Self::TwoDigit => "2-digit",
        }
    }

    pub const fn numeric(self) -> bool {
        matches!(self, Self::Numeric | Self::TwoDigit)
    }

    pub fn allowed(self, unit: Unit) -> bool {
        match self {
            Self::Numeric => unit >= Unit::Hour,
            Self::TwoDigit => (Unit::Hour..=Unit::Second).contains(&unit),
            Self::Short | Self::Long | Self::Narrow => true,
        }
    }
}

pub const fn display_name(unit: Unit) -> &'static str {
    match unit {
        Unit::Year => "yearsDisplay",
        Unit::Month => "monthsDisplay",
        Unit::Week => "weeksDisplay",
        Unit::Day => "daysDisplay",
        Unit::Hour => "hoursDisplay",
        Unit::Minute => "minutesDisplay",
        Unit::Second => "secondsDisplay",
        Unit::Millisecond => "millisecondsDisplay",
        Unit::Microsecond => "microsecondsDisplay",
        Unit::Nanosecond => "nanosecondsDisplay",
    }
}
