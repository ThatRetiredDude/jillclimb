//! Translated time-zone labels.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_date_style::{Language, TimeZone, ZoneName};

fn label(zone: TimeZone, millis: i64, width: ZoneName) -> Option<&'static str> {
    jillclimb_zone_label::label(Language::English, zone, millis, width)
}

fn zone(id: &str) -> TimeZone {
    TimeZone::parse(&id.encode_utf16().collect::<Vec<_>>()).unwrap()
}

/// Eastern time changes its specific label at the transition instant
/// while its generic form remains independent of the season.
#[test]
fn eastern() {
    let ny = zone("US/Eastern");
    let march = 1_710_054_000_000;
    for (ms, short, long) in [
        (march - 1, "EST", "Eastern Standard Time"),
        (march, "EDT", "Eastern Daylight Time"),
    ] {
        assert_eq!(label(ny, ms, ZoneName::Short), Some(short));
        assert_eq!(label(ny, ms, ZoneName::Long), Some(long));
        assert_eq!(label(ny, ms, ZoneName::LongGeneric), Some("Eastern Time"));
        assert_eq!(label(ny, ms, ZoneName::ShortGeneric), Some("ET"));
    }
}

/// Dublin's negative winter saving has the GMT label. London uses the
/// same standard form inherited from CLDR root.
#[test]
fn seasonal_naming_overrides() {
    for (id, summer, generic) in [
        ("Europe/London", "British Summer Time", "British Time"),
        ("Europe/Dublin", "Irish Standard Time", "Irish Time"),
    ] {
        let zone = zone(id);
        assert_eq!(label(zone, 57_722_399_999, ZoneName::Long), None);
        for (ms, expected) in [
            (57_722_400_000, "Greenwich Mean Time"),
            (1_767_225_600_000, "Greenwich Mean Time"),
            (1_782_864_000_000, summer),
        ] {
            assert_eq!(label(zone, ms, ZoneName::Long), Some(expected));
            assert_eq!(label(zone, ms, ZoneName::LongGeneric), Some(generic));
        }
    }
}

/// A metazone boundary can fall on a fractional minute or leave the
/// wall-clock offset unchanged.
#[test]
fn period_edges() {
    let monrovia = zone("Africa/Monrovia");
    assert_eq!(label(monrovia, 63_593_069_999, ZoneName::Short), None);
    assert_eq!(
        label(monrovia, 63_593_070_000, ZoneName::Short),
        Some("GMT")
    );
    let lisbon = zone("Europe/Lisbon");
    for (ms, expected) in [
        (717_555_599_999, "Western European Summer Time"),
        (717_555_600_000, "Central European Standard Time"),
    ] {
        assert_eq!(lisbon.offset_seconds(ms), Some(3600));
        assert_eq!(label(lisbon, ms, ZoneName::Long), Some(expected));
    }
}

/// Stable zones use their standard name. Missing generic translations
/// use a territory or city, while missing specific forms need an offset.
#[test]
fn fallbacks() {
    use ZoneName::{Long, LongGeneric, Short, ShortGeneric};
    let july = 1_782_864_000_000;
    for (id, ms, width, expected) in [
        ("America/Phoenix", july, ShortGeneric, Some("MST")),
        ("Asia/Tokyo", july, LongGeneric, Some("Japan Standard Time")),
        ("Asia/Calcutta", july, Long, Some("India Standard Time")),
        ("Europe/Paris", july, ShortGeneric, Some("France Time")),
        ("Europe/Paris", july, Short, None),
        ("Antarctica/Troll", july, Long, None),
        (
            "Antarctica/Troll",
            july,
            LongGeneric,
            Some("Troll Station Time"),
        ),
        ("America/New_York", -1, LongGeneric, Some("New York Time")),
        ("America/New_York", -1, Short, None),
        ("Etc/GMT+4", july, Long, None),
        ("+02:30", july, LongGeneric, None),
        ("GMT", july, Short, None),
    ] {
        assert_eq!(label(zone(id), ms, width), expected, "{id}");
    }
}

/// All names fit the advertised UTF-16 budget even with astral digits.
/// Requests for numeric offsets bypass the name data for every zone.
#[test]
fn width_and_offset_styles() {
    for &language in Language::ALL {
        for id in jillclimb_time_zone::primary_names() {
            let zone = zone(id);
            for ms in [
                i64::MIN,
                -1,
                0,
                717_555_600_000,
                1_782_864_000_000,
                i64::MAX,
            ] {
                for width in [
                    ZoneName::Short,
                    ZoneName::Long,
                    ZoneName::ShortGeneric,
                    ZoneName::LongGeneric,
                ] {
                    if let Some(text) = jillclimb_zone_label::label(language, zone, ms, width) {
                        assert!(!text.is_empty());
                        let units = text.encode_utf16().count()
                            + text.bytes().filter(u8::is_ascii_digit).count();
                        assert!(units <= jillclimb_zone_label::WIDTH);
                    }
                }
                assert_eq!(
                    jillclimb_zone_label::label(language, zone, ms, ZoneName::ShortOffset),
                    None
                );
                assert_eq!(
                    jillclimb_zone_label::label(language, zone, ms, ZoneName::LongOffset),
                    None
                );
            }
        }
    }
}
