//! Truncating division and bit operations from the six complete Go math/big
//! tables below. Project each operation separately, including both shift
//! round trips and double complements. Keep repeated upstream assertions.
//! Exclude Euclidean d/m, receiver aliases, Go representation checks,
//! word-size-specific `TestQuoStepD6`, benchmarks and randomized cases.
//! Bazel fetches the inert Go source and its BSD-3-Clause LICENSE together.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::fmt::Write;
use std::fs;

use jillclimb_observations::{Outcome, Result, Sha256};
use jillclimb_subject::{Error, Fault, Observed, Resource, Subject};

// UTF-8 rows in table order, each "ID<TAB>source<TAB>signed hex answer<LF>".
const PROJECTION: &str = "5b5f5d3797e4f248fb33fc7bdc35135d6833d322aa1406dd5b069d1f5a35fa49";
const TABLES: [(&str, usize); 6] = [
    ("divisionSignsTests", 6),
    ("quoTests", 2),
    ("rshTests", 24),
    ("lshTests", 19),
    ("bitwiseTests", 17),
    ("notTests", 6),
];

struct Case {
    source: String,
    expected: Observed,
}

impl Case {
    fn check(&self, observed: std::result::Result<Observed, Error>) -> Outcome {
        Outcome::compare(observed, &self.expected).with_detail(&self.source)
    }
}

struct Integer<'a> {
    literal: &'a str,
    negative: bool,
    words: Vec<u32>,
}

impl<'a> Integer<'a> {
    /// Accept only the decimal and hex spellings used by the pinned tables.
    /// Accumulate the expected magnitude independently of the guest parser.
    fn parse(field: &'a str) -> Result<Self> {
        let mut literal = field.trim();
        if let Some(quoted) = literal.strip_prefix('"') {
            literal = quoted.strip_suffix('"').ok_or("unclosed integer")?;
        }
        let magnitude = literal.strip_prefix('-').unwrap_or(literal);
        let (digits, radix) = if let Some(digits) = magnitude.strip_prefix("0x") {
            (digits, 16)
        } else {
            if magnitude.len() > 1 && magnitude.starts_with('0') {
                return Err("unexpected leading zero".into());
            }
            (magnitude, 10)
        };
        if digits.is_empty() {
            return Err("empty integer".into());
        }
        let mut words = Vec::<u32>::new();
        for digit in digits.chars() {
            let mut carry = digit.to_digit(radix).ok_or("invalid integer")?;
            for word in &mut words {
                let product = u64::from(*word) * u64::from(radix) + u64::from(carry);
                *word = product as u32;
                carry = (product >> 32) as u32;
            }
            if carry != 0 {
                words.push(carry);
            }
        }
        Ok(Self {
            literal,
            negative: literal.starts_with('-') && !words.is_empty(),
            words,
        })
    }

    fn observed(&self) -> Observed {
        Observed::BigInt {
            negative: self.negative,
            words: self.words.clone(),
        }
    }

    fn hex(&self) -> String {
        let Some((top, rest)) = self.words.split_last() else {
            return "0x0".into();
        };
        let sign = if self.negative { "-" } else { "" };
        let mut text = format!("{sign}0x{top:x}");
        for word in rest.iter().rev() {
            write!(text, "{word:08x}").unwrap();
        }
        text
    }
}

fn project(go: &str) -> Result<Vec<(String, Case)>> {
    let mut cases = Vec::new();
    let mut hash = Sha256::new();
    for (table, count) in TABLES {
        let marker = format!("\nvar {table} = []");
        let (_, tail) = go.split_once(&marker).ok_or("missing table")?;
        if tail.contains(&marker) {
            return Err("duplicate table".into());
        }
        let (body, _) = tail.split_once("\n}\n").ok_or("missing end of table")?;
        let mut rows = if let Some(body) = body.strip_prefix("intShiftTest{") {
            body
        } else {
            body.split_once("\n}{").ok_or("missing rows")?.1
        };
        for index in 0..count {
            let row = rows.trim_start().strip_prefix('{').ok_or("missing row")?;
            let (row, rest) = row.split_once("},").ok_or("missing end of row")?;
            rows = rest;
            let row = row.trim();
            let mut fields = Vec::new();
            for field in row.strip_suffix(',').unwrap_or(row).split(',') {
                fields.push(Integer::parse(field)?);
            }
            let [left, right, extra @ ..] = fields.as_slice() else {
                return Err("missing operands".into());
            };
            let x = format!("({}n)", left.literal);
            let y = format!("({}n)", right.literal);
            let mut emit = |op: &str, source, expected: &Integer<'_>| {
                let id = format!("go_bigint/{table}/{index:03}/{op}");
                hash.update(format!("{id}\t{source}\t{}\n", expected.hex()).as_bytes());
                cases.push((
                    id,
                    Case {
                        source,
                        expected: expected.observed(),
                    },
                ));
            };
            match (table, extra) {
                ("divisionSignsTests", [quo, rem, _, _]) | ("quoTests", [quo, rem]) => {
                    emit(
                        "Quo",
                        format!(include_str!("cases/quotient.js.in"), x = x, y = y),
                        quo,
                    );
                    emit(
                        "Rem",
                        format!(include_str!("cases/remainder.js.in"), x = x, y = y),
                        rem,
                    );
                }
                ("rshTests" | "lshTests", [answer]) => {
                    if table == "rshTests" {
                        emit(
                            "Rsh",
                            format!(include_str!("cases/right.js.in"), x = x, y = y),
                            answer,
                        );
                    } else {
                        emit(
                            "Lsh",
                            format!(include_str!("cases/left.js.in"), x = x, y = y),
                            answer,
                        );
                    }
                    emit(
                        "LshRsh",
                        format!(include_str!("cases/round_trip.js.in"), x = x, y = y),
                        left,
                    );
                }
                ("bitwiseTests", [and, or, xor, and_not]) => {
                    emit(
                        "And",
                        format!(include_str!("cases/and.js.in"), x = x, y = y),
                        and,
                    );
                    emit(
                        "AndNot",
                        format!(include_str!("cases/and_not.js.in"), x = x, y = y),
                        and_not,
                    );
                    emit(
                        "Or",
                        format!(include_str!("cases/or.js.in"), x = x, y = y),
                        or,
                    );
                    emit(
                        "Xor",
                        format!(include_str!("cases/xor.js.in"), x = x, y = y),
                        xor,
                    );
                }
                ("notTests", []) => {
                    emit(
                        "Not",
                        format!(include_str!("cases/not.js.in"), x = x),
                        right,
                    );
                    emit(
                        "NotNot",
                        format!(include_str!("cases/not_not.js.in"), x = x),
                        left,
                    );
                }
                _ => return Err(format!("wrong shape for {table} row {index}").into()),
            }
        }
        if !rows.trim().is_empty() {
            return Err(format!("extra {table} rows").into());
        }
    }
    let actual = hash.finish();
    if actual != PROJECTION {
        return Err(format!("unexpected Go operation digest {actual}").into());
    }
    Ok(cases)
}

/// Compare every projected expression's completion value in a fresh realm.
#[test]
fn profile() -> Result<()> {
    let go =
        fs::read_to_string(jillclimb_observations::upstream()?.join("src/math/big/int_test.go"))?;
    let cases = project(&go)?;
    let subject = Subject::new()?;
    jillclimb_observations::run(cases, |case| case.check(subject.script(&case.source)))
}

/// Malformed fields must never become guest code. Missing or extra Go records
/// and wrong row shapes must fail before the inventory reaches the runner.
#[test]
fn framing() -> Result<()> {
    for invalid in [
        "", "\"", "\"3", "01", "0x", "-", "1 + 2", "1n", "1.5", "5e5",
    ] {
        assert!(Integer::parse(invalid).is_err());
    }
    let go =
        fs::read_to_string(jillclimb_observations::upstream()?.join("src/math/big/int_test.go"))?;
    for replacement in [
        "absent = []intShiftTest{",
        "rshTests = []intShiftTest{\n{\"1\", 1, \"0\"},",
        "rshTests = []intShiftTest{\n{\"1\", 1},",
    ] {
        assert!(project(&go.replacen("rshTests = []intShiftTest{", replacement, 1)).is_err());
    }
    assert!(project(&go.replacen("{\"-0\", 0,", "{\"0\", 0,", 1)).is_err());
    Ok(())
}

/// Accept only full signed magnitudes. Changing the sign, either end of the
/// magnitude, or the number of words must defeat the comparison.
#[test]
fn exact_magnitude() -> Result<()> {
    let value = Integer::parse("-18446744073709551617")?;
    assert!(value.negative);
    assert_eq!(value.words, [1, 0, 1]);
    assert_eq!(value.hex(), "-0x10000000000000001");
    let case = Case {
        source: include_str!("cases/large_negative.js").into(),
        expected: value.observed(),
    };
    let subject = Subject::new()?;
    assert!(matches!(
        case.check(subject.script(&case.source)),
        Outcome::Pass(_)
    ));
    for (negative, words) in [
        (false, vec![1, 0, 1]),
        (true, vec![0, 0, 1]),
        (true, vec![1, 0, 2]),
        (true, vec![1]),
        (true, vec![1, 0, 1, 0]),
    ] {
        let value = Observed::BigInt { negative, words };
        assert!(matches!(case.check(Ok(value)), Outcome::Mismatch(_)));
    }
    Ok(())
}

/// Zero is a `BigInt` with an empty, nonnegative magnitude. A Number,
/// unsupported evaluation, exhausted budget or storage refusal cannot match.
#[test]
fn zero_and_refusal() -> Result<()> {
    let case = Case {
        source: include_str!("cases/negative_zero.js").into(),
        expected: Integer::parse("-0")?.observed(),
    };
    let subject = Subject::new()?;
    assert!(matches!(
        case.check(subject.script(&case.source)),
        Outcome::Pass(_)
    ));
    assert!(matches!(
        case.check(subject.script(include_str!("cases/zero.js"))),
        Outcome::Mismatch(_)
    ));
    let negative = Observed::BigInt {
        negative: true,
        words: vec![],
    };
    assert!(matches!(case.check(Ok(negative)), Outcome::Mismatch(_)));
    assert!(matches!(
        case.check(Err(Error::Unsupported)),
        Outcome::Unsupported(_)
    ));
    assert!(matches!(
        case.check(Err(Error::Quota(Resource::Fuel))),
        Outcome::Quota(_)
    ));
    let refused = Vec::<u32>::new().try_reserve_exact(usize::MAX).unwrap_err();
    assert!(matches!(
        case.check(Err(Fault::Host(refused).into())),
        Outcome::Infrastructure(_)
    ));
    Ok(())
}
