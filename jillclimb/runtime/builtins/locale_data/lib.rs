//! ECMA-402 script and territorial preferences from the pinned CLDR data.

#![forbid(unsafe_code)]
#![no_std]

use jillclimb_canonical_tag::{Error, RegionPreference, writing_system};
use jillclimb_language_tag::{Keyword, LanguageTag, weekday_number};

const TABLES: Tables = include!("tables.in");

/// ISO weekday numbers. Each locale gets the requested first day
/// and the weekend customary in the selected region.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Week {
    first: u8,
    weekend: &'static [u8],
}

impl Week {
    pub fn of<E>(
        tag: LanguageTag<'_>,
        mut step: impl FnMut() -> Result<(), E>,
    ) -> Result<Self, Error<E>> {
        let preference = RegionPreference::of(tag, &mut step)?;
        let mut week = TABLES.world;
        for region in preference.regions() {
            step().map_err(Error::Step)?;
            if let Ok(index) = TABLES.weeks.binary_search_by_key(&region, |&(key, _)| key)
                && let Some(&(_, selected)) = TABLES.weeks.get(index)
            {
                week = selected;
                break;
            }
        }
        if let Some(fw) = tag
            .keyword(Keyword::FirstDayOfWeek, step)
            .map_err(Error::Step)?
            && let Some(day) = weekday_number(fw)
        {
            week.first = day;
        }
        Ok(week)
    }

    pub const fn first(self) -> u8 {
        self.first
    }

    pub const fn weekend(self) -> &'static [u8] {
        self.weekend
    }
}

struct Tables {
    hours: &'static [Choices],
    calendars: &'static [Choices],
    world: Week,
    weeks: &'static [([u8; 3], Week)],
    directions: &'static [([u8; 4], &'static str)],
}

struct Choices {
    key: ([u8; 8], [u8; 3]),
    values: &'static [&'static str],
}

/// Hour cycles in descending preference. A language-specific entry
/// precedes the regional entry for each candidate in turn.
pub fn hour_cycles<E>(
    tag: LanguageTag<'_>,
    step: impl FnMut() -> Result<(), E>,
) -> Result<&'static [&'static str], Error<E>> {
    choices(tag, step, TABLES.hours, &["h23"])
}

/// Calendar preferences intersected with the date formatter's supported
/// calendar types. The ECMA-402 fallback is Gregorian.
pub fn calendars<E>(
    tag: LanguageTag<'_>,
    step: impl FnMut() -> Result<(), E>,
) -> Result<&'static [&'static str], Error<E>> {
    choices(tag, step, TABLES.calendars, &["gregory"])
}

fn choices<E>(
    tag: LanguageTag<'_>,
    mut step: impl FnMut() -> Result<(), E>,
    rows: &[Choices],
    fallback: &'static [&'static str],
) -> Result<&'static [&'static str], Error<E>> {
    let preference = RegionPreference::of(tag, &mut step)?;
    let mut language = [0; 8];
    for (out, &unit) in language.iter_mut().zip(tag.language()) {
        *out = u8::try_from(unit).map_err(|_| Error::Overflow)?;
    }
    for region in preference.regions() {
        for code in [language, [0; 8]] {
            step().map_err(Error::Step)?;
            let key = (code, region);
            if let Ok(i) = rows.binary_search_by_key(&key, |entry| entry.key) {
                return Ok(rows.get(i).ok_or(Error::Overflow)?.values);
            }
        }
    }
    Ok(fallback)
}

/// Unknown scripts and scripts without directional metadata do not
/// establish a default horizontal direction.
pub fn direction<E>(
    tag: LanguageTag<'_>,
    step: impl FnMut() -> Result<(), E>,
) -> Result<Option<&'static str>, Error<E>> {
    let Some(code) = writing_system(tag, step)? else {
        return Ok(None);
    };
    let Ok(i) = TABLES
        .directions
        .binary_search_by_key(&code, |&(key, _)| key)
    else {
        return Ok(None);
    };
    Ok(TABLES.directions.get(i).map(|&(_, dir)| dir))
}
