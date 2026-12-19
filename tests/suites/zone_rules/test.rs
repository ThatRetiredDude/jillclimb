//! Offset changes through the public named-zone lookup.

#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_time_zone::Zone;
use jillclimb_zone_rules::{Possible, Rules};

const NS: i128 = 1_000_000_000;
const DAY: i128 = 86_400 * NS;
const START: i128 = 4_102_444_800 * NS;
const CYCLE: i128 = 146_097 * DAY;

fn rules(name: &str) -> Rules {
    Rules::new(
        Zone::parse(&name.encode_utf16().collect::<Vec<_>>())
            .unwrap()
            .primary(),
    )
}

/// A repeated local time preserves the fractional instants in chronological
/// order. Search excludes the exact transition in both directions.
#[test]
fn new_york_fold() {
    let ny = rules("us/Eastern");
    let spring = 1_710_054_000 * NS;
    let fall = 1_730_613_600 * NS;
    assert_eq!(ny.next_transition(spring), Some(fall));
    assert_eq!(ny.previous_transition(fall), Some(spring));
    assert_eq!(ny.offset_seconds(spring - 1), -18_000);
    assert_eq!(ny.offset_seconds(spring), -14_400);
    let local = fall - 18_000 * NS;
    assert_eq!(
        ny.possible(local - 1),
        Some(Possible::Single(fall - 3600 * NS - 1))
    );
    assert_eq!(
        ny.possible(local + 1),
        Some(Possible::Pair(fall - 3600 * NS + 1, fall + 1))
    );
    assert_eq!(
        ny.possible(local + 3600 * NS),
        Some(Possible::Single(fall + 3600 * NS))
    );
    let standardization = -2_717_650_800 * NS;
    assert_eq!(ny.next_transition(i128::MIN), Some(standardization));
    assert_eq!(ny.offset_seconds(standardization - 1), -17_762);
    assert_eq!(ny.offset_seconds(standardization), -18_000);
}

/// Half-hour DST, negative DST and a skipped date produce half-open gaps
/// with both neighboring offsets and the exact first instant after the gap.
#[test]
fn unequal_gaps() {
    for (name, time, before, after) in [
        ("Australia/Lord_Howe", 1_728_142_200, 37_800, 39_600),
        ("Europe/Dublin", 1_364_691_600, 0, 3600),
        ("Pacific/Apia", 1_325_239_200, -36_000, 50_400),
    ] {
        let zone = rules(name);
        let transition = time * NS;
        let start = transition + i128::from(before) * NS;
        let end = transition + i128::from(after) * NS;
        let gap = Some(Possible::Gap {
            before,
            after,
            transition,
        });
        assert_eq!(
            zone.possible(start - 1),
            Some(Possible::Single(transition - 1))
        );
        assert_eq!(zone.possible(start), gap);
        assert_eq!(zone.possible(end - 1), gap);
        assert_eq!(zone.possible(end), Some(Possible::Single(transition)));
    }
}

/// A simultaneous change of standard offset and DST may leave the wall
/// clock untouched. Such instants are absent from transition searches.
#[test]
fn continuous_wall_clock() {
    for (name, time, offset) in [
        ("America/Menominee", 104_914_800, -18_000),
        ("Europe/Lisbon", 717_555_600, 3600),
    ] {
        let zone = rules(name);
        let at = time * NS;
        assert_eq!(zone.offset_seconds(at - 1), offset);
        assert_eq!(zone.offset_seconds(at), offset);
        assert_ne!(zone.standard_seconds(at - 1), zone.standard_seconds(at));
        assert!(zone.next_transition(at - 1).unwrap() > at + DAY);
        assert!(zone.previous_transition(at + 1).unwrap() < at - DAY);
    }
}

/// DST adjustments may be negative, fractional hours or double summer
/// time. They do not change the Zone's standard offset.
#[test]
fn signed_daylight_adjustments() {
    for (name, instant, standard, save) in [
        ("Europe/Dublin", 1_704_067_200, 3600, -3600),
        ("Australia/Lord_Howe", 1_704_067_200, 37_800, 1800),
        ("Europe/London", -867_110_400, 0, 7200),
    ] {
        let zone = rules(name);
        let ns = instant * NS;
        assert_eq!(zone.standard_seconds(ns), standard);
        assert_eq!(zone.offset_seconds(ns), standard + save);
    }
    let ny = rules("America/New_York");
    assert_eq!(ny.standard_seconds(i128::MIN), -17_762);
    assert_eq!(ny.standard_seconds(i128::MAX), -18_000);
}

/// Fixed zones and extrapolated rules work beyond the endpoints of the
/// Temporal range. Searches stop at i128 boundaries without wrapping.
#[test]
fn endpoints() {
    let fixed = rules("Etc/GMT+5");
    let limit = 100_000_000 * DAY;
    for at in [i128::MIN, -limit, 0, limit, i128::MAX] {
        assert_eq!(fixed.offset_seconds(at), -18_000);
        assert_eq!(fixed.next_transition(at), None);
        assert_eq!(fixed.previous_transition(at), None);
        assert_eq!(Rules::new(Zone::UTC.primary()).offset_seconds(at), 0);
    }
    let ny = rules("America/New_York");
    for at in [limit, i128::MAX] {
        let reference = START + (at - START) % CYCLE;
        assert_eq!(ny.offset_seconds(at), ny.offset_seconds(reference));
        assert_eq!(
            ny.previous_transition(at),
            Some(at - (reference - ny.previous_transition(reference).unwrap()))
        );
    }
    assert_eq!(ny.next_transition(i128::MAX), None);
    assert_eq!(ny.previous_transition(i128::MIN), None);
    assert_eq!(ny.possible(i128::MAX), None);
    assert_eq!(ny.possible(i128::MIN), None);
    assert_eq!(
        ny.possible(-limit - 17_762 * NS),
        Some(Possible::Single(-limit))
    );
}

/// Every offset change in the pinned tzdb, including Links and the entire first
/// recurring cycle, is strictly ordered and resolves its own local boundary.
#[test]
fn every_change() {
    let mut history = 0;
    let mut recurring = 0;
    let mut names = 0;
    for token in 0..=u16::MAX {
        let Some(zone) = Zone::from_token(Zone::VERSION, token) else {
            break;
        };
        names += 1;
        let rules = Rules::new(zone.primary());
        let mut previous = None;
        let mut at = i128::MIN;
        while let Some(t) = rules.next_transition(at) {
            assert!(t > at);
            assert_eq!(rules.previous_transition(t), previous);
            if t >= START + CYCLE {
                assert_eq!(Some(t - CYCLE), rules.next_transition(START - 1));
                break;
            }
            assert_eq!(rules.previous_transition(t + 1), Some(t));
            let before = rules.offset_seconds(t - 1);
            let after = rules.offset_seconds(t);
            assert_ne!(before, after);
            if t < START {
                history += 1;
            } else {
                recurring += 1;
                assert_eq!(rules.offset_seconds(t + CYCLE), after);
            }
            let local = t + i128::from(after.min(before)) * NS;
            let expected = if after > before {
                Possible::Gap {
                    before,
                    after,
                    transition: t,
                }
            } else {
                Possible::Pair(local - i128::from(before) * NS, t)
            };
            assert_eq!(rules.possible(local), Some(expected));
            at = t;
            previous = Some(t);
        }
    }
    assert_eq!((names, history, recurring), (598, 63_674, 152_000));
}
