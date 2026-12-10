#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error;

use jillclimb_date::Time;
use jillclimb_date_string::{Format, FormatError, MAX_UNITS, parse};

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

/// Slash dates use month/day/four-digit year and the space-delimited local clock.
#[test]
fn parses_month_first() {
    for (input, iso) in [
        ("1/1/2007 1:11:11", "2007-01-01T01:11:11Z"),
        ("2/9/0099", "1999-02-09"),
        ("1970/1/1", "1970"),
        ("1/1/70", "1970"),
        ("1/1/19700", "+019700-01-01"),
        ("12/31/1969 24:00", "1970"),
        ("02/29/2000 01:02:03.4+02:00", "2000-02-28T23:02:03.400Z"),
    ] {
        assert_eq!(millis(input), Some(millis(iso).unwrap()), "{input}");
    }
    for input in [
        "13/1/1970",
        "0/1/1970",
        "1/0/1970",
        "1/32/1970",
        "1/1970",
        "1/1/1970T00:00",
        "1/1/1970 1:60",
        "1/1/1970 24:01",
        "1/1/1970 1:11:11x",
    ] {
        assert_eq!(millis(input), None, "{input}");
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
        "Sat, 01 Jan 000 00:00:00 GMT",
        "Thu, 01 Jan 01970 00:00:00 GMT",
        "Sat, 01 Jan 0010000 00:00:00 GMT",
        "Sat, 13 Sep 275760 00:00:01 GMT",
        "Mon Apr 19 -271821 23:59:59 GMT+0000",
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
    let error = Format::Iso.write(None, &mut scratch).unwrap_err();
    assert_eq!(error, FormatError::InvalidTime);
    assert_eq!(error.to_string(), "invalid time value");
    assert!(error.source().is_none());
    assert_ne!(
        error.to_string(),
        FormatError::InvalidRepresentation.to_string()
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

/// A complete year-first date may use an unpadded space-separated clock.
/// Offsets apply before clipping, and short fractions are decimal seconds.
#[test]
fn complete_dates() {
    for (input, expected) in [
        ("1970-1-1 0:0", 0),
        ("1970-1-1 0:0:1.34Z", 1340),
        ("+001970-01-1 0:1:0.004+0001", 4),
        ("1970-01-01T00:00:00.2Z", 200),
        ("1970-01-01T00:00:00.02+00:00", 20),
        ("1969-12-31 24:0:0.0", 0),
        ("1969-12-31 16:0-08", 0),
        ("-271821-4-19 23:59-00:01", -LIMIT),
        ("+275760-9-13 23:59+2359", LIMIT),
    ] {
        assert_eq!(millis(input), Some(expected), "{input}");
    }
}

/// The space-delimited form cannot rescue invalid dates, partial offsets,
/// unpadded T forms, or values outside the clipped instant range.
#[test]
fn invalid_complete_dates() {
    for input in [
        "1970-1-1",
        "1970-1-1T00:00",
        "1970-01-01T0:00",
        "1970-01-01T00:00-07",
        "1970-01-01T00:00+0300",
        "1970-01 0:0",
        "1970-0-1 0:0",
        "1970-1-32 0:0",
        "1970-1-1  0:0",
        "1970-1-1 0:60",
        "1970-1-1 24:0:0.01",
        "1970-1-1 0:0:0.",
        "1970-1-1 0:0:0.1234",
        "1970-1-1 0:0+1",
        "1970-1-1 0:0-012",
        "1970-1-1 0:0+02:",
        "1970-1-1 0:0+24:00",
        "1970-1-1 0:0-0060",
        "1970-1-1 0:0Z\0",
        "-000000-1-1 0:0",
        "-271821-4-19 23:59:59.999",
        "+275760-9-13 0:0:0.1",
    ] {
        assert_eq!(millis(input), None, "{input}");
    }
}

/// Short years use a fixed century cutoff only in slash and month-name dates.
/// A first number in 1 through 31 stays a month or day, even when padded.
#[test]
fn slash_and_named_dates() {
    for (text, expected) in [
        ("1/1/00", 946_684_800_000),
        ("01/02/0001", 978_393_600_000),
        ("0001/01/02", 1_009_843_200_000),
        ("1/1/49", 2_493_072_000_000),
        ("50/1/1", -631_152_000_000),
        ("jAn 1 70", 0),
        ("1 70 jan", 0),
        ("1970 1 JAN", 0),
        ("jan 0 1", 946_684_800_000),
        ("1 JAN 100", -59_011_459_200_000),
        ("1/1/999", -30_641_760_000_000),
        ("1970/2/30", 5_184_000_000),
        ("29 FEB 1900", -2_203_891_200_000),
        ("275760 sep 13", LIMIT),
    ] {
        assert_eq!(millis(text), Some(expected), "{text}");
    }
    for (month, name) in [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ]
    .into_iter()
    .enumerate()
    {
        let month = month + 1;
        for year in 0..100 {
            let full = year + if year < 50 { 2000 } else { 1900 };
            let expected = millis(&format!("{full}-{month:02}-28")).unwrap();
            for text in [
                format!("{month}/28/{year}"),
                format!("{name} 28 {year}"),
                format!("28 {name} {year}"),
                format!("28 {year} {name}"),
            ] {
                assert_eq!(millis(&text), Some(expected), "{text}");
            }
            if year == 0 || year > 31 {
                for text in [
                    format!("{year}/{month}/28"),
                    format!("{name} {year} 28"),
                    format!("{year} {name} 28"),
                    format!("{year} 28 {name}"),
                ] {
                    assert_eq!(millis(&text), Some(expected), "{text}");
                }
            }
        }
    }
}

/// The fallback consumes exactly three ASCII fields and cannot reinterpret
/// invalid ISO strings, clipped instants, or missing or duplicated months.
#[test]
fn invalid_short_dates() {
    for text in [
        "99/1/99",
        "13/13/13",
        "0/10/0",
        "31/1/1",
        "70/0/1",
        "jan 0 0",
        "jan 1999 1999",
        "275760/9/14",
        "1/1/1000000",
        "1 jan jan",
        "1 1 70",
        "1-1-70",
        "jan/1/70",
        "1/1 70",
        "1/1/",
        "1//1/70",
        "/1/70",
        "1  jan 70",
        "1 jan 70 ",
        "1/1/70/1",
        "1/1/70Z",
        "1/1/+70",
        "1/1/70\0",
        "１/1/70",
        "1 Ĵan 70",
        "1 zzz 70",
        "1 march 70",
        "1970-00-01",
        "-000000-01-01",
        "+275760-09-14",
        "1970-01-01T24:01Z",
    ] {
        assert_eq!(millis(text), None, "{text:?}");
    }
    assert_eq!(parse(&[49, 32, 74, 0xd800, 110, 32, 55, 48]), None);
}
