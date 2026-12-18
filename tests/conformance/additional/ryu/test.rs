//! Project every assertion in Ryū's pinned `D2sTest` onto decimal
//! `Number.prototype.toString`. Compare the exact Ryū result even when
//! ECMA-262 `Number::toString` permits another shortest spelling.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeMap;
use std::fs;

use jillclimb_decimal_spelling::shortest;
use jillclimb_observations::{Outcome, Sha256};
use jillclimb_subject::{Code, CompileOptions, Grants, Observed, Subject};

struct Case {
    number: f64,
    text: String,
}

impl Case {
    fn inventory(source: &str) -> Vec<(String, Self)> {
        let mut cases = Vec::new();
        let mut aliases = Vec::new();
        let mut seen = BTreeMap::new();
        let mut family = None;
        for (index, line) in source.lines().enumerate() {
            let line_number = index + 1;
            let line = line.split_once("//").map_or(line, |(body, _)| body).trim();
            if let Some(name) = line.strip_prefix("TEST(D2sTest, ") {
                assert!(family.is_none());
                family = Some(name.strip_suffix(") {").unwrap());
            } else if line == "}" {
                family = None;
            } else if let Some(rest) = line.strip_prefix("ASSERT_D2S(\"") {
                let name = family.expect("missing D2sTest");
                let (upstream, expression) =
                    rest.strip_suffix(");").unwrap().split_once("\", ").unwrap();
                let number =
                    operand(expression).unwrap_or_else(|| panic!("unknown input at {line_number}"));
                let text =
                    spelling(upstream).unwrap_or_else(|| panic!("invalid output at {line_number}"));
                if number.is_nan() {
                    assert_eq!(upstream, "NaN");
                } else {
                    assert_eq!(upstream.parse::<f64>().unwrap().to_bits(), number.to_bits());
                }
                let (first, expected) = *seen
                    .entry(number.to_bits())
                    .or_insert((line_number, upstream));
                if first == line_number {
                    let id = format!("ryu/{name}/{line_number:03}");
                    cases.push((id, Self { number, text }));
                } else {
                    assert_eq!(expected, upstream);
                    aliases.push((line_number, first));
                }
            } else if family.is_some() && !line.is_empty() {
                assert_eq!(
                    line,
                    "const uint64_t maxMantissa = ((uint64_t)1 << 53) - 1;"
                );
            }
        }
        assert!(family.is_none());
        assert_eq!(
            aliases,
            [(81, 40), (88, 68), (165, 40), (184, 40), (234, 163)]
        );
        // Freeze the independent inventory of input bits and decimal
        // projections as well as the ID list checked by the harness.
        let mut digest = Sha256::new();
        for (id, case) in &cases {
            let row = format!("{id}\t{:016x}\t{}\n", case.number.to_bits(), case.text);
            digest.update(row.as_bytes());
        }
        assert_eq!(
            digest.finish(),
            "33a539539164db8e5018b769a87ed92fa5995cdb68f6d1db25b9951c748ac4fc"
        );
        cases
    }

    fn evaluate(&self, subject: &Subject, code: &Code) -> Outcome {
        let run = subject.run(Grants::default(), |session| {
            let function = session.execute(code)?;
            let Observed::Object(callee) = function else {
                return Ok(Outcome::Mismatch(format!(
                    "expected callable, got {function:?}"
                )));
            };
            let result = session.call(&callee, &[self.number]);
            let expected = Observed::String(self.text.encode_utf16().collect());
            Ok(Outcome::compare(result, &expected))
        });
        run.result
            .unwrap_or_else(Outcome::from)
            .with_detail(&format!(
                "bits={:016x} expected={}",
                self.number.to_bits(),
                self.text
            ))
    }
}

fn operand(expression: &str) -> Option<f64> {
    if let Some(bits) = expression.strip_prefix("int64Bits2Double(") {
        return Some(f64::from_bits(unsigned(bits.strip_suffix(')')?)?));
    }
    if let Some(parts) = expression.strip_prefix("ieeeParts2Double(false, ") {
        // The upstream helper intentionally ORs a 53-bit mantissa into
        // the low exponent bit. Masking it to 52 bits changes the input.
        const MAX: u64 = (1 << 53) - 1;
        let (exponent, mantissa) = parts.strip_suffix(')')?.split_once(", ")?;
        let exponent = unsigned(exponent)?;
        let mantissa = if mantissa == "maxMantissa" {
            MAX
        } else {
            unsigned(mantissa)?
        };
        if exponent > 2047 || mantissa > MAX {
            return None;
        }
        return Some(f64::from_bits((exponent << 52) | mantissa));
    }
    if let Some((a, b)) = expression.split_once(" + ") {
        return Some(a.parse::<f64>().ok()? + b.parse::<f64>().ok()?);
    }
    match expression {
        "NAN" => Some(f64::from_bits(0x7ff8_0000_0000_0000)),
        "INFINITY" => Some(f64::INFINITY),
        "-INFINITY" => Some(f64::NEG_INFINITY),
        _ => expression.parse().ok(),
    }
}

fn unsigned(text: &str) -> Option<u64> {
    if let Some(hex) = text.strip_prefix("0x") {
        u64::from_str_radix(hex.strip_suffix('u').unwrap_or(hex), 16).ok()
    } else {
        text.parse().ok()
    }
}

fn spelling(upstream: &str) -> Option<String> {
    if matches!(upstream, "NaN" | "Infinity" | "-Infinity") {
        return Some(upstream.to_owned());
    }
    let magnitude = upstream.strip_prefix('-').unwrap_or(upstream);
    let (significand, exponent) = magnitude.split_once('E')?;
    let point = exponent.parse::<i32>().ok()?.checked_add(1)?;
    let (first, rest) = significand.split_once('.').unwrap_or((significand, ""));
    if first.len() != 1 || significand.ends_with('.') {
        return None;
    }
    shortest(upstream.starts_with('-'), &format!("{first}{rest}"), point).ok()
}

/// The C++ helpers preserve the overlapping exponent bit and both signed zeros.
#[test]
fn operands() {
    let overlap = operand("ieeeParts2Double(false, 6, maxMantissa)").unwrap();
    assert_eq!(overlap.to_bits(), 0x007f_ffff_ffff_ffff);
    assert_eq!(operand("-0.0").unwrap().to_bits(), 1 << 63);
    assert_eq!(operand("0.0").unwrap().to_bits(), 0);
    assert_eq!(operand("int64Bits2Double(1)").unwrap().to_bits(), 1);
    assert_eq!(operand("1.0e+15 + 1.0e+0"), Some(1_000_000_000_000_001.0));
    assert_eq!(operand("ieeeParts2Double(false, 2048, 0)"), None);
    assert_eq!(
        operand("ieeeParts2Double(false, 0, 0x20000000000000)"),
        None
    );
    assert_eq!(operand("int64Bits2Double(1)garbage"), None);
}

/// Preserve upstream significant digits and reject malformed coefficients.
#[test]
fn scientific_projection() {
    for (source, expected) in [
        ("-0E0", "0"),
        ("-Infinity", "-Infinity"),
        ("5E-324", "5e-324"),
        ("1.2E-6", "0.0000012"),
        ("-1.2E21", "-1.2e+21"),
    ] {
        assert_eq!(spelling(source).as_deref(), Some(expected));
    }
    for source in ["1", "1.E1", "1..2E0", "1E309", "12.3E5", "1E2147483647"] {
        assert_eq!(spelling(source), None);
    }
}

/// Every distinct operand must return the exact upstream spelling projected to JS.
#[test]
fn profile() -> jillclimb_observations::Result<()> {
    let input =
        fs::read_to_string(jillclimb_observations::upstream()?.join("ryu/tests/d2s_test.cc"))?;
    let subject = Subject::new()?;
    let projection = std::cell::OnceCell::new();
    jillclimb_observations::run(Case::inventory(&input), |case| {
        match projection.get_or_init(|| {
            subject
                .compile(
                    include_str!("cases/to_string.js"),
                    CompileOptions::default(),
                )
                .map_err(Outcome::from)
        }) {
            Ok(code) => case.evaluate(&subject, code),
            Err(reason) => reason.clone(),
        }
    })
}

/// A missing or non-string return, or a constant answer, cannot stand in for
/// the primitive string. Observe the sign of a transported negative zero.
#[test]
fn typed_results() {
    let subject = Subject::new().unwrap();
    let case = Case {
        number: -0.0,
        text: "-Infinity".into(),
    };
    let evaluate = |source| {
        let code = subject.compile(source, CompileOptions::default()).unwrap();
        case.evaluate(&subject, &code)
    };
    assert!(matches!(
        evaluate(include_str!("cases/typed_results.js")),
        Outcome::Pass(_)
    ));
    for wrong in [
        include_str!("cases/typed_results_2.js"),
        include_str!("cases/typed_results_3.js"),
        include_str!("cases/typed_results_4.js"),
    ] {
        assert!(matches!(evaluate(wrong), Outcome::Mismatch(_)));
    }
}
