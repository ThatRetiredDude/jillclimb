//! Validated options for `Intl.DateTimeFormat` records.

#![no_std]

use core::error::Error;
use core::fmt::{self, Display, Formatter};

use jillclimb_time_zone::Zone;
use jillclimb_zone_rules::Rules;

pub use jillclimb_calendar::Calendar;
pub use jillclimb_date_language::Language;
pub use jillclimb_numbering_system::System as NumberingSystem;

// Use one spelling table for GetOption and resolvedOptions.
macro_rules! choices {
    ($name:ident { $($variant:ident: $text:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum $name { $($variant),+ }

        impl $name {
            pub fn parse(value: &[u16]) -> Option<Self> {
                jillclimb_intl_choice::exact(value, &[$(Self::$variant,)+], Self::name)
            }

            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }
        }
    };
}

pub const CALENDAR_UNITS: usize = Calendar::UmAlQura.name().len();

/// Retain the validated request. An explicit year, month and day and a
/// default date resolve alike for a Number, but differently for `PlainTime`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Options {
    request: Settings,
    mode: Mode,
}

impl Options {
    pub fn resolve(settings: Settings, mode: Mode) -> Result<Self, StyleConflict> {
        if (settings.date_style.is_some() || settings.time_style.is_some())
            && (settings.fields != Fields::default()
                || (mode == Mode::Date && settings.time_style.is_some())
                || (mode == Mode::Time && settings.date_style.is_some()))
        {
            return Err(StyleConflict);
        }
        Ok(Self {
            request: settings,
            mode,
        })
    }

    /// Only constructor requests belong in retained formatter slots.
    pub fn constructor_request(self) -> Option<Settings> {
        (self.mode == Mode::Constructor).then_some(self.request)
    }

    /// Data exposed by `resolvedOptions`. Styles never expose component options.
    pub fn settings(self) -> Settings {
        let mut settings = self.request;
        if settings.date_style.is_none() && settings.time_style.is_none() {
            settings.fields = self.fields();
            settings.fields.month = settings
                .fields
                .month_width(settings.language, settings.calendar);
        }
        settings
    }

    /// Components of the selected rendering pattern, including style expansion.
    pub fn fields(self) -> Fields {
        if self.request.date_style.is_none() && self.request.time_style.is_none() {
            let mut fields = self.request.fields;
            fields.defaults(self.mode);
            fields.match_widths(self.request);
            return fields;
        }
        let mut fields = Fields::default();
        if let Some(style) = self.request.date_style {
            fields.day = Some(Digits::Numeric);
            fields.year = Some(
                if style == Style::Short
                    && self.request.calendar == Calendar::Gregory
                    && matches!(
                        self.request.language,
                        Language::English
                            | Language::German
                            | Language::AustrianGerman
                            | Language::Italian
                            | Language::Hindi
                            | Language::Korean
                    )
                {
                    Digits::Two
                } else {
                    Digits::Numeric
                },
            );
            fields.month = Some(match style {
                Style::Full | Style::Long => Month::Long,
                Style::Medium => Month::Short,
                Style::Short => Month::Numeric,
            });
            if matches!(
                (self.request.language, style),
                (
                    Language::German | Language::AustrianGerman | Language::Japanese,
                    Style::Short | Style::Medium
                ) | (Language::Arabic | Language::EgyptianArabic, Style::Medium)
                    | (Language::Italian, Style::Short)
            ) {
                fields.month = Some(Month::Two);
                fields.day = Some(Digits::Two);
            }
            if self.request.language == Language::Korean && style == Style::Medium {
                fields.month = Some(Month::Numeric);
            }
            if style == Style::Full {
                fields.weekday = Some(Name::Long);
            }
        }
        if let Some(style) = self.request.time_style {
            fields.hour = Some(Digits::Numeric);
            fields.minute = Some(Digits::Two);
            if style != Style::Short {
                fields.second = Some(Digits::Two);
            }
            fields.zone_name = match style {
                Style::Full => Some(ZoneName::Long),
                Style::Long => Some(ZoneName::Short),
                Style::Medium | Style::Short => None,
            };
        }
        fields.match_widths(self.request);
        fields
    }

    /// `GetDateTimeFormat` inherits only relevant components for a plain
    /// operand. `AdjustDateTimeStyleFormat` retains a compatible style.
    pub fn plain(self, kind: Plain) -> Option<Self> {
        let styled = self.request.date_style.is_some() || self.request.time_style.is_some();
        let mut original = self.request.fields;
        if styled {
            original = self.fields();
        } else {
            original.defaults(Mode::Both);
        }
        let fields = kind.relevant(original);
        if !fields.has_date() && !fields.has_time() {
            return None;
        }
        if styled && fields == original {
            return Some(self);
        }
        Some(Self {
            request: Settings {
                fields,
                date_style: None,
                time_style: None,
                ..self.request
            },
            mode: Mode::Both,
        })
    }

    /// An instant defaults to both date and time. A zoned locale method
    /// additionally supplies its own zone and defaults to a short zone name.
    pub const fn instant(mut self, zone: Option<TimeZone>) -> Self {
        if let Some(zone) = zone {
            self.request.time_zone = zone;
            self.mode = Mode::Zoned;
        } else {
            self.mode = Mode::Both;
        }
        self
    }
}

/// Required fields and defaults selected by the calling intrinsic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Constructor,
    Date,
    Time,
    Both,
    Zoned,
}

/// Component sets permitted for Temporal values with no time zone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Plain {
    Date,
    YearMonth,
    MonthDay,
    Time,
    DateTime,
}

impl Plain {
    fn relevant(self, fields: Fields) -> Fields {
        let empty = Fields::default();
        match self {
            Self::Date => Fields {
                weekday: fields.weekday,
                era: fields.era,
                year: fields.year,
                month: fields.month,
                day: fields.day,
                ..empty
            },
            Self::YearMonth => Fields {
                era: fields.era,
                year: fields.year,
                month: fields.month,
                ..empty
            },
            Self::MonthDay => Fields {
                month: fields.month,
                day: fields.day,
                ..empty
            },
            Self::Time => Fields {
                day_period: fields.day_period,
                hour: fields.hour,
                minute: fields.minute,
                second: fields.second,
                fraction: fields.fraction,
                ..empty
            },
            Self::DateTime => Fields {
                zone_name: None,
                ..fields
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Settings {
    pub language: Language,
    pub calendar: Calendar,
    pub numbering_system: NumberingSystem,
    pub hour_cycle: HourCycle,
    pub time_zone: TimeZone,
    pub date_style: Option<Style>,
    pub time_style: Option<Style>,
    pub fields: Fields,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::default(),
            calendar: Calendar::Gregory,
            numbering_system: NumberingSystem::Latn,
            hour_cycle: HourCycle::H12,
            time_zone: TimeZone::UTC,
            date_style: None,
            time_style: None,
            fields: Fields::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Fields {
    pub weekday: Option<Name>,
    pub era: Option<Name>,
    pub year: Option<Digits>,
    pub month: Option<Month>,
    pub day: Option<Digits>,
    pub day_period: Option<Name>,
    pub hour: Option<Digits>,
    pub minute: Option<Digits>,
    pub second: Option<Digits>,
    pub fraction: Option<Fraction>,
    pub zone_name: Option<ZoneName>,
}

impl Fields {
    // Neither era nor timeZoneName suppresses default components.
    const fn has_date(self) -> bool {
        self.weekday.is_some() || self.year.is_some() || self.month.is_some() || self.day.is_some()
    }

    const fn has_time(self) -> bool {
        self.hour.is_some()
            || self.minute.is_some()
            || self.second.is_some()
            || self.day_period.is_some()
            || self.fraction.is_some()
    }

    fn defaults(&mut self, mode: Mode) {
        let supplied = match mode {
            Mode::Date => self.has_date(),
            Mode::Time => self.has_time(),
            Mode::Constructor | Mode::Both | Mode::Zoned => self.has_date() || self.has_time(),
        };
        if supplied {
            return;
        }
        if mode != Mode::Time {
            self.year = Some(Digits::Numeric);
            self.month = Some(Month::Numeric);
            self.day = Some(Digits::Numeric);
        }
        if matches!(mode, Mode::Time | Mode::Both | Mode::Zoned) {
            self.hour = Some(Digits::Numeric);
            self.minute = Some(Digits::Numeric);
            self.second = Some(Digits::Numeric);
        }
        if mode == Mode::Zoned && self.zone_name.is_none() {
            self.zone_name = Some(ZoneName::Short);
        }
    }

    /// Several East Asian patterns use a numeric month followed by a
    /// literal unit even for a textual skeleton. Keep the skeleton in
    /// the request and expose the width of the actual field.
    pub fn month_width(self, language: Language, calendar: Calendar) -> Option<Month> {
        let month = self.month?;
        if language.year_first()
            && matches!(
                calendar,
                Calendar::Gregory | Calendar::Japanese | Calendar::Roc | Calendar::Buddhist
            )
            && matches!(month, Month::Long | Month::Short | Month::Narrow)
            && !(language == Language::Chinese && self.day.is_none() && self.year.is_none())
        {
            return Some(Month::Numeric);
        }
        Some(month)
    }

    fn match_widths(&mut self, settings: Settings) {
        let calendar = settings.calendar;
        let language = settings.language;
        if matches!(language, Language::French | Language::Italian)
            && calendar == Calendar::Gregory
            && matches!(self.month, Some(Month::Numeric | Month::Two))
            && (self.day.is_some() || self.year.is_some())
        {
            self.month = Some(Month::Two);
            if self.day.is_some() {
                self.day = Some(Digits::Two);
            }
        }
        if self.hour.is_some() && !settings.hour_cycle.is_twelve_hour() {
            let standalone = self.minute.is_none()
                && matches!(
                    language,
                    Language::Chinese | Language::Italian | Language::Korean
                );
            if language != Language::Japanese && !standalone {
                self.hour = Some(Digits::Two);
            }
            self.day_period = None;
        }
        // Adjacent clock fields are padded. A minute with fractional
        // seconds needs the integer second in between.
        if self.minute.is_some() {
            if self.second.is_some() || self.fraction.is_some() {
                self.second = Some(Digits::Two);
            }
            self.minute = Some(if self.hour.is_some() || self.second.is_some() {
                Digits::Two
            } else {
                Digits::Numeric
            });
        } else if self.second.is_some() {
            self.second = Some(Digits::Numeric);
        }
        match calendar {
            Calendar::Gregory => {}
            Calendar::Iso => {
                if self.year.is_some() {
                    if self.month == Some(Month::Numeric) {
                        self.month = Some(Month::Two);
                    }
                    if self.day.is_some() && matches!(self.month, None | Some(Month::Two)) {
                        self.day = Some(Digits::Two);
                    }
                }
            }
            Calendar::Chinese | Calendar::Dangi => {
                // Related years are always untruncated. There is no era.
                self.era = None;
                if self.year.is_some() {
                    self.year = Some(Digits::Numeric);
                }
            }
            Calendar::Hebrew => {
                // Use the calendar's month names to distinguish leap Adar.
                if matches!(self.month, Some(Month::Numeric | Month::Two)) {
                    self.month = Some(Month::Short);
                }
            }
            Calendar::Buddhist
            | Calendar::Coptic
            | Calendar::Ethioaa
            | Calendar::Ethiopic
            | Calendar::Indian
            | Calendar::IslamicCivil
            | Calendar::IslamicTbla
            | Calendar::UmAlQura
            | Calendar::Japanese
            | Calendar::Persian
            | Calendar::Roc => {
                if self.year.is_some() && self.era.is_none() {
                    let numeric = matches!(self.month, Some(Month::Numeric | Month::Two));
                    self.era = Some(if calendar == Calendar::Japanese && numeric {
                        Name::Narrow
                    } else {
                        Name::Short
                    });
                }
            }
        }
    }
}

choices!(HourCycle {
    H11: "h11",
    H12: "h12",
    H23: "h23",
    H24: "h24"
});
choices!(Style {
    Full: "full",
    Long: "long",
    Medium: "medium",
    Short: "short"
});
choices!(Digits {
    Numeric: "numeric",
    Two: "2-digit"
});
choices!(Name {
    Long: "long",
    Short: "short",
    Narrow: "narrow"
});
choices!(Month {
    Numeric: "numeric",
    Two: "2-digit",
    Long: "long",
    Short: "short",
    Narrow: "narrow"
});
choices!(ZoneName {
    Short: "short",
    Long: "long",
    ShortOffset: "shortOffset",
    LongOffset: "longOffset",
    ShortGeneric: "shortGeneric",
    LongGeneric: "longGeneric",
});

impl HourCycle {
    pub const fn is_twelve_hour(self) -> bool {
        matches!(self, Self::H11 | Self::H12)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fraction {
    One,
    Two,
    Three,
}

impl Fraction {
    /// Range checking precedes flooring in `GetNumberOption`.
    pub fn from_number(value: f64) -> Option<Self> {
        if !(1.0..=3.0).contains(&value) {
            None
        } else if value < 2.0 {
            Some(Self::One)
        } else if value < 3.0 {
            Some(Self::Two)
        } else {
            Some(Self::Three)
        }
    }

    pub const fn digits(self) -> u8 {
        match self {
            Self::One => 1,
            Self::Two => 2,
            Self::Three => 3,
        }
    }
}

/// An IANA Zone or Link identifier or an explicit offset. A numeric zero
/// retains its own identifier even though it has the same offset as UTC.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimeZone {
    Named(Identifier),
    Offset(Offset),
}

impl TimeZone {
    pub const UTC: Self = Self::Named(Identifier(Zone::UTC.token()));
    pub const WIDTH: usize = Zone::WIDTH;
    pub const VERSION: u32 = Zone::VERSION;

    /// Preserve the case-normalized identifier for `resolvedOptions`.
    pub fn parse(input: &[u16]) -> Option<Self> {
        if let Some(offset) = Self::parse_offset(input) {
            return Some(Self::Offset(offset));
        }
        let zone = Zone::parse(input)?;
        Some(Self::Named(Identifier(zone.token())))
    }

    /// Require an available identifier from the exact data revision.
    pub fn from_token(version: u32, token: u16) -> Option<Self> {
        let zone = Zone::from_token(version, token)?;
        Some(Self::Named(Identifier(zone.token())))
    }

    /// Named aliases of UTC use its labels. Numeric zero uses the offset format.
    pub fn is_utc(self) -> bool {
        matches!(self, Self::Named(id) if id.primary() == Some(Zone::UTC))
    }

    pub const fn from_minutes(minutes: i16) -> Option<Self> {
        if minutes.unsigned_abs() < 1440 {
            Some(Self::Offset(Offset(minutes)))
        } else {
            None
        }
    }

    /// Parses `±HH`, `±HHmm` and `±HH:mm` (no seconds or fractional minutes).
    pub fn parse_offset(input: &[u16]) -> Option<Offset> {
        let (&sign, input) = input.split_first()?;
        let sign = match u8::try_from(sign).ok()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let ([a, b], input) = input.split_first_chunk::<2>()?;
        let hours = pair(*a, *b)?;
        let minutes = match input {
            [] => 0,
            [a, b] | [0x3a, a, b] => pair(*a, *b)?,
            _ => return None,
        };
        if hours > 23 || minutes > 59 {
            return None;
        }
        let minutes = hours
            .checked_mul(60)?
            .checked_add(minutes)?
            .checked_mul(sign)?;
        Some(Offset(minutes))
    }

    /// Historical offsets can contain seconds. Query the pinned rules
    /// for each instant using the same version as the name table.
    pub fn offset_seconds(self, millis: i64) -> Option<i32> {
        match self {
            Self::Offset(offset) => i32::from(offset.0).checked_mul(60),
            Self::Named(id) => {
                let zone = id.primary()?;
                let ns = i128::from(millis).checked_mul(1_000_000)?;
                Some(Rules::new(zone).offset_seconds(ns))
            }
        }
    }
}

impl Display for TimeZone {
    fn fmt(&self, out: &mut Formatter<'_>) -> fmt::Result {
        let minutes = match *self {
            Self::Named(id) => {
                let zone = Zone::from_token(Self::VERSION, id.token()).ok_or(fmt::Error)?;
                return out.write_str(zone.name());
            }
            Self::Offset(offset) => offset.0,
        };
        let sign = if minutes < 0 { '-' } else { '+' };
        let minutes = minutes.unsigned_abs();
        write!(
            out,
            "{sign}{:02}:{:02}",
            minutes.div_euclid(60),
            minutes.rem_euclid(60)
        )
    }
}

/// A verified Zone or Link from the pinned identifier table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identifier(u16);

impl Identifier {
    pub const fn token(self) -> u16 {
        self.0
    }

    /// Historical offsets and metazone labels follow the primary identity.
    pub fn primary(self) -> Option<Zone> {
        Some(Zone::from_token(Zone::VERSION, self.0)?.primary())
    }
}

/// A minute offset with magnitude less than one day.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Offset(i16);

impl Offset {
    pub const fn offset_minutes(self) -> i16 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StyleConflict;

impl Display for StyleConflict {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("date and time styles conflict with requested components")
    }
}

impl Error for StyleConflict {}

fn pair(first: u16, second: u16) -> Option<i16> {
    let first = u8::try_from(first).ok()?.checked_sub(b'0')?;
    let second = u8::try_from(second).ok()?.checked_sub(b'0')?;
    if first > 9 || second > 9 {
        return None;
    }
    Some(i16::from(first.checked_mul(10)?.checked_add(second)?))
}
