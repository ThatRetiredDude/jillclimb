#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeSet;

use jillclimb_time_zone::{Zone, primary_names, region_names};

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Each available name retains its unique identity and resolves to exactly
/// one primary. Invalid tokens and tokens from other revisions are rejected.
#[test]
fn inventory() {
    let mut names = BTreeSet::new();
    let mut primaries = BTreeSet::new();
    for token in 0..598 {
        let zone = Zone::from_token(Zone::VERSION, token).unwrap();
        assert_eq!(zone.token(), token);
        assert!(names.insert(zone.name()));
        // Every generated identifier must retain the standard quoted spelling.
        assert_eq!(format!("{zone:?}"), format!("Zone({:?})", zone.name()));
        for spelling in [
            zone.name().to_ascii_uppercase(),
            zone.name().to_ascii_lowercase(),
        ] {
            assert_eq!(Zone::parse(&units(&spelling)), Some(zone));
        }
        let primary = zone.primary();
        assert_eq!(primary.zone().primary(), primary);
        assert_eq!(Zone::parse(&units(primary.name())), Some(primary.zone()));
        primaries.insert(primary.name());
    }
    assert_eq!(names.iter().map(|n| n.len()).max(), Some(Zone::WIDTH));
    assert_eq!(primaries.len(), 446);
    assert!(primaries.into_iter().eq(primary_names().iter().copied()));
    assert_eq!(Zone::from_token(Zone::VERSION, 598), None);
    assert_eq!(Zone::from_token(Zone::VERSION, u16::MAX), None);
    assert_eq!(Zone::from_token(Zone::VERSION + 1, Zone::UTC.token()), None);
    assert_eq!(Zone::UTC.name(), "UTC");
}

/// The country table and historical links take precedence over the
/// merged default tzdb zones. GMT variants always resolve to UTC.
#[test]
fn same_country() {
    for (input, primary) in [
        ("ATLANTIC/JAN_MAYEN", "Arctic/Longyearbyen"),
        ("Atlantic/Reykjavik", "Atlantic/Reykjavik"),
        ("Iceland", "Atlantic/Reykjavik"),
        ("Europe/Bratislava", "Europe/Bratislava"),
        ("Antarctica/South_Pole", "Antarctica/McMurdo"),
        ("Pacific/Truk", "Pacific/Chuuk"),
        ("Pacific/Ponape", "Pacific/Pohnpei"),
        ("America/Coral_Harbour", "America/Atikokan"),
        ("Europe/Kiev", "Europe/Kyiv"),
        ("Asia/Calcutta", "Asia/Kolkata"),
        ("US/eastERN", "America/New_York"),
        ("UTC", "UTC"),
        ("Zulu", "UTC"),
        ("GMT", "UTC"),
        ("Etc/GMT", "UTC"),
        ("Etc/UTC", "UTC"),
        ("Etc/GMT+2", "Etc/GMT+2"),
    ] {
        let zone = Zone::parse(&units(input)).unwrap();
        assert!(zone.name().eq_ignore_ascii_case(input));
        assert_eq!(zone.primary().name(), primary);
    }
}

/// Only exact ASCII Zone or Link names are accepted. Each listed region's
/// inventory is sorted, duplicate-free and contains only primary names.
#[test]
fn country_inventories() {
    for bad in [
        "+02:30",
        "GMT+2",
        " utc ",
        "",
        "Europe/Kİev",
        "Etc/Unknown",
        "US/Eastern\0",
    ] {
        assert_eq!(Zone::parse(&units(bad)), None);
    }
    assert_eq!(Zone::parse(&[0xd800]), None);
    assert_eq!(Zone::parse(&vec![0x20; 65_536]), None);
    let mut regions = 0;
    let mut names = BTreeSet::new();
    for a in b'A'..=b'Z' {
        for b in b'A'..=b'Z' {
            let selected = region_names(&[a, b].map(u16::from));
            regions += usize::from(!selected.is_empty());
            assert!(selected.is_sorted());
            for name in selected {
                assert!(names.insert(name));
                let zone = Zone::parse(&units(name)).unwrap();
                assert_eq!(zone, zone.primary().zone());
            }
        }
    }
    assert_eq!((regions, names.len()), (247, 418));
    assert_eq!(region_names(&units("SJ")), ["Arctic/Longyearbyen"]);
    assert!(region_names(&units("001")).is_empty());
}
