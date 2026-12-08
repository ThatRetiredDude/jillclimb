//! Moment Timezone 2026f, every generated `makeTestYear` row. Use the
//! pinned `testYear` clock and offset assertions. Zone guesses require the
//! host's local zone and `zoneAbbr` has no corresponding ECMAScript API.
//! This compares a particular IANA data release, including Link names.
//! No Moment scripts or helpers run in the subject or on the host.
//! IDs follow the sorted source path, then the original UTC year and
//! zero-based position. Alias names retain their own upstream rows.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;
use std::sync::Arc;

use jillclimb_observations::{Outcome, Result, Sha256};
use jillclimb_subject::{Grants, Observed, Subject};

// SHA-256 over an independent extraction of the input and the two
// expectations. Columns are ID, signed epoch seconds, hour, minute,
// second and signed seconds east. Decimal fields use no padding.
const PROJECTION: &str = "c992ea2468fdab2ea067f6e260ea9cfd64a00f4176c243defff188875a48b948";

struct Transition {
    zone: Arc<str>,
    millis: f64,
    clock: [i32; 3],
    east_seconds: i32,
}

impl Transition {
    fn parse(zone: &Arc<str>, year: &str, row: &str) -> Option<Self> {
        let text = row.strip_prefix("[\"")?.strip_suffix(']')?;
        let (date, rest) = text.split_once("\", \"")?;
        let (local, rest) = rest.split_once("\", \"")?;
        let (abbr, offset) = rest.split_once("\", ")?;
        if abbr.is_empty() || abbr.contains('"') || !date.starts_with(year) {
            return None;
        }
        // The fixture's sign is minutes west. The only fractional form is
        // an integer number of seconds divided by 60. Never round it.
        let west = if let Some(seconds) = offset.strip_suffix(" / 60") {
            seconds.parse::<i32>().ok()?
        } else {
            offset.parse::<i32>().ok()?.checked_mul(60)?
        };
        Some(Self {
            zone: Arc::clone(zone),
            millis: epoch_millis(date)?,
            clock: clock(local)?,
            east_seconds: west.checked_neg()?,
        })
    }

    fn compare(&self, observed: Observed) -> Outcome {
        let [hour, minute, second] = self.clock;
        let nanos = i64::from(self.east_seconds) * 1_000_000_000;
        let expected = format!("{hour}/{minute}/{second}/{nanos}");
        match observed {
            Observed::String(units) => {
                let Ok(actual) = String::from_utf16(&units) else {
                    return Outcome::Mismatch(format!("invalid clock or offset {units:?}"));
                };
                if actual == expected {
                    Outcome::Pass(format!("{} {actual}", self.millis))
                } else {
                    Outcome::Mismatch(format!("{} {actual:?}, expected {expected}", self.millis))
                }
            }
            Observed::Null => Outcome::Unsupported("missing Temporal method or getter".into()),
            other => Outcome::Mismatch(format!("expected four numeric fields, got {other:?}")),
        }
    }
}

fn decimal(text: &str, width: usize) -> Option<i32> {
    if text.len() != width || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn clock(text: &str) -> Option<[i32; 3]> {
    let (h, rest) = text.split_once(':')?;
    let (m, s) = rest.split_once(':')?;
    let [h, m, s] = [decimal(h, 2)?, decimal(m, 2)?, decimal(s, 2)?];
    (h < 24 && m < 60 && s < 60).then_some([h, m, s])
}

/// Translate only the UTC input. Clock and offset expectations come
/// directly from independent columns. Four-digit years give exact binary64
/// epoch milliseconds and bound all intermediate day counts.
fn epoch_millis(text: &str) -> Option<f64> {
    let (date, time) = text.strip_suffix("+00:00")?.split_once('T')?;
    let (year, tail) = date.split_once('-')?;
    let (month, day) = tail.split_once('-')?;
    let year = decimal(year, 4)?;
    let month = usize::try_from(decimal(month, 2)?).ok()?.checked_sub(1)?;
    let day = decimal(day, 2)?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let months = [
        31,
        28 + i32::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if year == 0 || day == 0 || day > *months.get(month)? {
        return None;
    }
    let prior = year - 1;
    let days = prior * 365 + prior / 4 - prior / 100
        + prior / 400
        + months[..month].iter().sum::<i32>()
        + day
        - 1
        - 719_162;
    let [h, m, s] = clock(time)?;
    Some(f64::from(days) * 86_400_000.0 + f64::from((h * 3600 + m * 60 + s) * 1000))
}

fn zone_name(name: &str) -> bool {
    name.split('/').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'-'))
    })
}

fn guess(line: &str, zone: &str, method: &str) -> bool {
    let prefix =
        format!("\"guess:by:{method}\" : helpers.makeTestGuess(\"{zone}\", {{ {method}: true");
    let Some(tail) = line
        .strip_prefix(&prefix)
        .and_then(|s| s.strip_suffix(" }),"))
    else {
        return false;
    };
    tail.is_empty()
        || tail
            .strip_prefix(", expect: \"")
            .and_then(|s| s.strip_suffix('"'))
            .is_some_and(zone_name)
}

/// Accept exactly the generated grammar. An unexpected statement, lost
/// group, or missing final record invalidates the inventory.
fn add_file(path: &str, file: &str, rows: &mut Vec<(String, Transition)>) -> Option<usize> {
    let mut lines = file.lines().map(str::trim).filter(|s| !s.is_empty());
    if lines.next()? != "\"use strict\";" {
        return None;
    }
    let require = lines.next()?;
    let name = lines
        .next()?
        .strip_prefix("exports[\"")?
        .strip_suffix("\"] = {")?;
    if !zone_name(name) || path != format!("tests/zones/{}.js", name.to_ascii_lowercase()) {
        return None;
    }
    let parent = "../".repeat(name.split('/').count());
    if require != format!("var helpers = require(\"{parent}helpers/helpers\");")
        || !guess(lines.next()?, name, "offset")
        || !guess(lines.next()?, name, "abbr")
    {
        return None;
    }
    let zone = Arc::from(name);
    let mut groups = 0;
    let mut prior = 0;
    loop {
        let (year, tail) = lines
            .next()?
            .strip_prefix('"')?
            .split_once("\" : helpers.makeTestYear(\"")?;
        let current = decimal(year, 4)?;
        if tail.strip_suffix("\", [")? != name || current <= prior {
            return None;
        }
        prior = current;
        groups += 1;
        let mut index = 0;
        loop {
            let line = lines.next()?;
            let comma = line.strip_suffix(',');
            let row = Transition::parse(&zone, year, comma.unwrap_or(line))?;
            rows.push((format!("{name}/{year}/{index}"), row));
            index += 1;
            if comma.is_none() {
                break;
            }
        }
        match lines.next()? {
            "])," => {}
            "])" => break,
            _ => return None,
        }
    }
    (lines.next()? == "};" && lines.next().is_none()).then_some(groups)
}

fn inventory() -> Result<Vec<(String, Transition)>> {
    let root = jillclimb_observations::upstream()?;
    let manifest = fs::read_to_string(root.join("manifest.tsv"))?;
    let mut rows = Vec::new();
    let mut zones = 0;
    let mut years = 0;
    let mut metadata = Vec::new();
    for entry in manifest.lines() {
        let (path, _) = entry.split_once('\t').ok_or("invalid source manifest")?;
        if path.starts_with("tests/zones/") {
            let file = fs::read_to_string(root.join(path))?;
            years += add_file(path, &file, &mut rows)
                .ok_or_else(|| format!("unexpected Moment transition syntax in {path}"))?;
            zones += 1;
        } else {
            metadata.push(path);
        }
    }
    assert_eq!(
        metadata,
        [
            "LICENSE",
            "data/meta/latest.json",
            "tests/helpers/helpers.js"
        ]
    );
    assert_eq!(zones, 597);
    assert_eq!(years, 108_903);
    let mut projection = Sha256::new();
    for (id, row) in &rows {
        let [h, m, s] = row.clock;
        let seconds = row.millis / 1000.0;
        let east = row.east_seconds;
        projection.update(format!("{id}\t{seconds}\t{h}\t{m}\t{s}\t{east}\n").as_bytes());
    }
    assert_eq!(projection.finish(), PROJECTION);
    Ok(rows)
}

// Only a validated zone and the input instant reach the guest. Require
// four Number observations and keep nanosecond precision in the result.
fn probe(zone: &str) -> String {
    assert!(zone_name(zone));
    format!(
        r"(function(ms) {{
            if (typeof Temporal === 'undefined' || typeof Temporal.Instant !== 'function' ||
                typeof Temporal.Instant.fromEpochMilliseconds !== 'function' ||
                typeof Temporal.Instant.prototype.toZonedDateTimeISO !== 'function')
                return null;
            var z = Temporal.Instant.fromEpochMilliseconds(ms).toZonedDateTimeISO('{zone}');
            var h = z.hour, m = z.minute, s = z.second, n = z.offsetNanoseconds;
            if (h === undefined || m === undefined || s === undefined || n === undefined)
                return null;
            if (typeof h !== 'number' || typeof m !== 'number' ||
                typeof s !== 'number' || typeof n !== 'number')
                return typeof h + '/' + typeof m + '/' + typeof s + '/' + typeof n;
            return h + '/' + m + '/' + s + '/' + n;
        }})"
    )
}

fn evaluate(subject: &Subject, rows: &[Transition]) -> Vec<Outcome> {
    let mut outcomes = Vec::with_capacity(rows.len());
    for zone in rows.chunk_by(|a, b| a.zone == b.zone) {
        let run = subject.run(Grants::default(), |session| {
            let value = session.script(&probe(&zone[0].zone))?;
            let Observed::Object(function) = value else {
                return Err(jillclimb_subject::Error::Setup(format!(
                    "missing zone projection {value:?}"
                )));
            };
            let mut results = Vec::with_capacity(zone.len());
            for row in zone {
                let result = match session.call(&function, &[row.millis]) {
                    Ok(observed) => row.compare(observed),
                    Err(error) => error.into(),
                };
                results.push(result);
            }
            Ok(results)
        });
        match run.result {
            Ok(results) => outcomes.extend(results),
            Err(error) => outcomes.extend(vec![Outcome::from(error); zone.len()]),
        }
    }
    outcomes
}

/// Each instant in the complete generated zone tree needs both official
/// assertions. Fresh finite realms share only the unmodified probe per batch.
#[test]
fn transitions() -> Result<()> {
    let cases = inventory()?;
    let subject = Subject::new()?;
    jillclimb_observations::run_batches(cases, 32, |rows| evaluate(&subject, rows))
}

/// Input conversion preserves exact UTC seconds on both sides of the epoch
/// and rejects invalid Gregorian dates, components and non-UTC timestamps.
#[test]
fn utc_conversion() {
    assert_eq!(epoch_millis("1969-12-31T23:59:59+00:00"), Some(-1000.0));
    assert_eq!(epoch_millis("1970-01-01T00:00:00+00:00"), Some(0.0));
    assert_eq!(
        epoch_millis("2000-02-29T00:00:00+00:00"),
        Some(951_782_400_000.0)
    );
    for invalid in [
        "1900-02-29T00:00:00+00:00",
        "2100-02-29T00:00:00+00:00",
        "1970-13-01T00:00:00+00:00",
        "1970-00-01T00:00:00+00:00",
        "1970-02-30T00:00:00+00:00",
        "1970-01-01T24:00:00+00:00",
        "1970-01-01T00:60:00+00:00",
        "1970-01-01T00:00:60+00:00",
        "1970-01-01T00:00:00-00:30",
    ] {
        assert_eq!(epoch_millis(invalid), None);
    }
}

/// A wrong clock, reversed or rounded offset, missing getter or absent
/// completion fails independently. Abbreviations never replace the offset.
#[test]
fn requires_both_observations() {
    let zone = Arc::from("Europe/Paris");
    let row = Transition::parse(
        &zone,
        "1900",
        r#"["1900-01-01T00:00:00+00:00", "00:09:21", "PMT", -561 / 60]"#,
    )
    .unwrap();
    assert_eq!(row.east_seconds, 561);
    let string = |s: &str| Observed::String(s.encode_utf16().collect());
    assert!(matches!(
        row.compare(string("0/9/21/561000000000")),
        Outcome::Pass(_)
    ));
    for observed in [
        string("0/9/21/-561000000000"),
        string("0/9/21/540000000000"),
        string("0/9/20/561000000000"),
        string("0/9/21"),
        Observed::Undefined,
        Observed::Boolean(false),
    ] {
        assert!(matches!(row.compare(observed), Outcome::Mismatch(_)));
    }
    assert!(matches!(
        row.compare(Observed::Null),
        Outcome::Unsupported(_)
    ));
    assert!(!zone_name("x'y"));
    assert!(!zone_name("../UTC"));
}

/// The generated grammar admits no unexamined lines. A truncated group,
/// changed zone, arbitrary offset expression or extra operation is invalid.
#[test]
fn rejects_damaged_fixtures() {
    let file = r#""use strict";
        var helpers = require("../helpers/helpers");
        exports["UTC"] = {
            "guess:by:offset" : helpers.makeTestGuess("UTC", { offset: true }),
            "guess:by:abbr" : helpers.makeTestGuess("UTC", { abbr: true }),
            "2001" : helpers.makeTestYear("UTC", [
                ["2001-01-01T00:00:00+00:00", "00:00:00", "UTC", 0]
            ])
        };"#;
    let path = "tests/zones/utc.js";
    let mut rows = Vec::new();
    assert_eq!(add_file(path, file, &mut rows), Some(1));
    assert_eq!(rows[0].0, "UTC/2001/0");
    for damaged in [
        file.replace("])", ""),
        file.replace("makeTestYear(\"UTC", "makeTestYear(\"Etc/UTC"),
        file.replace("2001-01", "2000-01"),
        file.replace(", 0]", ", 1 - 1]"),
        format!("{file}\nmoreTests();"),
    ] {
        assert_eq!(add_file(path, &damaged, &mut Vec::new()), None);
    }
}
