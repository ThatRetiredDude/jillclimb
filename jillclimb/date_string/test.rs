#![forbid(unsafe_code)]
#![cfg(test)]

use date::Time;
use date_string::{Format, FormatError, MAX_UNITS, parse};

const LIMIT: i64 = 8_640_000_000_000_000;

fn millis(text: &str) -> Option<i64> {
    parse(&text.encode_utf16().collect::<Vec<_>>()).map(Time::as_millis)
}

fn show(format: Format, millis: i64) -> String {
    let time = Time::from_millis(millis).unwrap();
    let mut scratch = [0xffff; MAX_UNITS];
    let units = format.write(Some(time), &mut scratch).unwrap();
    String::from_utf16(units).unwrap()
}

/// Reduced forms default missing fields. Offsets can cross a day or a year.
#[test]
fn parses_iso() {
    for (text, expected) in [
        ("1970", 0),
        ("1970-02", 2_678_400_000),
        ("1970T01:00+01:00", 0),
        ("1970-01T01:02:03", 3_723_000),
        ("+001970-01-01T01:02:03.004Z", 3_723_004),
        ("1970-01-01T00:00+23:59", -86_340_000),
        ("1969-12-31T24:00", 0),
        ("1969-12-31T24:00:00.000+00:00", 0),
        ("1969-12-31T00:01:00.005-23:59", 5),
        ("0000-01-01", -62_167_219_200_000),
        ("+000000", -62_167_219_200_000),
        ("-000001", -62_198_755_200_000),
        ("0099", -59_042_995_200_000),
    ] {
        assert_eq!(millis(text), Some(expected), "{text}");
    }
}

/// `TimeClip` applies to the resulting instant, including at both limits.
#[test]
fn expanded_year_limits() {
    for (text, expected) in [
        ("-271821-04-20T00:00:00.000Z", Some(-LIMIT)),
        ("-271821-04-19T23:59:00.000-00:01", Some(-LIMIT)),
        ("-271821-04-19T23:59:59.999Z", None),
        ("+275760-09-13T00:00:00.000Z", Some(LIMIT)),
        ("+275760-09-13T23:59+23:59", Some(LIMIT)),
        ("+275760-09-13T23:59:00.001+23:59", None),
        ("+999999-01-01", None),
    ] {
        assert_eq!(millis(text), expected, "{text}");
    }
}

/// Out-of-bounds and incomplete forms never fall through to permissive parsing.
#[test]
fn invalid_input() {
    for text in [
        "",
        "197",
        "19700",
        "-000000-01-01T00:00Z",
        "+1970",
        "1970-00",
        "1970-13",
        "1970-01-00",
        "1970-01-32",
        "1970Z",
        "1970T",
        "1970T25:00",
        "1970T24:01",
        "1970T24:00:01",
        "1970T24:00:00.001",
        "1970T23:60",
        "1970T23:59:60",
        "1970T00:00.000",
        "1970T00:00:00.01",
        "1970T00:00:00.0000",
        "1970T00:00+24:00",
        "1970T00:00-12:60",
        "1970T00:00+00",
        "1970T00:00ZZ",
        "1970T00:00Z\0",
        "１９７０",
        "Thu Jan 00 1970 00:00:00 GMT+0000",
        "Fri, 01 Jan 1970 00:00:00 GMT",
        "Thu, 01 Jan 1970 00:00:00 GMT+0000",
        "Invalid Date",
    ] {
        assert_eq!(millis(text), None, "{text}");
    }
    assert_eq!(parse(&[0x31, 0x39, 0x37, 0xd800]), None);
    assert_eq!(parse(&[0x31; MAX_UNITS + 1]), None);
}

/// Years outside 0..=9999 expand to six signed digits only in ISO strings.
#[test]
fn renders_dates() {
    for (instant, iso, local) in [
        (
            -LIMIT,
            "-271821-04-20T00:00:00.000Z",
            "Tue Apr 20 -271821 00:00:00 GMT+0000",
        ),
        (
            -62_198_755_200_000,
            "-000001-01-01T00:00:00.000Z",
            "Fri Jan 01 -0001 00:00:00 GMT+0000",
        ),
        (
            -62_167_219_200_000,
            "0000-01-01T00:00:00.000Z",
            "Sat Jan 01 0000 00:00:00 GMT+0000",
        ),
        (
            -1,
            "1969-12-31T23:59:59.999Z",
            "Wed Dec 31 1969 23:59:59 GMT+0000",
        ),
        (
            253_402_300_800_000,
            "+010000-01-01T00:00:00.000Z",
            "Sat Jan 01 10000 00:00:00 GMT+0000",
        ),
        (
            LIMIT,
            "+275760-09-13T00:00:00.000Z",
            "Sat Sep 13 275760 00:00:00 GMT+0000",
        ),
    ] {
        assert_eq!(show(Format::Iso, instant), iso);
        assert_eq!(show(Format::Local, instant), local);
        assert_eq!(millis(iso), Some(instant));
        assert_eq!(millis(local), Some(instant - instant.rem_euclid(1000)));
    }
    assert_eq!(show(Format::Utc, -1), "Wed, 31 Dec 1969 23:59:59 GMT");
    assert_eq!(show(Format::Time, -1), "23:59:59 GMT+0000");
    assert_eq!(show(Format::Date, -1), "Wed Dec 31 1969");
}

/// ISO requires a valid time. Other formats have a specified invalid-date result.
#[test]
fn invalid_time() {
    let mut scratch = [0xffff; MAX_UNITS];
    assert_eq!(
        Format::Iso.write(None, &mut scratch),
        Err(FormatError::InvalidTime)
    );
    assert_eq!(scratch, [0xffff; MAX_UNITS]);
    for format in [Format::Local, Format::Utc, Format::Date, Format::Time] {
        let units = format.write(None, &mut scratch).unwrap();
        assert_eq!(String::from_utf16(units).unwrap(), "Invalid Date");
    }
}

/// Across the entire time range ISO round-trips milliseconds and the named forms
/// round-trip seconds, including negative instants and signed years.
#[test]
fn round_trip() {
    let mut state = 0x243f_6a88_85a3_08d3_u64;
    for _ in 0..2048 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let instant = state.cast_signed().rem_euclid(2 * LIMIT + 1) - LIMIT;
        let second = instant - instant.rem_euclid(1000);
        for (format, expected) in [
            (Format::Iso, instant),
            (Format::Utc, second),
            (Format::Local, second),
        ] {
            let text = show(format, instant);
            assert_eq!(millis(&text), Some(expected), "{instant} {text}");
        }
    }
}
