//! Validate and pack numerical year records from Unicode ICU4X 2.4.
//! Inputs come from the `east_asian_traditional` and `hijri` data tables
//! at <https://github.com/unicode-org/icu4x/tree/icu@2.4.0/components/calendar/src/cal>.
//! See `vendor/icu4x/years.txt` in the lunar builtin for source hashes. No ICU code is built or run.

#![forbid(unsafe_code)]

use std::{env, fs};

use jillclimb_gregorian::Date;

fn emit(data: &str, name: &str) {
    let hijri = name == "ummalqura";
    let (mut year, mut serial) = if hijri { (1300, 1300 * 12) } else { (1900, 0) };
    let mut expected = None;
    println!("{name}: &[");
    for row in data.lines().filter(|line| !line.starts_with('#')) {
        let mut tokens = row.split_ascii_whitespace();
        let source = tokens.next().unwrap();
        assert!(matches!(source, "qing" | "china" | "korea" | "ummalqura"));
        if source != name && (source != "qing" || hijri) {
            continue;
        }
        assert_eq!(tokens.next().unwrap().parse::<i32>().unwrap(), year);
        let mut date = tokens.next().unwrap().split('-');
        let iso = date.next().unwrap().parse().unwrap();
        let month = date.next().unwrap().parse().unwrap();
        let day = date.next().unwrap().parse().unwrap();
        assert!(date.next().is_none());
        let start = Date::new(iso, month, day).unwrap().epoch_days();
        if let Some(day) = expected {
            assert_eq!(day, start);
        }
        if !hijri {
            assert!(iso == year && month <= 2);
        }
        let leap_month = match tokens.next().unwrap().parse::<u32>().unwrap() {
            0 => None,
            leap @ 2..=13 if !hijri => Some(leap),
            _ => panic!("invalid leap month"),
        };
        let mut long = 0u16;
        let months = if leap_month.is_some() { 13 } else { 12 };
        for ordinal in 0..months {
            match tokens.next().unwrap() {
                "29" => {}
                "30" => long |= 1 << ordinal,
                _ => panic!("invalid month length"),
            }
        }
        assert!(tokens.next().is_none());
        let days = 29 * months + i32::try_from(long.count_ones()).unwrap();
        assert!(matches!(days, 353..=355 | 383..=385));
        println!(
            "Year {{ year: {year}, start: {start}, leap_month: {leap_month:?}, serial: {serial}, long: {long} }},"
        );
        expected = Some(start + days);
        year += 1;
        serial += months;
    }
    assert_eq!(year, if hijri { 1601 } else { 2103 });
    println!("],");
}

fn main() {
    let data = fs::read_to_string(env::args_os().nth(1).unwrap()).unwrap();
    println!("Tables {{");
    for name in ["china", "korea", "ummalqura"] {
        emit(&data, name);
    }
    println!("}}");
}
