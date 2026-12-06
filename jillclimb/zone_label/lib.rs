//! English time-zone names from the pinned IANA and CLDR data.

#![no_std]
#![forbid(unsafe_code)]

use date_style::{TimeZone, ZoneName};
use time_zone::Zone;
use zone_rules::Rules;

static TABLES: Tables = include!("tables.in");
// LDML, "Using Time Zone Names", Type Fallback.
const HALF_YEAR: i128 = 184 * 86_400 * 1_000_000_000;

/// Maximum number of UTF-16 units after localizing any ASCII digits.
pub const WIDTH: usize = TABLES.width;

struct Tables {
    width: usize,
    zones: &'static [Entry],
    forms: &'static [Forms],
}

struct Entry {
    location: Option<&'static str>,
    periods: &'static [Period],
}

struct Period {
    start: i64,
    end: i64,
    form: u8,
    offsets: Option<(i32, i32)>,
}

struct Forms {
    long: Names,
    short: Option<Names>,
}

struct Names {
    standard: &'static str,
    daylight: Option<&'static str>,
    generic: Option<&'static str>,
}

/// Specific and generic names for a geographic zone. The caller supplies
/// UTC and numeric GMT labels, including when there is no translation.
pub fn label(zone: TimeZone, millis: i64, width: ZoneName) -> Option<&'static str> {
    let TimeZone::Named(primary) = zone else {
        return None;
    };
    if zone == TimeZone::UTC {
        return None;
    }
    let generic = match width {
        ZoneName::ShortOffset | ZoneName::LongOffset => return None,
        ZoneName::ShortGeneric | ZoneName::LongGeneric => true,
        ZoneName::Short | ZoneName::Long => false,
    };
    let token = primary.token();
    let names = TABLES.zones.get(usize::from(token))?;
    let fallback = if generic { names.location } else { None };
    let Some(period) = names
        .periods
        .iter()
        .find(|p| (p.start..p.end).contains(&millis))
    else {
        return fallback;
    };
    let forms = TABLES.forms.get(usize::from(period.form))?;
    let names = if matches!(width, ZoneName::Short | ZoneName::ShortGeneric) {
        let Some(short) = &forms.short else {
            return fallback;
        };
        short
    } else {
        &forms.long
    };
    let rules = Rules::new(Zone::from_token(TimeZone::VERSION, token)?);
    let instant = i128::from(millis).checked_mul(1_000_000)?;
    let offset = rules.offset_seconds(instant);
    // CLDR can assign a different naming convention to the seasonal
    // offsets, including negative DST and permanent summer time.
    let daylight = if let Some((standard, summer)) = period.offsets {
        if offset != standard && offset != summer {
            return fallback;
        }
        offset == summer
    } else {
        let standard = rules.standard_seconds(instant);
        if offset < standard {
            return fallback;
        }
        offset != standard
    };
    if generic && (daylight || seasonal(rules, instant)) {
        // TODO(anp) Qualify generic names when the locale's preferred
        // zone for this metazone follows a different seasonal offset.
        names.generic.or(fallback)
    } else if daylight {
        names.daylight
    } else {
        Some(names.standard)
    }
}

fn seasonal(rules: Rules, instant: i128) -> bool {
    // A millisecond input leaves ample room for both endpoints.
    let start = instant.saturating_sub(HALF_YEAR);
    let end = instant.saturating_add(HALF_YEAR);
    rules
        .next_transition(start)
        .is_some_and(|change| change <= end)
        || rules.standard_seconds(start) != rules.standard_seconds(end)
}
