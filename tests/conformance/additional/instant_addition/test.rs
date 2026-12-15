//! TC39 polyfill instantaddition only. Use all 34 epoch values and every
//! duration the upstream filter accepts (154 of 348). Its exclusions are
//! one blank and 193 durations with nonzero years, months, weeks or days.
//! Each snapshot key is a case, in file order. The driver, its clock,
//! polyfill and snapshot update machinery are never run. See `vendor/temporal/LICENSE`.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeMap;
use std::fs;

use jillclimb_observations::{Outcome, Result, Sha256};
use jillclimb_subject::{Error, ErrorKind, Observed, Subject};

const DRIVER: &str = include_str!("vendor/temporal/arithmetic.js");
const LABELS: &str = include_str!("vendor/temporal/inputs.tsv");

struct Case<'a> {
    epoch: &'a str,
    fields: &'a str,
    operation: Operation,
    expected: String,
}

impl Case<'_> {
    fn script(&self) -> String {
        let (method, inverse) = match self.operation {
            Operation::Add => ("add", "subtract"),
            Operation::Subtract => ("subtract", "add"),
        };
        format!(
            "{DRIVER}\n\
             typeof Temporal === 'undefined' || typeof Temporal.Instant !== 'function' || \
             typeof Temporal.Duration !== 'function' ? 'missing Temporal constructor' : \
             arithmetic(new Temporal.Instant({}), new Temporal.Duration({}), '{method}', '{inverse}');",
            self.epoch, self.fields,
        )
    }

    fn compare(&self, observed: std::result::Result<Observed, Error>) -> Outcome {
        if let Ok(Observed::String(units)) = &observed {
            for missing in ["missing Temporal constructor", "missing Temporal method"] {
                if units.iter().copied().eq(missing.encode_utf16()) {
                    return Outcome::Unsupported(format!("String({missing:?})"));
                }
            }
        }
        Outcome::compare(
            observed,
            &Observed::String(self.expected.encode_utf16().collect()),
        )
    }
}

#[derive(Clone, Copy)]
enum Operation {
    Add,
    Subtract,
}

struct Inputs<'a> {
    instants: BTreeMap<&'a str, &'a str>,
    durations: BTreeMap<&'a str, &'a str>,
}

impl<'a> Inputs<'a> {
    // Each line of inputs.tsv maps a 1-based support.mjs line to its original
    // snapshot label. Use the actual constructor expressions and arities.
    // Parsing labels as ISO durations would lose overflowing subsecond units.
    fn read(support: &'a str) -> Result<Self> {
        let mut digest = Sha256::new();
        digest.update(LABELS.as_bytes());
        if digest.finish() != "8775074016e77a3123492e454a46791f2f86df46a80bc8e8b8c1e7af9d55ed1e" {
            return Err("input label digest mismatch".into());
        }
        let mut instants = BTreeMap::new();
        let mut durations = BTreeMap::new();
        let mut labels = LABELS.lines();
        let mut lines = support.lines().enumerate();
        for (table, count) in [
            ("interestingDurations", 208),
            ("randomCalendarDurations", 20),
            ("randomHumanScaleCalendarDurations", 50),
            ("randomNonCalendarDurations", 20),
            ("randomHumanScaleTimeOnlyDurations", 50),
            ("interestingEpochNs", 34),
        ] {
            let header = format!("const {table} = [");
            lines
                .find(|(_, line)| line.ends_with(&header))
                .ok_or("missing input table")?;
            let mut rows = 0;
            loop {
                let (index, line) = lines.next().ok_or("unterminated input table")?;
                let line = line.split_once("//").map_or(line, |(code, _)| code).trim();
                if line == "];" {
                    break;
                }
                if line.is_empty() {
                    continue;
                }
                rows += 1;
                let expression = line.strip_suffix(',').unwrap_or(line);
                let (map, args) = if table == "interestingEpochNs" {
                    (&mut instants, expression)
                } else {
                    let fields = expression
                        .strip_prefix('[')
                        .and_then(|s| s.strip_suffix(']'))
                        .ok_or("invalid duration row")?;
                    // Every blank or non-time row in this pin either omits all
                    // six time units or has a nonzero leading calendar/day unit.
                    if !fields.starts_with("0, 0, 0, 0, ") {
                        continue;
                    }
                    (&mut durations, fields)
                };
                let (row, label) = labels
                    .next()
                    .and_then(|s| s.split_once('\t'))
                    .ok_or("missing input label")?;
                if row.parse::<usize>()? != index + 1 || map.insert(label, args).is_some() {
                    return Err(format!("wrong or duplicate input label at {}", index + 1).into());
                }
            }
            if rows != count {
                return Err(format!("wrong input count in {table}").into());
            }
        }
        if labels.next().is_some() || instants.len() != 34 || durations.len() != 154 {
            return Err("incomplete input mapping".into());
        }
        Ok(Self {
            instants,
            durations,
        })
    }

    fn cases(&self, snapshot: &str) -> Result<Vec<(String, Case<'a>)>> {
        let mut answers = read_answers(snapshot)?;
        let mut cases = Vec::new();
        for (operation, sign) in [(Operation::Add, '+'), (Operation::Subtract, '-')] {
            let reference = format!("1970-01-01T00:00:00Z{sign}PT0.000000001S");
            let witness = *answers
                .get(reference.as_str())
                .ok_or("missing range witness")?;
            if witness == "RangeError" {
                return Err("range witness must be successful".into());
            }
            for (&timestamp, &epoch) in &self.instants {
                for (&units, &fields) in &self.durations {
                    let key = format!("{timestamp}{sign}{units}");
                    let answer = answers.remove(key.as_str()).ok_or("missing snapshot key")?;
                    let expected = if answer == "RangeError" {
                        format!("{timestamp}|{units}|RangeError|{witness}")
                    } else {
                        format!("{timestamp}|{units}|equal|{answer}")
                    };
                    cases.push((
                        key,
                        Case {
                            epoch,
                            fields,
                            operation,
                            expected,
                        },
                    ));
                }
            }
        }
        if !answers.is_empty() {
            return Err("unused snapshots".into());
        }
        cases.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
        Ok(cases)
    }
}

// This pinned JSON object contains only unescaped ASCII string pairs.
fn read_answers(snapshot: &str) -> Result<BTreeMap<&str, &str>> {
    let content = snapshot
        .trim_end()
        .strip_prefix("{\n")
        .and_then(|s| s.strip_suffix("\n}"))
        .ok_or("invalid snapshot header")?;
    let mut answers = BTreeMap::new();
    for row in content.split(",\n") {
        let (key, answer) = row
            .strip_prefix("  \"")
            .and_then(|s| s.strip_suffix('"'))
            .and_then(|s| s.split_once("\": \""))
            .ok_or("invalid snapshot entry")?;
        for field in [key, answer] {
            if field.is_empty()
                || field
                    .bytes()
                    .any(|b| !b.is_ascii_graphic() || matches!(b, b'"' | b'\\' | b'|'))
            {
                return Err("invalid snapshot string".into());
            }
        }
        if answers.insert(key, answer).is_some() {
            return Err(format!("duplicate snapshot {key}").into());
        }
    }
    Ok(answers)
}

/// Every input pair and direction consumes its unique snapshot and checks
/// the inverse operation, or an isolated `RangeError` with a positive witness.
#[test]
fn instant_addition() -> Result<()> {
    let dir = jillclimb_observations::upstream()?.join("polyfill/test/thorough");
    let support = fs::read_to_string(dir.join("support.mjs"))?;
    let inputs = Inputs::read(&support)?;
    let cases = inputs.cases(&fs::read_to_string(
        dir.join("instantaddition.snapshot.json"),
    )?)?;
    let subject = Subject::new()?;
    jillclimb_observations::run(cases, |case| case.compare(subject.script(&case.script())))
}

/// Throws during setup, rendering, an inverse or the positive witness must
/// escape. A wrong exception kind and a failed equality cannot earn credit.
#[test]
fn reject_spurious_matches() -> Result<()> {
    let subject = Subject::new()?;
    let normal = Case {
        epoch: "0n",
        fields: "0,0,0,0,0,0,0,0,0,1",
        operation: Operation::Add,
        expected: "1970-01-01T00:00:00Z|PT0.000000001S|equal|1970-01-01T00:00:00.000000001Z".into(),
    };
    let range = Case {
        epoch: "8640000000000000000000n",
        expected:
            "+275760-09-13T00:00:00Z|PT0.000000001S|RangeError|1970-01-01T00:00:00.000000001Z"
                .into(),
        ..normal
    };
    for case in [&normal, &range] {
        let result = case.compare(subject.script(&case.script()));
        assert!(matches!(result, Outcome::Pass(_)), "{result:?}");
    }
    for (case, setup, kind) in [
        (
            &range,
            "Temporal.Duration = function(){ throw new RangeError(); }",
            ErrorKind::Range,
        ),
        (
            &range,
            "Temporal.Instant.prototype.add = function(){ throw new RangeError(); }",
            ErrorKind::Range,
        ),
        (
            &range,
            "Temporal.Instant.prototype.add = function(){ throw new TypeError(); }",
            ErrorKind::Type,
        ),
        (
            &normal,
            "Temporal.Instant.prototype.subtract = function(){ throw new RangeError(); }",
            ErrorKind::Range,
        ),
        (
            &normal,
            "Temporal.Instant.prototype.add = function(){ return {toString(){ throw new RangeError(); }}; }",
            ErrorKind::Range,
        ),
    ] {
        let result = subject.script(&format!("'use strict'; {setup};\n{}", case.script()));
        assert!(
            matches!(&result, Err(Error::Throw(Some(k), _)) if *k == kind),
            "{setup}: {result:?}"
        );
        assert!(!matches!(case.compare(result), Outcome::Pass(_)));
    }
    let source = format!(
        "'use strict'; Temporal.Instant.prototype.equals = () => false;\n{}",
        normal.script()
    );
    let result = subject.script(&source);
    assert!(
        matches!(&result, Ok(Observed::String(units)) if String::from_utf16(units)?.contains("|unequal|"))
    );
    assert!(matches!(normal.compare(result), Outcome::Mismatch(_)));
    let source = format!(
        "'use strict'; Temporal.Instant.prototype.add = undefined;\n{}",
        range.script()
    );
    assert!(matches!(
        range.compare(subject.script(&source)),
        Outcome::Unsupported(_)
    ));
    Ok(())
}

/// Snapshot keys must pair one-to-one with the complete input product.
#[test]
fn reject_changed_keys() -> Result<()> {
    let dir = jillclimb_observations::upstream()?.join("polyfill/test/thorough");
    let support = fs::read_to_string(dir.join("support.mjs"))?;
    let inputs = Inputs::read(&support)?;
    let snapshot = fs::read_to_string(dir.join("instantaddition.snapshot.json"))?;
    let first = snapshot.lines().nth(1).ok_or("missing first row")?;
    for replacement in [
        String::new(),
        format!("{first}\n{first}\n"),
        format!("  \"unused\": \"RangeError\",\n{first}\n"),
    ] {
        let changed = snapshot.replacen(&format!("{first}\n"), &replacement, 1);
        assert!(inputs.cases(&changed).is_err());
    }
    Ok(())
}
