//! Localized time-zone names from the pinned IANA and CLDR data.

#![no_std]

use jillclimb_date_style::{Language, TimeZone, ZoneName};
use jillclimb_time_zone::{Primary, Zone};
use jillclimb_zone_rules::Rules;

static TABLES: Tables = include!("tables.in");
// LDML, "Using Time Zone Names", Type Fallback.
const HALF_YEAR: i128 = 184 * 86_400 * 1_000_000_000;

/// Maximum number of UTF-16 units after localizing any ASCII digits.
pub const WIDTH: usize = TABLES.width;

struct Tables {
    width: usize,
    zones: &'static [&'static [Period]; Primary::COUNT],
    en: Translations,
    de: Translations,
    fr: Translations,
    ja: Translations,
    hi: Translations,
    it: Translations,
    ko: Translations,
    zh: Translations,
    ar: Translations,
}

struct Translations {
    locations: &'static [Option<&'static str>; Primary::COUNT],
    forms: &'static [Option<Forms>],
}

impl Translations {
    const fn get(language: Language) -> &'static Self {
        match language {
            Language::English => &TABLES.en,
            Language::German | Language::AustrianGerman => &TABLES.de,
            Language::French => &TABLES.fr,
            Language::Japanese => &TABLES.ja,
            Language::Chinese => &TABLES.zh,
            Language::Korean => &TABLES.ko,
            Language::Hindi => &TABLES.hi,
            Language::Italian => &TABLES.it,
            Language::Arabic | Language::EgyptianArabic => &TABLES.ar,
        }
    }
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
pub fn label(
    language: Language,
    zone: TimeZone,
    millis: i64,
    width: ZoneName,
) -> Option<&'static str> {
    let TimeZone::Named(id) = zone else {
        return None;
    };
    let primary = id.primary();
    if primary == Zone::UTC.primary() {
        return None;
    }
    let generic = match width {
        ZoneName::ShortOffset | ZoneName::LongOffset => return None,
        ZoneName::ShortGeneric | ZoneName::LongGeneric => true,
        ZoneName::Short | ZoneName::Long => false,
    };
    let names = Translations::get(language);
    let fallback = if generic {
        *primary.select(names.locations)
    } else {
        None
    };
    let Some(period) = primary
        .select(TABLES.zones)
        .iter()
        .find(|p| (p.start..p.end).contains(&millis))
    else {
        return fallback;
    };
    let Some(forms) = names.forms.get(usize::from(period.form))? else {
        return fallback;
    };
    let names = if matches!(width, ZoneName::Short | ZoneName::ShortGeneric) {
        let Some(short) = &forms.short else {
            return fallback;
        };
        short
    } else {
        &forms.long
    };
    let rules = Rules::new(primary);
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
