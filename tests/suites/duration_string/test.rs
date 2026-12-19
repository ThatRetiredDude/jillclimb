//! Parsing and emitting ISO durations, including exact subsecond components.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;

use jillclimb_duration::{Duration, Unit};
use jillclimb_duration_string::{MAX_UNITS, format, parse};

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn read(s: &str) -> Option<Duration> {
    parse(&units(s), |_| Ok::<_, Infallible>(())).unwrap()
}

fn write(d: Duration, precision: Option<u8>) -> String {
    let precision =
        precision.map(|d| jillclimb_temporal::FractionDigits::from_number(f64::from(d)).unwrap());
    String::from_utf16(format(d, precision, &mut [0; MAX_UNITS]).unwrap()).unwrap()
}

/// Whole fields retain their unbalanced values; only fractions cascade to
/// smaller units. The sign and every nanosecond survive serialization.
#[test]
fn exact_fields() {
    for (text, expected) in [
        ("+p000001y2m3w4dt5h60m60,900s", "P1Y2M3W4DT5H60M60.9S"),
        ("-PT1.987654321H", "-PT1H59M15.5555556S"),
        ("PT1.999999999M", "PT1M59.99999994S"),
        ("PT46H66M71.50040904S", "PT46H66M71.50040904S"),
        ("-PT0.000000001S", "-PT0.000000001S"),
        ("PT0S", "PT0S"),
        ("P1W", "P1W"),
        ("-P0D", "PT0S"),
    ] {
        let duration = read(text).unwrap();
        assert_eq!(write(duration, None), expected);
        assert_eq!(read(expected), Some(duration));
    }
    let input = read("PT46H66M71.50040904S").unwrap();
    assert_eq!(
        input.fields(),
        [0., 0., 0., 0., 46., 66., 71., 500., 409., 40.]
    );
    assert_eq!(read("-PT0.0H").unwrap().field(Unit::Hour).to_bits(), 0);
}

/// The grammar rejects empty components, repeats, errors of order and
/// fractions on date units or non-final clock components.
#[test]
fn invalid_forms() {
    for text in [
        "",
        "P",
        "PT",
        "P1YT",
        "PTT1H",
        "PT1HT1M",
        "P1",
        "P1Y1Y",
        "PT1S1H",
        "P1D1W",
        "P1Y1H",
        "P1H",
        "PT1D",
        "P1D2M",
        "PT.5H",
        "P1.5D",
        "PT1.H",
        "PT0.0H1M",
        "PT1.2M0S",
        "PT1.2345678901S",
        "PT1e9S",
        " P1D",
        "P1D\n",
        "P+1Y",
        "−PT1S",
        "P١Y",
        "PT1ms",
    ] {
        assert_eq!(read(text), None, "{text:?}");
    }
}

/// The total time bound is strict, including fractions and combinations
/// of fields. Year, month and week bounds are separate.
#[test]
fn limits() {
    let s = "-P4294967295Y4294967295M4294967295WT9007199254740991.999999999S";
    let d = read(s).unwrap();
    assert_eq!(d.day_time(), -9_007_199_254_740_991_999_999_999);
    assert_eq!(write(d, None), s);
    for s in [
        "P4294967296Y",
        "P4294967296M",
        "P4294967296W",
        "P104249991375D",
        "PT9007199254740992S",
        "PT1M9007199254740932S",
        "PT100000000000000000000S",
    ] {
        assert_eq!(read(s), None);
    }
}

/// Formatting sums even very large integral subsecond fields exactly. Fixed
/// precision requires a seconds field even on a date-only duration.
#[test]
fn precision_and_carries() {
    let zero = read("-P0Y").unwrap();
    assert_eq!(write(zero, Some(9)), "PT0.000000000S");
    assert_eq!(write(read("P1D").unwrap(), Some(0)), "P1DT0S");
    assert_eq!(write(read("PT2H").unwrap(), Some(2)), "PT2H0.00S");
    let large =
        Duration::new([0., 0., 0., 0., 1., 1., 1., 1., 1., 9_007_199_254_740_992.0]).unwrap();
    assert_eq!(write(large, None), "PT1H1M9007200.255741992S");
}

/// Arbitrarily many leading zeros are legal, metered and cancellable;
/// malformed UTF-16 units never alias digits or designators.
#[test]
fn long_inputs() {
    let input = units(&format!("PT{}1S", "0".repeat(8192)));
    assert_eq!(parse(&input, Err), Err(input.len()));
    let mut checks = 0;
    assert_eq!(
        parse(&input, |_| {
            checks += 1;
            if checks == 50 { Err(50) } else { Ok(()) }
        }),
        Err(50)
    );
    assert_eq!(
        parse(&input, |_| Ok::<_, Infallible>(())).unwrap(),
        read("PT1S")
    );
    for pos in 0..4 {
        let mut input = units("PT1S");
        input[pos] = 0xd800;
        assert_eq!(parse(&input, |_| Ok::<_, Infallible>(())).unwrap(), None);
    }
}
