//! Distinct range and identity invariants for Temporal classes.
#![cfg(test)]
#![forbid(unsafe_code)]

use temporal::{Calendar, Date, DateTime, Instant, NS_PER_DAY, Slots, Temporal, Time, Zone};

/// Clock fields and UTC epoch values have exact nanosecond precision.
#[test]
fn time_and_instant() {
    let fields = [23, 59, 59, 999, 999, 999];
    let last = Time::new(fields).unwrap();
    assert_eq!(last.fields(), fields);
    assert_eq!(last.nanoseconds(), NS_PER_DAY - 1);
    for index in 0..6 {
        let mut overflow = fields;
        overflow[index] += 1;
        assert!(Time::new(overflow).is_none());
    }
    assert!(Time::from_nanoseconds(-1).is_none());
    assert!(Time::from_nanoseconds(NS_PER_DAY).is_none());
    assert_eq!(Instant::new(-1).unwrap().milliseconds(), -1);
    let limit = i128::from(NS_PER_DAY) * 100_000_000;
    for ns in [i128::MIN, -limit - 1, limit + 1, i128::MAX] {
        assert!(Instant::new(ns).is_none());
    }
    for ns in [-limit, -1, 0, 1, limit] {
        let instant = Instant::new(ns).unwrap();
        assert_eq!(instant.nanoseconds(), ns);
        for offset in [-1439, 0, 1439] {
            let zone = Zone::offset(offset).unwrap();
            let local = zone.local(instant).unwrap();
            assert!(Temporal::new(Slots::PlainDateTime(local, Calendar::Iso)).is_some());
            assert_eq!(zone.instant(local), Some(instant));
        }
    }
}

/// A year-month includes every reference day of its boundary months.
/// A plain date-time excludes midnight at the lower endpoint.
#[test]
fn class_ranges() {
    let iso = Calendar::Iso;
    for (y, m, d, valid_date, valid_month) in [
        (-271_821, 3, 31, false, false),
        (-271_821, 4, 1, false, true),
        (-271_821, 4, 18, false, true),
        (-271_821, 4, 19, true, true),
        (275_760, 9, 13, true, true),
        (275_760, 9, 14, false, true),
        (275_760, 10, 1, false, false),
    ] {
        let date = Date::new(y, m, d).unwrap();
        assert_eq!(
            Temporal::new(Slots::PlainDate(date, iso)).is_some(),
            valid_date
        );
        assert_eq!(
            Temporal::new(Slots::PlainMonthDay(date, iso)).is_some(),
            valid_date
        );
        assert_eq!(
            Temporal::new(Slots::PlainYearMonth(date, iso)).is_some(),
            valid_month
        );
    }
    let date = Date::new(-271_821, 4, 19).unwrap();
    let local = |ns| {
        Slots::PlainDateTime(
            DateTime {
                date,
                time: Time::from_nanoseconds(ns).unwrap(),
            },
            iso,
        )
    };
    assert!(Temporal::new(local(0)).is_none());
    assert!(Temporal::new(local(1)).is_some());
}

/// Zone identities retain the distinction between a name and a fixed
/// offset. Only ASCII names and minute-precision offsets are accepted.
#[test]
fn identifiers() {
    let parse = |s: &str| Zone::parse(&s.encode_utf16().collect::<Vec<_>>());
    assert_eq!(parse("utc"), Some(Zone::UTC));
    assert_ne!(parse("UTC"), parse("+00"));
    assert_eq!(parse("-00:00"), parse("+0000"));
    assert_eq!(parse("+23:59"), Zone::offset(1439));
    assert_eq!(parse("-0150"), Zone::offset(-110));
    for invalid in [
        "",
        "Z",
        "UTC ",
        "+24",
        "+24:00",
        "-2360",
        "−01",
        "+01:00:00",
        "+00:",
    ] {
        assert!(parse(invalid).is_none());
    }
    assert_eq!(
        Calendar::parse(&b"ISO8601".map(u16::from)),
        Some(Calendar::Iso)
    );
    assert_eq!(
        Calendar::parse(&b"GregoRy".map(u16::from)),
        Some(Calendar::Gregory)
    );
    assert!(Calendar::parse(&[0xd800]).is_none());
}
