//! All Gay binary64 shortest, fixed and precision records in google/double-conversion.
//! The single-precision table and internal C++ tests fall outside this profile.
//! The original BSD-3-Clause license and V8 file notices accompany the runfiles.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;

use jillclimb_observations::{Outcome, Result, Sha256};
use jillclimb_subject::{CompileOptions, Grants, Observed, Subject};

const ROWS: usize = 100_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Table {
    Shortest,
    Fixed,
    Precision,
}

impl Table {
    fn file(self) -> &'static str {
        match self {
            Self::Shortest => "gay-shortest.cc",
            Self::Fixed => "gay-fixed.cc",
            Self::Precision => "gay-precision.cc",
        }
    }

    fn read(self, source: &str, cases: &mut Vec<(String, Case)>) -> Result<()> {
        let (_, table) = source
            .split_once("[] = {\n")
            .ok_or("missing record table")?;
        let (table, tail) = table.split_once("\n};").ok_or("unterminated table")?;
        if tail.contains("[] = {") {
            return Err("extra table".into());
        }
        let table = table.strip_suffix(',').unwrap_or(table);
        let start = cases.len();
        let mut projection = Sha256::new();
        for (index, row) in table.split(",\n").enumerate() {
            let id = format!("{}/{:06}", self.file(), index + 1);
            let case = self.record(row).map_err(|error| format!("{id}: {error}"))?;
            let line = format!(
                "{id}\t{:016x}\t{}\t{}\n",
                case.input.to_bits(),
                case.parameter(),
                case.expected
            );
            projection.update(line.as_bytes());
            cases.push((id, case));
        }
        if cases.len() - start != ROWS {
            return Err(format!("unexpected table length in {}", self.file()).into());
        }
        // Independent integer arithmetic checked the input bits against
        // neighboring rounding boundaries and the digits against tie rules.
        // A changed projection must fail even if every row ID stays the same.
        let approved = match self {
            Self::Shortest => "9c3a5d198ca099c3c0a4a2691381a9ce5f16ab541439cbcdedaaa213808b3add",
            Self::Fixed => "7086eb5c9fcb78a15222e2d07dc1bd44e99dfc970cf4b096086506de55b29325",
            Self::Precision => "8e24c9b48f504467e4da05e557c3a5c653b887726dee444dd5d082dd65d978e6",
        };
        if projection.finish() != approved {
            return Err(format!("changed fixture projection in {}", self.file()).into());
        }
        Ok(())
    }

    fn record(self, row: &str) -> Result<Case> {
        let body = row
            .strip_prefix("  {")
            .and_then(|s| s.strip_suffix('}'))
            .ok_or("invalid record delimiters")?;
        let mut fields = body.split(", ");
        // Decode the input column independently. Never pass the expected
        // digits through the guest's numeric parser or derive bits from them.
        let input: f64 = fields.next().ok_or("missing input")?.parse()?;
        if !input.is_finite() || input <= 0.0 || (self == Self::Fixed && input >= 1e21) {
            return Err("input outside the binary64 profile".into());
        }
        let count = match self {
            Self::Shortest => 0,
            Self::Fixed | Self::Precision => fields.next().ok_or("missing count")?.parse()?,
        };
        let digits = fields
            .next()
            .and_then(|s| s.strip_prefix('"'))
            .and_then(|s| s.strip_suffix('"'))
            .ok_or("invalid coefficient delimiters")?;
        let point = fields.next().ok_or("missing point")?.parse()?;
        if fields.next().is_some() {
            return Err("extra field".into());
        }
        let expected = match self {
            Self::Shortest => jillclimb_decimal_spelling::shortest(false, digits, point)?,
            Self::Fixed => jillclimb_decimal_spelling::fixed(digits, point, count)?,
            Self::Precision => jillclimb_decimal_spelling::precision(digits, point, count)?,
        };
        Ok(Case {
            table: self,
            input,
            count,
            expected,
        })
    }
}

struct Case {
    table: Table,
    input: f64,
    count: u8,
    expected: String,
}

impl Case {
    fn parameter(&self) -> String {
        match self.table {
            Table::Shortest => "-".to_owned(),
            Table::Fixed | Table::Precision => self.count.to_string(),
        }
    }

    fn observe(&self, actual: std::result::Result<Observed, jillclimb_subject::Error>) -> Outcome {
        let expected = Observed::String(self.expected.encode_utf16().collect());
        self.annotate(Outcome::compare(actual, &expected))
    }

    fn annotate(&self, outcome: Outcome) -> Outcome {
        let count = self.parameter();
        let bits = self.input.to_bits();
        outcome.with_detail(&format!("bits={bits:016x} n={count}"))
    }
}

/// Pure methods use one isolated realm per batch. Only numeric inputs
/// reach the callee. Retire the realm after an error and try the next row.
#[test]
fn binary64_formatting() -> Result<()> {
    let root = jillclimb_observations::upstream()?.join("test/cctest");
    let mut cases = Vec::with_capacity(3 * ROWS);
    for table in [Table::Shortest, Table::Fixed, Table::Precision] {
        table.read(&fs::read_to_string(root.join(table.file()))?, &mut cases)?;
    }
    let subject = Subject::new()?;
    let compile = |source| {
        subject
            .compile(source, CompileOptions::default())
            .map_err(Outcome::from)
    };
    let shortest = compile("x => x.toString()");
    let fixed = compile("(x, n) => x.toFixed(n)");
    let precision = compile("(x, n) => x.toPrecision(n)");
    jillclimb_observations::run_batches(cases, 100, |batch| {
        let mut outcomes = Vec::with_capacity(batch.len());
        while let Some(first) = batch.get(outcomes.len()) {
            let code = match first.table {
                Table::Shortest => &shortest,
                Table::Fixed => &fixed,
                Table::Precision => &precision,
            };
            let code = match code {
                Ok(code) => code,
                Err(error) => {
                    outcomes.push(first.annotate(error.clone()));
                    continue;
                }
            };
            let run = subject.run(Grants::default(), |session| {
                let Observed::Object(callee) = session.execute(code)? else {
                    return Err(jillclimb_subject::Error::Setup(
                        "expected a function".into(),
                    ));
                };
                let mut replies = Vec::with_capacity(batch.len() - outcomes.len());
                for row in &batch[outcomes.len()..] {
                    if row.table != first.table {
                        break;
                    }
                    let args = [row.input, f64::from(row.count)];
                    let args = if row.table == Table::Shortest {
                        &args[..1]
                    } else {
                        &args[..]
                    };
                    let result = session.call(&callee, args);
                    let failed = result.is_err();
                    replies.push(row.observe(result));
                    if failed {
                        break;
                    }
                }
                Ok(replies)
            });
            match run.result {
                Ok(replies) => outcomes.extend(replies),
                Err(error) => outcomes.push(first.observe(Err(error))),
            }
        }
        outcomes
    })
}

/// A wrong type, truncated padding, lost surrogates and missing calls
/// cannot masquerade as an expected string.
#[test]
fn reject_wrong_observations() -> Result<()> {
    let row = Table::Fixed.record(r#"  {1.25e+00, 3, "125", 1}"#)?;
    for actual in [
        Observed::Undefined,
        Observed::Number(1.25),
        Observed::String("1.25".encode_utf16().collect()),
        Observed::String(vec![0xd800]),
    ] {
        assert!(matches!(row.observe(Ok(actual)), Outcome::Mismatch(_)));
    }
    Ok(())
}

/// Missing or surplus fields, invalid inputs and unsupported formatting
/// ranges must invalidate the inventory instead of disappearing from it.
#[test]
fn reject_malformed_records() {
    for row in [
        r#"  {2.5, "3", 1}"#,
        r#"  {2.5, 0, "3", 1, 0}"#,
        r#"  {NaN, 0, "3", 1}"#,
        r#"  {-0.0, 0, "", 0}"#,
        r#"  {1e21, 0, "1", 22}"#,
        r#"  {2.5, 101, "25", 1}"#,
        r#"  {2.5, 1, 25, 1}"#,
        r#"  {2.5, 0, "3", 1"#,
    ] {
        assert!(Table::Fixed.record(row).is_err(), "{row}");
    }
    assert!(Table::Precision.record(r#"  {2.5, 0, "3", 1}"#).is_err());
    assert!(Table::Shortest.record(r#"  {2.5, 0, "25", 1}"#).is_err());
}
