//! Proleptic ECMAScript calendars over Gregorian epoch days.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt::{self, Display, Formatter};

use jillclimb_calendar_year::{Lunar, Rule, Year};
use jillclimb_gregorian::Date;

// List canonical names in code unit order. Snapshot tokens are stable.
macro_rules! calendars {
    ($($variant:ident($token:literal, $name:literal)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Calendar { $($variant = $token),+ }

        impl Calendar {
            pub const ALL: &[Self] = &[$(Self::$variant),+];

            /// Canonical identifiers for `Intl.supportedValuesOf("calendar")`.
            pub const NAMES: &[&str] = &[$($name),+];

            pub const fn from_token(token: u8) -> Option<Self> {
                match token {
                    $($token => Some(Self::$variant),)+
                    _ => None,
                }
            }

            pub const fn token(self) -> u8 {
                match self { $(Self::$variant => $token,)+ }
            }

            pub const fn name(self) -> &'static str {
                match self { $(Self::$variant => $name,)+ }
            }
        }
    };
}

const CE: Era = Era::forward("ce", (1, 1, 1), 0);
const BCE: Era = Era::reverse("bce");

calendars! {
    Buddhist(2, "buddhist"),
    Chinese(14, "chinese"),
    Coptic(5, "coptic"),
    Dangi(15, "dangi"),
    Ethioaa(7, "ethioaa"),
    Ethiopic(6, "ethiopic"),
    Gregory(1, "gregory"),
    Hebrew(10, "hebrew"),
    Indian(8, "indian"),
    IslamicCivil(11, "islamic-civil"),
    IslamicTbla(12, "islamic-tbla"),
    UmAlQura(13, "islamic-umalqura"),
    Iso(0, "iso8601"),
    Japanese(4, "japanese"),
    Persian(9, "persian"),
    Roc(3, "roc"),
}

impl Calendar {
    pub fn parse(input: &[u16]) -> Option<Self> {
        if ascii_equal(input, "ethiopic-amete-alem") {
            return Some(Self::Ethioaa);
        }
        if ascii_equal(input, "islamicc") {
            return Some(Self::IslamicCivil);
        }
        Self::ALL
            .iter()
            .copied()
            .find(|c| ascii_equal(input, c.name()))
    }

    /// Convert a date without applying Temporal's class-specific range limits.
    pub fn fields(self, date: Date) -> Fields {
        let year = self.rule().at(date);
        // The containing year has at most 385 days. Its ordinal months
        // have strictly positive lengths and together span the entire year.
        let elapsed = i64::from(date.epoch_days()).saturating_sub(year.start());
        let day_of_year = u32::try_from(elapsed).unwrap_or_default().saturating_add(1);
        let mut day = day_of_year;
        let mut month = 1;
        let mut days_in_month = 0;
        for ordinal in 1..=year.months() {
            days_in_month = year.length(ordinal).unwrap_or_default();
            if day <= days_in_month {
                month = ordinal;
                break;
            }
            day = day.saturating_sub(days_in_month);
        }
        let number = year.number();
        let era = self.eras().iter().find(|e| (number, month, day) >= e.start);
        Fields {
            year: number,
            month,
            day,
            month_code: MonthCode::at(year, month),
            day_of_week: date.fields().day_of_week,
            day_of_year,
            week: (self == Self::Iso).then(|| date.iso_week()),
            months_in_year: year.months(),
            days_in_month,
            days_in_year: year.days(),
            in_leap_year: year.in_leap_year(),
            era: era.map(|e| e.name),
            era_year: era.map(|e| e.era_year(number)),
        }
    }

    /// Require a real date in the given calendar. Month and day are one-based.
    pub fn date(self, year: i32, month: u32, day: u32) -> Option<Date> {
        self.rule().year(year).date(month, day)
    }

    pub fn months_in_year(self, year: i32) -> u32 {
        self.rule().year(year).months()
    }

    /// Differences count ordinal months, including leap months.
    pub fn months_before_year(self, year: i32) -> i64 {
        self.rule().months_before_year(year)
    }

    pub fn days_in_month(self, year: i32, month: u32) -> Option<u32> {
        self.rule().year(year).length(month)
    }

    pub fn month_code(self, year: i32, month: u32) -> Option<MonthCode> {
        let year = self.rule().year(year);
        (1..=year.months())
            .contains(&month)
            .then(|| MonthCode::at(year, month))
    }

    /// Membership is independent of whether a leap month occurs this year.
    pub const fn supports_code(self, code: MonthCode) -> bool {
        matches!(
            (self, code.number, code.leap),
            (_, 1..=12, false)
                | (Self::Coptic | Self::Ethiopic | Self::Ethioaa, 13, false)
                | (Self::Chinese | Self::Dangi, 1..=12, true)
                | (Self::Hebrew, 5, true)
        )
    }

    /// If a leap month is missing, Hebrew advances to the next common month;
    /// Chinese and Dangi choose the preceding common month.
    pub fn ordinal_month(self, year: i32, code: MonthCode, overflow: Overflow) -> Option<u32> {
        if !self.supports_code(code) {
            return None;
        }
        self.ordinal(self.rule().year(year), code, overflow)
    }

    fn ordinal(self, year: Year, code: MonthCode, overflow: Overflow) -> Option<u32> {
        let leap = year.leap_month();
        let mut number = code.number;
        if code.leap {
            let ordinal = number.checked_add(1)?;
            if leap == Some(ordinal) {
                return Some(ordinal);
            }
            if overflow == Overflow::Reject {
                return None;
            }
            if self == Self::Hebrew {
                number = ordinal;
            }
        }
        number.checked_add(u32::from(leap.is_some_and(|l| l <= number)))
    }

    /// Canonical ISO reference date for the calendar year and month.
    pub fn year_month(self, date: Date) -> Option<Date> {
        let fields = self.fields(date);
        self.date(fields.year, fields.month, 1)
    }

    /// Canonical ISO reference date after resolving any supplied year.
    pub fn month_day(self, code: MonthCode, day: u32, overflow: Overflow) -> Option<Date> {
        if !self.supports_code(code) {
            return None;
        }
        let day = overflow.limit(day, self.max_day(code)?)?;
        if matches!(self, Self::Chinese | Self::Dangi) {
            let mut code = code;
            let y = if let Some(y) = self.reference_year(code, day) {
                y
            } else {
                if overflow == Overflow::Reject {
                    return None;
                }
                code.leap = false;
                self.reference_year(code, day)?
            };
            return self.latest(code, day, y, y);
        }
        // Every month/day of the remaining calendars occurs during this
        // interval. Its latest occurrence is the canonical reference date.
        self.latest(code, day, 1900, 1972)
    }

    fn latest(self, code: MonthCode, day: u32, first: i32, last: i32) -> Option<Date> {
        let first = Date::new(first, 1, 1)?;
        let last = Date::new(last, 12, 31)?;
        let rule = self.rule();
        let begin = rule.at(first).number();
        let end = rule.at(last).number();
        for number in (begin..=end).rev() {
            let year = rule.year(number);
            if let Some(month) = self.ordinal(year, code, Overflow::Reject)
                && let Some(date) = year.date(month, day)
                && (first..=last).contains(&date)
            {
                return Some(date);
            }
        }
        None
    }

    fn max_day(self, code: MonthCode) -> Option<u32> {
        // A long leap year maximizes every code in each arithmetic calendar.
        // In the recorded calendars the maximum possible length is 30.
        let rule = self.rule();
        let year = match rule {
            Rule::Gregorian(offset) => 1972i32.checked_sub(i32::from(offset))?,
            Rule::Alexandrian(_) => 3,
            Rule::Indian => 1894, // Gregorian 1972
            Rule::Persian => 1,
            Rule::Hebrew => 5776, // 385 days, including a long Cheshvan and Kislev.
            Rule::Lunar(Lunar::IslamicCivil | Lunar::IslamicTbla) => 2,
            Rule::Lunar(Lunar::Chinese | Lunar::Dangi | Lunar::UmAlQura) => return Some(30),
        };
        let year = rule.year(year);
        year.length(self.ordinal(year, code, Overflow::Reject)?)
    }

    // Intl era and monthCode, Table 6. The years are ISO years; a single
    // lunar month can straddle two of them.
    const fn reference_year(self, code: MonthCode, day: u32) -> Option<i32> {
        if code.leap {
            return match (code.number, day) {
                (3, 30) => Some(1955),
                (4, 30) => Some(1944),
                (5, 30) => Some(1952),
                (6, 30) => Some(1941),
                (7, 30) => Some(1938),
                (_, 30) => None,
                (2, _) => Some(1947),
                (3, _) => Some(1966),
                (4, _) => Some(1963),
                (5, _) => Some(1971),
                (6, _) => Some(1960),
                (7, _) => Some(1968),
                (8, _) => Some(1957),
                (9, _) => Some(2014),
                (10, _) => Some(1984),
                (11, 1..=10) => Some(2033),
                (11, _) => Some(2034),
                _ => None,
            };
        }
        Some(match (code.number, day) {
            (1 | 4 | 11, 30) => 1970,
            (3, 30) if matches!(self, Self::Dangi) => 1968,
            (3, 30) => 1966,
            (6 | 8, 30) => 1971,
            _ => 1972,
        })
    }

    pub const fn supports_era(self) -> bool {
        !self.eras().is_empty()
    }

    /// Era names are case sensitive. Era bounds govern projection of a date,
    /// but conversion of era years to arithmetic years is intentionally lenient.
    pub fn year(self, era: &[u16], era_year: i32) -> Option<i32> {
        self.eras().iter().find(|e| e.matches(era))?.year(era_year)
    }

    const fn rule(self) -> Rule {
        match self {
            Self::Iso | Self::Gregory | Self::Japanese => Rule::Gregorian(0),
            Self::Buddhist => Rule::Gregorian(-543),
            Self::Roc => Rule::Gregorian(1911),
            Self::Coptic => Rule::Alexandrian(0),
            Self::Ethiopic => Rule::Alexandrian(-276),
            Self::Ethioaa => Rule::Alexandrian(-5776),
            Self::Indian => Rule::Indian,
            Self::Persian => Rule::Persian,
            Self::Hebrew => Rule::Hebrew,
            Self::IslamicCivil => Rule::Lunar(Lunar::IslamicCivil),
            Self::IslamicTbla => Rule::Lunar(Lunar::IslamicTbla),
            Self::UmAlQura => Rule::Lunar(Lunar::UmAlQura),
            Self::Chinese => Rule::Lunar(Lunar::Chinese),
            Self::Dangi => Rule::Lunar(Lunar::Dangi),
        }
    }

    // Descending by starting date, in arithmetic years and ordinal months.
    // Japanese dates before the 1873 reform use the Gregorian eras.
    const fn eras(self) -> &'static [Era] {
        match self {
            Self::Iso | Self::Chinese | Self::Dangi => &[],
            Self::Coptic | Self::Hebrew => const { &[Era::only("am")] },
            Self::Ethioaa => const { &[Era::only("aa")] },
            Self::Ethiopic => {
                const {
                    &[
                        Era::forward("am", (1, 1, 1), 0),
                        Era::forward("aa", (i32::MIN, 1, 1), -5500),
                    ]
                }
            }
            Self::Indian => const { &[Era::only("shaka")] },
            Self::Persian => const { &[Era::only("ap")] },
            Self::IslamicCivil | Self::IslamicTbla | Self::UmAlQura => {
                const { &[Era::forward("ah", (1, 1, 1), 0), Era::reverse("bh")] }
            }
            Self::Gregory => &[CE, BCE],
            Self::Buddhist => const { &[Era::only("be")] },
            Self::Roc => const { &[Era::forward("roc", (1, 1, 1), 0), Era::reverse("broc")] },
            Self::Japanese => {
                const {
                    &[
                        Era::forward("reiwa", (2019, 5, 1), 2018),
                        Era::forward("heisei", (1989, 1, 8), 1988),
                        Era::forward("showa", (1926, 12, 25), 1925),
                        Era::forward("taisho", (1912, 7, 30), 1911),
                        Era::forward("meiji", (1873, 1, 1), 1867),
                        CE,
                        BCE,
                    ]
                }
            }
        }
    }
}

/// Temporal calendar getters. Only ISO defines a week-year and week number.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fields {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub month_code: MonthCode,
    pub era: Option<&'static str>,
    pub era_year: Option<i32>,
    pub day_of_week: u32,
    pub day_of_year: u32,
    pub week: Option<(i32, u32)>,
    pub months_in_year: u32,
    pub days_in_month: u32,
    pub days_in_year: u32,
    pub in_leap_year: bool,
}

/// A syntactically valid code, independent of a particular calendar.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct MonthCode {
    number: u32,
    leap: bool,
}

impl MonthCode {
    pub const fn new(number: u32, leap: bool) -> Option<Self> {
        if number > 99 || number == 0 && !leap {
            return None;
        }
        Some(Self { number, leap })
    }

    pub fn parse(input: &[u16]) -> Option<Self> {
        let [0x4d, a @ 0x30..=0x39, b @ 0x30..=0x39, rest @ ..] = input else {
            return None;
        };
        let leap = match rest {
            [] => false,
            [0x4c] => true,
            _ => return None,
        };
        let number = a
            .checked_sub(0x30)?
            .checked_mul(10)?
            .checked_add(b.checked_sub(0x30)?)?;
        Self::new(u32::from(number), leap)
    }

    fn at(year: Year, month: u32) -> Self {
        let leap = year.leap_month();
        let number = month.saturating_sub(u32::from(leap.is_some_and(|l| l <= month)));
        Self {
            number,
            leap: leap == Some(month),
        }
    }

    pub const fn number(self) -> u32 {
        self.number
    }

    pub const fn leap(self) -> bool {
        self.leap
    }
}

impl Display for MonthCode {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "M{:02}{}", self.number, if self.leap { "L" } else { "" })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Overflow {
    Reject,
    Constrain,
}

impl Overflow {
    /// Field conversion rejects nonpositive month and day before constraining.
    pub fn limit(self, value: u32, max: u32) -> Option<u32> {
        if value == 0 || max == 0 || self == Self::Reject && value > max {
            return None;
        }
        Some(value.min(max))
    }
}

struct Era {
    name: &'static str,
    start: (i32, u32, u32),
    // None denotes an era that counts backwards from arithmetic year 0.
    zero: Option<i32>,
}

impl Era {
    const fn forward(name: &'static str, start: (i32, u32, u32), zero: i32) -> Self {
        Self {
            name,
            start,
            zero: Some(zero),
        }
    }
    const fn reverse(name: &'static str) -> Self {
        Self {
            name,
            start: (i32::MIN, 1, 1),
            zero: None,
        }
    }
    const fn only(name: &'static str) -> Self {
        Self::forward(name, (i32::MIN, 1, 1), 0)
    }

    fn matches(&self, input: &[u16]) -> bool {
        input.iter().copied().eq(self.name.encode_utf16())
            || matches!(
                (self.name, input),
                ("ce", [0x61, 0x64]) | ("bce", [0x62, 0x63])
            )
    }

    const fn year(&self, era_year: i32) -> Option<i32> {
        match self.zero {
            Some(zero) => era_year.checked_add(zero),
            None => 1_i32.checked_sub(era_year),
        }
    }

    const fn era_year(&self, year: i32) -> i32 {
        // A Date covers fewer than seven million years in either direction.
        match self.zero {
            Some(zero) => year.saturating_sub(zero),
            None => 1_i32.saturating_sub(year),
        }
    }
}

fn ascii_equal(input: &[u16], name: &str) -> bool {
    input.len() == name.len()
        && input
            .iter()
            .zip(name.bytes())
            .all(|(&unit, byte)| u8::try_from(unit).is_ok_and(|c| c.eq_ignore_ascii_case(&byte)))
}
