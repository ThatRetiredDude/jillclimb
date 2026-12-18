//! Generated Berkeley `TestFloat` 3e binary64 comparison profile.
//!
//! `//build/testfloat:regenerate` documents the offline build and reproduces
//! the complete level-1 output for the three operations below. IDs use the
//! operation and one-based line number. Keep repeated inputs. Other seeds,
//! levels, functions, rounding modes and formats are outside this profile.
//! In particular, JavaScript % differs from the IEEE remainder operation.
//!
//! `TestFloat` prints two operands, the `SoftFloat` result and the IEEE flags.
//! Supply only the two Numbers to JavaScript. Compare the primitive return
//! by `SameValue`, including signed zeros. ECMAScript specifies neither NaN
//! payloads nor IEEE status flags. Keep both in the frozen records.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeMap;
use std::env;
use std::fs;

use jillclimb_observations::{Outcome, Result, Sha256, call_batch, run_batches};
use jillclimb_subject::{Code, CompileOptions, Observed, Subject};

const OPERATIONS: [(&str, &str); 3] = [
    ("f64_add", include_str!("cases/add.js")),
    ("f64_mul", include_str!("cases/multiply.js")),
    ("f64_div", include_str!("cases/divide.js")),
];
// genCases_f64_ab_init uses 6 * (22 * 4)^2 for level 1.
const LINES: usize = 46_464;
const SHA256: &str = "1719460320b19efc6f06191ecbbcc52991340ad6c5943c894f0d21a3208386c4";

struct Row {
    source: &'static str,
    args: [f64; 2],
    expected: f64,
}

impl Row {
    fn parse(source: &'static str, line: &str) -> Option<Self> {
        let mut fields = line.split(' ');
        let mut field = |width| {
            let hex = fields.next()?;
            if hex.len() != width || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')) {
                return None;
            }
            u64::from_str_radix(hex, 16).ok()
        };
        let args = [f64::from_bits(field(16)?), f64::from_bits(field(16)?)];
        let expected = f64::from_bits(field(16)?);
        if field(2)? > 0x1f || fields.next().is_some() {
            return None;
        }
        Some(Self {
            source,
            args,
            expected,
        })
    }
}

fn inventory(text: &str) -> Result<Vec<(String, Row)>> {
    let mut hash = Sha256::new();
    hash.update(text.as_bytes());
    if hash.finish() != SHA256 {
        return Err("changed TestFloat records".into());
    }
    let mut lines = text.split_terminator('\n');
    let mut cases = Vec::with_capacity(LINES * OPERATIONS.len());
    for (op, source) in OPERATIONS {
        for number in 1..=LINES {
            let id = format!("{op}/{number:05}");
            let row = lines
                .next()
                .and_then(|line| Row::parse(source, line))
                .ok_or_else(|| format!("invalid TestFloat record {id}"))?;
            cases.push((id, row));
        }
    }
    if lines.next().is_some() {
        return Err("extra TestFloat records".into());
    }
    Ok(cases)
}

fn evaluate(subject: &Subject, code: &Code, rows: &[Row]) -> Vec<Outcome> {
    call_batch(
        subject,
        rows,
        |session| session.execute(code),
        |session, function, row| {
            let Observed::Object(callee) = function else {
                return Ok(Outcome::Mismatch(format!(
                    "expected function, got {function:?}"
                )));
            };
            let actual = session.call(callee, &row.args)?;
            Ok(Outcome::compare(
                Ok(actual),
                &Observed::Number(row.expected),
            ))
        },
    )
}

/// Execute one guest call per original record. Only immutable code crosses
/// batch boundaries. A fresh session owns each pure function.
#[test]
fn generated_binary64() -> Result<()> {
    let cases = inventory(&fs::read_to_string(env::var("VECTORS")?)?)?;
    let subject = Subject::new()?;
    let mut programs = BTreeMap::new();
    run_batches(cases, 256, |batch| {
        let mut results = Vec::with_capacity(batch.len());
        for group in batch.chunk_by(|a, b| a.source == b.source) {
            let source = group[0].source;
            let compiled = programs.entry(source).or_insert_with(|| {
                subject
                    .compile(source, CompileOptions::default())
                    .map_err(Outcome::from)
            });
            match compiled {
                Ok(code) => results.extend(evaluate(&subject, code, group)),
                Err(failure) => results.extend(vec![failure.clone(); group.len()]),
            }
        }
        results
    })
}

/// Reject malformed widths and flags, changed bytes and trailing fields
/// before supplying even a single operand to the subject.
#[test]
fn frozen_record_framing() {
    let sample = "0123456789ABCDEF 8000000000000000 7FF8000000000000 10";
    let row = Row::parse("", sample).unwrap();
    assert_eq!(row.args[0].to_bits(), 0x0123_4567_89ab_cdef);
    assert_eq!(row.args[1].to_bits(), (-0.0_f64).to_bits());
    assert!(row.expected.is_nan());
    for changed in [
        sample[1..].to_owned(),
        sample.replace('A', "a"),
        sample.replace(" 10", " 20"),
        sample.replace(" 10", ""),
        format!("{sample} 00"),
    ] {
        assert!(Row::parse("", &changed).is_none());
    }
    assert!(inventory(sample).is_err());
}

/// A missing function, implicit return, throw or wrong sign of zero
/// cannot stand in for the correctly computed result.
#[test]
fn numeric_completion_is_required() -> Result<()> {
    let subject = Subject::new()?;
    for source in [
        include_str!("cases/not_callable.js"),
        include_str!("cases/numeric_completion_is_required.js"),
        include_str!("cases/numeric_completion_is_required_2.js"),
        include_str!("cases/numeric_completion_is_required_3.js"),
    ] {
        let code = subject.compile(source, CompileOptions::default())?;
        let row = Row {
            source,
            args: [0.0, -1.0],
            expected: -0.0,
        };
        let outcomes = evaluate(&subject, &code, &[row]);
        assert!(
            matches!(outcomes.as_slice(), [Outcome::Mismatch(_)]),
            "{outcomes:?}"
        );
    }
    Ok(())
}
