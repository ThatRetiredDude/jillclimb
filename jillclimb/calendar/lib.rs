//! Proleptic ECMAScript calendars over Gregorian epoch days.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt::{self, Display, Formatter};

use gregorian::Date;

// Keep each stable snapshot token next to its canonical calendar identifier.
macro_rules! calendars {
    ($($variant:ident($token:literal, $name:literal)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Calendar { $($variant),+ }

        impl Calendar {
            pub const ALL: &[Self] = &[$(Self::$variant),+];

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
    Iso(0, "iso8601"),
    Gregory(1, "gregory"),
    Buddhist(2, "buddhist"),
    Roc(3, "roc"),
    Japanese(4, "japanese"),
}

impl Calendar {
    pub fn parse(input: &[u16]) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|c| ascii_equal(input, c.name()))
    }

    /// Convert a date without applying Temporal's class-specific range limits.
    pub fn fields(self, date: Date) -> Fields {
        let iso = date.fields();
        let year = iso.year.saturating_sub(self.epoch());
        let era = self
            .eras()
            .iter()
            .find(|e| (year, iso.month, iso.day) >= e.start);
        Fields {
            year,
            month: iso.month,
            day: iso.day,
            month_code: MonthCode {
                number: iso.month,
                leap: false,
            },
            day_of_week: iso.day_of_week,
            day_of_year: iso.day_of_year,
            week: (self == Self::Iso).then(|| date.iso_week()),
            months_in_year: 12,
            // The Gregorian month is always in 1..=12.
            days_in_month: gregorian::days_in_month(iso.year, iso.month).unwrap_or_default(),
            days_in_year: gregorian::days_in_year(iso.year),
            in_leap_year: gregorian::is_leap_year(iso.year),
            era: era.map(|e| e.name),
            era_year: era.map(|e| e.era_year(year)),
        }
    }

    /// Require a real date in the given calendar. Month and day are one-based.
    pub fn date(self, year: i32, month: u32, day: u32) -> Option<Date> {
        Date::new(year.checked_add(self.epoch())?, month, day)
    }

    pub const fn months_in_year(self, _year: i32) -> u32 {
        12
    }

    /// Differences count ordinal months, including leap months.
    pub fn months_before_year(self, year: i32) -> i64 {
        i64::from(year).saturating_mul(12)
    }

    pub fn days_in_month(self, year: i32, month: u32) -> Option<u32> {
        // Reducing modulo the Gregorian cycle supports years at both i32 endpoints.
        gregorian::days_in_month(year.rem_euclid(400).saturating_add(self.epoch()), month)
    }

    pub fn month_code(self, year: i32, month: u32) -> Option<MonthCode> {
        if !(1..=self.months_in_year(year)).contains(&month) {
            return None;
        }
        MonthCode::new(month, false)
    }

    /// A syntactically valid code may not exist in this calendar or year.
    pub fn ordinal_month(self, year: i32, code: MonthCode, _overflow: Overflow) -> Option<u32> {
        (self.month_code(year, code.number)? == code).then_some(code.number)
    }

    /// Canonical ISO reference date for the calendar year and month.
    pub fn year_month(self, date: Date) -> Option<Date> {
        let fields = self.fields(date);
        self.date(fields.year, fields.month, 1)
    }

    /// Canonical ISO reference date after resolving any supplied year.
    pub fn month_day(self, code: MonthCode, day: u32, overflow: Overflow) -> Option<Date> {
        let year = 1972_i32.checked_sub(self.epoch())?;
        let month = self.ordinal_month(year, code, overflow)?;
        let max = self.days_in_month(year, month)?;
        let day = overflow.limit(day, max)?;
        self.date(year, month, day)
    }

    pub const fn supports_era(self) -> bool {
        !self.eras().is_empty()
    }

    /// Era names are case sensitive. Era bounds govern projection of a date,
    /// but conversion of era years to arithmetic years is intentionally lenient.
    pub fn year(self, era: &[u16], era_year: i32) -> Option<i32> {
        self.eras().iter().find(|e| e.matches(era))?.year(era_year)
    }

    const fn epoch(self) -> i32 {
        match self {
            Self::Iso | Self::Gregory | Self::Japanese => 0,
            Self::Buddhist => -543,
            Self::Roc => 1911,
        }
    }

    // Descending by starting date, in arithmetic years and ordinal months.
    // Japanese dates before the 1873 reform use the Gregorian eras.
    const fn eras(self) -> &'static [Era] {
        match self {
            Self::Iso => &[],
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
