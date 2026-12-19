//! Arithmetic at field, epoch and binary64 boundaries.

#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_duration::{Duration, Unit};
use jillclimb_temporal::{DateTime, FractionDigits, Instant, NS_PER_DAY, NS_PER_MINUTE, Time};
use jillclimb_temporal_math::{
    Increment, Rounding, RoundingMode, Step, add_duration, add_instant, add_time, fraction, round,
    total,
};

/// Instants round as if positive while duration ties depend on sign.
#[test]
fn negative_ties() {
    for (mode, instant, signed) in [
        (RoundingMode::Ceil, -10, -10),
        (RoundingMode::Floor, -20, -20),
        (RoundingMode::Expand, -10, -20),
        (RoundingMode::Trunc, -20, -10),
        (RoundingMode::HalfCeil, -10, -10),
        (RoundingMode::HalfFloor, -20, -20),
        (RoundingMode::HalfExpand, -10, -20),
        (RoundingMode::HalfTrunc, -20, -10),
        (RoundingMode::HalfEven, -20, -20),
    ] {
        let r = Rounding::fraction(Some(FractionDigits::Eight), mode);
        assert_eq!(r.instant(Instant::new(-15).unwrap()), Instant::new(instant));
        assert_eq!(r.difference(-15, Unit::Second).unwrap().day_time(), signed);
        assert_eq!(
            round(15, Step::new(10).unwrap(), mode.negated()),
            Some(-signed)
        );
    }
    assert_eq!(
        round(-25, Step::new(10).unwrap(), RoundingMode::HalfEven),
        Some(-20)
    );
    assert_eq!(
        round(i128::MIN, Step::new(1).unwrap(), RoundingMode::Expand),
        Some(i128::MIN)
    );
    assert_eq!(
        round(i128::MAX, Step::new(2).unwrap(), RoundingMode::Expand),
        None
    );
    assert_eq!(Step::new(0), None);
    assert_eq!(Step::new(-1), None);
}

/// Half-even parity resets on clock boundaries. Carries wrap a time of
/// day and advance the ISO date of a date-time.
#[test]
fn clock_fields() {
    let r = Rounding {
        unit: Unit::Minute,
        mode: RoundingMode::HalfEven,
        increment: Increment::new(20).unwrap(),
    };
    let minutes = i128::from(NS_PER_MINUTE);
    let instant = Instant::new(70 * minutes).unwrap();
    let time = instant.utc().time;
    assert_eq!(r.instant(instant), Instant::new(80 * minutes));
    assert_eq!(r.time(time).unwrap().fields(), [1, 0, 0, 0, 0, 0]);

    let dt = DateTime::from_nanoseconds(-1).unwrap();
    assert_eq!(r.time(dt.time), Some(Time::MIDNIGHT));
    assert_eq!(r.date_time(dt).unwrap().nanoseconds(), 0);

    let midnight = Rounding {
        unit: Unit::Day,
        increment: Increment::ONE,
        ..r
    };
    assert_eq!(midnight.date_time(dt).unwrap().nanoseconds(), 0);
    assert_eq!(midnight.time(dt.time), None);
    assert_eq!(midnight.instant(instant), None);
    let two_days = Rounding {
        increment: Increment::new(2).unwrap(),
        ..midnight
    };
    assert_eq!(two_days.date_time(dt), None);
}

/// Instant increments divide a whole day inclusively. Differences and
/// clock times require a proper divisor of the next larger unit.
#[test]
fn increments() {
    let instant = Instant::new(1).unwrap();
    let r = Rounding {
        unit: Unit::Minute,
        mode: RoundingMode::Trunc,
        increment: Increment::new(1440).unwrap(),
    };
    for increment in [1440, 90, 60, 16] {
        let r = Rounding {
            increment: Increment::new(increment).unwrap(),
            ..r
        };
        assert_eq!(r.instant(instant), Instant::new(0));
        assert_eq!(r.time(instant.utc().time), None);
        assert_eq!(r.difference(1, Unit::Hour), None);
    }
    for increment in [7, 61, 1441] {
        let r = Rounding {
            increment: Increment::new(increment).unwrap(),
            ..r
        };
        assert_eq!(r.instant(instant), None);
        assert!(!r.is_valid_difference(Unit::Hour));
    }
    let r = Rounding {
        unit: Unit::Nanosecond,
        increment: Increment::new(1_000_000_000).unwrap(),
        ..r
    };
    assert_eq!(r.instant(instant), Instant::new(0));
    for invalid in [0, 1_000_000_001, 2_000_000_000, u32::MAX] {
        assert_eq!(Increment::new(invalid), None);
    }
}

/// `PlainTime` ignores dates and wraps in either direction. Instant rejects
/// date fields and results outside its range, including one nanosecond past it.
#[test]
fn add() {
    let day = i128::from(NS_PER_DAY);
    let time = Time::MIDNIGHT;
    let d = Duration::balance([2.0, 0.0, 1.0], day + 1, Unit::Day).unwrap();
    assert_eq!(add_time(time, d), Time::from_nanoseconds(1));
    assert_eq!(
        add_time(time, d.negated()),
        Time::from_nanoseconds(NS_PER_DAY - 1)
    );
    assert_eq!(add_duration(d, d.negated()), None);
    let end = Instant::new(100_000_000 * day).unwrap();
    assert_eq!(add_instant(end, d.negated()), None);
    let ns = Duration::balance([0.0; 3], 1, Unit::Nanosecond).unwrap();
    assert_eq!(add_instant(end, ns), None);
    assert_eq!(
        add_instant(end, ns.negated()),
        Instant::new(end.nanoseconds() - 1)
    );
    let days = Duration::balance([0.0; 3], day, Unit::Day).unwrap();
    assert_eq!(
        add_duration(days, ns.negated()).unwrap().day_time(),
        day - 1
    );
    assert_eq!(add_instant(end, days.negated()), None);
}

/// Full-precision strings preserve field balance. Lower precision carries,
/// retaining the calendar fields and rejecting duration overflow.
#[test]
fn duration_balance() {
    let d = Duration::join([1.0, 2.0, 3.0], [1.0, 23.0, 58.0, 119.0, 999.0, 900.0, 0.0]).unwrap();
    let keep = Rounding::fraction(None, RoundingMode::HalfExpand);
    assert_eq!(keep.duration_format(d), Some(d));
    let ms = Rounding::fraction(Some(FractionDigits::MILLISECOND), keep.mode);
    assert_eq!(
        ms.duration_format(d).unwrap().fields(),
        [1.0, 2.0, 3.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
    );
    assert_eq!(ms.duration(d, Unit::Day), None);
    assert_eq!(total(d, Unit::Day), None);
    let bound = (1i128 << 53) * 1_000_000_000;
    let d = Duration::balance([0.0; 3], bound - 1, Unit::Second).unwrap();
    assert_eq!(ms.duration_format(d), None);
    assert_eq!(ms.duration(d, Unit::Day), None);
    let trunc = Rounding {
        mode: RoundingMode::Trunc,
        ..ms
    };
    assert_eq!(
        trunc.duration(d, Unit::Day).unwrap().day_time(),
        bound - 1_000_000
    );

    let day = Rounding {
        unit: Unit::Day,
        increment: Increment::new(2).unwrap(),
        ..ms
    };
    let d = Duration::balance([0.0; 3], i128::from(NS_PER_DAY), Unit::Hour).unwrap();
    assert_eq!(day.duration(d, Unit::Day).unwrap().field(Unit::Day), 2.0);
    assert_eq!(day.duration(d, Unit::Hour), None);
}

/// Total rounds only the final ratio. Rounding these nanosecond counts
/// to a Number before dividing would change the final bit.
#[test]
fn exact_totals() {
    for (n, unit, expected) in [
        (
            8_725_989_206_693_907_111_993,
            Unit::Day,
            100_995_245.447_846_14,
        ),
        (
            2_259_711_375_501_565_258_868_210,
            Unit::Second,
            2_259_711_375_501_565.5,
        ),
        (
            3_795_523_090_156_698_308_026_369,
            Unit::Microsecond,
            3.795_523_090_156_698_5e21,
        ),
    ] {
        let d = Duration::balance([0.0; 3], n, Unit::Second).unwrap();
        assert_eq!(total(d, unit), Some(expected));
        assert_eq!(total(d.negated(), unit), Some(-expected));
    }
    assert_eq!(fraction(i128::MIN, 1), Some(-2.0f64.powi(127)));
    assert_eq!(fraction(i128::MAX, 1), Some(2.0f64.powi(127)));
    assert_eq!(fraction(1, i64::MAX), Some(2.0f64.powi(-63)));
    assert_eq!(fraction(1, -1), None);
    assert_eq!(fraction(0, 0), None);
    assert_eq!(fraction(0, 1).unwrap().to_bits(), 0);
    assert_eq!(fraction((1 << 53) + 1, 1), Some(2.0f64.powi(53)));
    assert_eq!(fraction((1 << 53) + 3, 1), Some(2.0f64.powi(53) + 4.0));
}

/// Adjacent Numbers straddle precision boundaries without wrapping or saturation.
#[test]
fn digit_steps() {
    for count in 0..=9_u8 {
        let edge = f64::from(count);
        let digits = FractionDigits::from_number(edge).unwrap();
        assert_eq!(digits.get(), count);
        assert_eq!(FractionDigits::from_number(edge.next_up()), Some(digits));
        assert_eq!(
            FractionDigits::from_number((edge + 1.0).next_down()),
            Some(digits)
        );
        let rounding = Rounding::fraction(Some(digits), RoundingMode::Trunc);
        assert_eq!(
            rounding.step(),
            Step::new(10_i128.pow(9 - u32::from(count)))
        );
    }
    assert_eq!(
        FractionDigits::from_number(-0.0),
        Some(FractionDigits::Zero)
    );
    for invalid in [
        f64::NEG_INFINITY,
        0_f64.next_down(),
        10.0,
        4_294_967_296.0,
        f64::INFINITY,
        f64::NAN,
    ] {
        assert!(FractionDigits::from_number(invalid).is_none());
    }
}
