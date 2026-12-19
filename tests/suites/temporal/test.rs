//! Distinct range and identity invariants for Temporal classes.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_temporal::{
    Calendar, Date, DateTime, Disambiguation, Instant, MinuteOffset, NS_PER_DAY, Offset,
    OffsetMatch, Slots, Temporal, Time, UtcOffset, Zone,
};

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
    // A UTC epoch displacement balances even when the clock rolls backward.
    assert_eq!(Time::at_nanoseconds(-1), last);
    assert_eq!(Time::at_nanoseconds(NS_PER_DAY), Time::MIDNIGHT);
    for ns in [i64::MIN, i64::MAX] {
        let clock = Time::at_nanoseconds(ns);
        assert_eq!(Time::new(clock.fields()), Some(clock));
    }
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
            let delta = zone.offset_at(instant).unwrap();
            let match_offset = OffsetMatch::Exact(delta);
            let compatible = Disambiguation::Compatible;
            assert_eq!(
                zone.resolve(local, compatible, Offset::Use(delta)),
                Some(instant)
            );
            // At the earliest instant a westward offset puts the
            // unadjusted local date one day outside CheckISODaysRange.
            let expected = if ns == -limit && offset < 0 {
                None
            } else {
                Some(instant)
            };
            for mode in [Offset::Prefer(match_offset), Offset::Reject(match_offset)] {
                assert_eq!(zone.resolve(local, compatible, mode), expected);
            }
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
    assert_eq!(parse("+00").unwrap().token(), None);
    let token = Zone::UTC.token().unwrap();
    assert_eq!(Zone::from_token(Zone::VERSION, token), Some(Zone::UTC));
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

/// An explicit nanosecond offset must be strictly less than a day in
/// magnitude, even at signed extremes where negation could overflow.
#[test]
fn explicit_offset_bounds() {
    let local = Zone::UTC.local(Instant::new(0).unwrap()).unwrap();
    let resolve = |ns| {
        Zone::UTC.resolve(
            local,
            Disambiguation::Reject,
            Offset::Use(UtcOffset::from_nanoseconds(ns)?),
        )
    };
    for valid in [-NS_PER_DAY + 1, NS_PER_DAY - 1] {
        assert_eq!(resolve(valid).unwrap().nanoseconds(), -i128::from(valid));
    }
    for invalid in [i64::MIN, -NS_PER_DAY, NS_PER_DAY, i64::MAX] {
        assert_eq!(UtcOffset::from_nanoseconds(invalid), None);
    }
}

/// Requested aliases are preserved. A fold accepts either matching
/// offset, including when disambiguation rejects unresolved folds.
#[test]
fn resolve_new_york() {
    let ny = Zone::parse(&b"US/eastern".map(u16::from)).unwrap();
    let primary = Zone::parse(&b"America/New_York".map(u16::from)).unwrap();
    assert_eq!(ny.name(), Some("US/Eastern"));
    assert_ne!(ny, primary);
    assert!(ny.equivalent(primary));
    assert!(!ny.equivalent(Zone::offset(-300).unwrap()));
    let fold = DateTime {
        date: Date::new(2024, 11, 3).unwrap(),
        time: Time::new([1, 30, 0, 0, 0, 1]).unwrap(),
    };
    let early = ny.instant(fold).unwrap();
    let late = ny
        .resolve(fold, Disambiguation::Later, Offset::Wall)
        .unwrap();
    assert_eq!(late.nanoseconds() - early.nanoseconds(), 3_600_000_000_000);
    assert_eq!(ny.resolve(fold, Disambiguation::Reject, Offset::Wall), None);
    assert_eq!(
        ny.resolve(
            fold,
            Disambiguation::Reject,
            Offset::Reject(OffsetMatch::Exact(
                UtcOffset::from_nanoseconds(-18_000_000_000_000).unwrap()
            ))
        ),
        Some(late)
    );
    assert_eq!(ny.next_transition(early), ny.previous_transition(late));
    let gap = DateTime {
        date: Date::new(2024, 3, 10).unwrap(),
        time: Time::new([2, 30, 0, 0, 0, 1]).unwrap(),
    };
    assert_eq!(ny.resolve(gap, Disambiguation::Reject, Offset::Wall), None);
    let later = ny.local(ny.instant(gap).unwrap()).unwrap();
    assert_eq!(later.time.fields(), [3, 30, 0, 0, 0, 1]);
    let earlier = ny
        .local(
            ny.resolve(gap, Disambiguation::Earlier, Offset::Wall)
                .unwrap(),
        )
        .unwrap();
    assert_eq!(earlier.time.fields(), [1, 30, 0, 0, 0, 1]);
}

/// A minute-only string may match a sub-minute historical offset;
/// an object or explicit seconds field requires an exact offset.
#[test]
fn historical_offsets() {
    let paris = Zone::parse(&b"Europe/Paris".map(u16::from)).unwrap();
    let local = DateTime {
        date: Date::new(1900, 1, 1).unwrap(),
        time: Time::MIDNIGHT,
    };
    let instant = paris.instant(local).unwrap();
    assert_eq!(
        paris.offset_at(instant).unwrap().nanoseconds(),
        561_000_000_000
    );
    let rounded = OffsetMatch::Minutes(MinuteOffset::new(9).unwrap());
    let exact = OffsetMatch::Exact(rounded.offset());
    assert_eq!(
        paris.resolve(local, Disambiguation::Reject, Offset::Reject(rounded)),
        Some(instant)
    );
    assert_eq!(
        paris.resolve(local, Disambiguation::Reject, Offset::Reject(exact)),
        None
    );
    assert_eq!(
        paris.resolve(local, Disambiguation::Reject, Offset::Prefer(exact)),
        Some(instant)
    );
    let apia = Zone::parse(&b"Pacific/Apia".map(u16::from)).unwrap();
    assert_eq!(
        apia.start_of_day(Date::new(2011, 12, 30).unwrap()),
        apia.start_of_day(Date::new(2011, 12, 31).unwrap())
    );
}

/// Clipped UTC values convert exactly across midnight and at both endpoints.
#[test]
fn clipped_date_instant() {
    use jillclimb_date::Time as Clipped;
    const LIMIT: i64 = Clipped::MAX_MILLIS;
    const NS_PER_MS: i128 = 1_000_000;
    for millis in [-LIMIT, -LIMIT + 1, -1, 0, 1, LIMIT - 1, LIMIT] {
        let instant = Instant::from(Clipped::from_millis(millis).unwrap());
        assert_eq!(instant.milliseconds(), millis);
        assert_eq!(
            instant,
            Instant::new(i128::from(millis) * NS_PER_MS).unwrap()
        );
    }
}
