//! Public JavaScript projections of every row and invocation mode of the
//! pinned `fast_float` `javascript_fmt.cpp` fixture. The two README cases repeat
//! reject/strict/01 and accept/strict/14. No other C++ tests are included.
//!
//! Decimal scripts preserve unary signs and compare exact binary64 values.
//! Suffix cases use `parseFloat` on the whole input (ECMA-262 §19.2.4).
//! Rejected decimal tokens can be valid JavaScript (ECMA-262 §12.9.3,
//! Annex B and unary expressions). Check their parse trees in the original
//! mode. The C++ suffixes, diagnostics and offsets are inventory metadata.
//! JavaScript exposes neither a `parseFloat` cursor nor `fast_float` diagnostics.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fmt::Write;
use std::fs;
use std::path::PathBuf;

use jillclimb_observations::{Outcome, Result, Sha256};
use jillclimb_subject::{CompileOptions, Error, Goal, Grants, Kind, Node, Observed, Subject};

// Includes the official expectations and the JS projection, in addition to
// the ordered case ID hash enforced by the common runner.
const INVENTORY_SHA256: &str = "228842300997e689d411f97e377fe03800dafd78405ea5cbfa643210c823eba0";

#[derive(Clone, Copy)]
struct Case<'a> {
    input: &'a str,
    strict: bool,
    operation: Operation,
    note: &'a str,
    offset: &'a str,
}

impl Case<'_> {
    fn evaluate(self, subject: &Subject) -> Outcome {
        let options = CompileOptions {
            goal: Goal::Script,
            strict: self.strict,
        };
        match self.operation {
            Operation::Decimal(bits) | Operation::Prefix(bits) => {
                let prefix;
                let source = if matches!(self.operation, Operation::Prefix(_)) {
                    prefix = format!(include_str!("cases/parse_float.js.in"), self.input);
                    &prefix
                } else {
                    self.input
                };
                let code = match subject.compile(source, options) {
                    Ok(code) => code,
                    Err(error) => return error.into(),
                };
                let actual = subject.run(Grants::default(), |session| session.execute(&code));
                Outcome::compare(actual.result, &Observed::Number(f64::from_bits(bits)))
            }
            Operation::Syntax => reject(subject, self.input, options),
            Operation::Identifier => syntax_tree(subject, self.input, options, Kind::Identifier),
            Operation::Plus => syntax_tree(subject, self.input, options, Kind::Number),
            Operation::Octal => {
                let parsed = syntax_tree(subject, self.input, options, Kind::Number);
                let Outcome::Pass(detail) = parsed else {
                    return parsed;
                };
                let strict = CompileOptions {
                    strict: true,
                    ..options
                };
                reject(subject, self.input, strict).with_detail(&detail)
            }
        }
    }

    fn metadata(self, id: &str, output: &mut String) -> Result<()> {
        let mode = if self.strict { "strict" } else { "sloppy" };
        if id.split('/').nth(1) != Some(mode) {
            return Err(format!("inconsistent mode for {id}").into());
        }
        let (operation, bits) = match self.operation {
            Operation::Decimal(bits) => ("decimal", Some(bits)),
            Operation::Prefix(bits) => ("prefix", Some(bits)),
            Operation::Syntax => ("syntax", None),
            Operation::Identifier => ("identifier", None),
            Operation::Plus => ("plus", None),
            Operation::Octal => ("octal", None),
        };
        write!(output, "{id}\t{operation}\t{}\t", self.input)?;
        if let Some(bits) = bits {
            write!(output, "{bits:016x}")?;
        } else {
            output.push('-');
        }
        writeln!(output, "\t{}\t{}", self.note, self.offset)?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Operation {
    Decimal(u64),
    Prefix(u64),
    Syntax,
    Identifier,
    Plus,
    Octal,
}

fn unsigned(input: &str) -> &str {
    input.strip_prefix(['-', '+']).unwrap_or(input)
}

// A complete postorder chain rules out an unrelated identifier or number
// nested in a larger expression. Compare token spelling and mode throughout.
fn matches_tree(nodes: &[Node], source: &str, strict: bool, kind: Kind) -> bool {
    let operand = unsigned(source);
    let signed = operand != source;
    let [leaf, middle @ .., statement, root] = nodes else {
        return false;
    };
    if leaf.kind != kind
        || leaf.token.text(source) != Some(operand)
        || statement.kind != Kind::ExpressionStatement
        || root.kind != Kind::Script
    {
        return false;
    }
    if signed {
        let [unary] = middle else { return false };
        if unary.kind != Kind::Unary || unary.token.text(source) != source.get(..1) {
            return false;
        }
    } else if !middle.is_empty() {
        return false;
    }
    if leaf.first_child.is_some() || root.parent.is_some() {
        return false;
    }
    for (i, [child, parent]) in nodes.array_windows().enumerate() {
        if child.parent.is_none_or(|id| id.index() != i + 1)
            || parent.first_child.is_none_or(|id| id.index() != i)
        {
            return false;
        }
    }
    nodes
        .iter()
        .all(|node| node.strict == strict && node.next.is_none())
}

fn syntax_tree(subject: &Subject, input: &str, options: CompileOptions, kind: Kind) -> Outcome {
    let tree = match subject.parse(input, options) {
        Ok(tree) => tree,
        Err(error) => return error.into(),
    };
    let Some(nodes) = tree.nodes() else {
        return Outcome::Infrastructure("invalid parser storage".into());
    };
    if !matches_tree(nodes, input, options.strict, kind) {
        return Outcome::Mismatch(format!("unexpected {input:?} tree {nodes:?}"));
    }
    Outcome::Pass(format!(
        "Script strict={} {kind:?} expression {input}",
        options.strict
    ))
}

// A rejection earns credit only when the parser also recognizes the same
// construction with a valid mantissa and the original sign and suffix.
fn reject(subject: &Subject, input: &str, options: CompileOptions) -> Outcome {
    let offset = match subject.parse(input, options) {
        Err(Error::Syntax(offset)) => offset,
        Err(error) => return error.into(),
        Ok(_) => return Outcome::Mismatch(format!("accepted {input:?} strict={}", options.strict)),
    };
    let atom = unsigned(input);
    let sign = &input[..input.len() - atom.len()];
    let control = if let Some(rest) = atom.strip_prefix('.') {
        format!("{sign}.5{rest}")
    } else {
        let tail = atom.trim_start_matches(|c: char| c.is_ascii_digit());
        format!("{sign}1{tail}")
    };
    let kind = if input.ends_with('n') {
        Kind::BigInt
    } else {
        Kind::Number
    };
    let checked = match syntax_tree(subject, &control, options, kind) {
        Outcome::Mismatch(detail) => Outcome::Unsupported(detail),
        result => result,
    };
    checked.with_detail(&format!(
        "Syntax({offset}) for {input:?}, control {control:?}"
    ))
}

fn quoted(text: &str) -> Result<&str> {
    let input = text
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or("expected a quoted token")?;
    // Interpolated into a guest string for the prefix projection. Admit only
    // the fixture's literal alphabet, with no C++ or JavaScript escapes.
    if !input
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"+-._".contains(&b))
    {
        return Err(format!("unexpected token spelling {text:?}").into());
    }
    Ok(input)
}

fn between<'a>(source: &'a str, start: &str, end: &str) -> Result<&'a str> {
    let (_, tail) = source.split_once(start).ok_or("missing declaration")?;
    if tail.contains(start) {
        return Err("repeated declaration".into());
    }
    let (body, _) = tail.split_once(end).ok_or("unterminated declaration")?;
    Ok(body)
}

fn rows(table: &str) -> Result<Vec<(&str, &str, &str)>> {
    let mut rows = Vec::new();
    for line in table.lines() {
        let mut line = line.trim();
        if line.starts_with("//") {
            continue;
        }
        while !line.is_empty() {
            let row = line.strip_prefix('{').ok_or("expected a row")?;
            let (row, rest) = row.split_once("}},").ok_or("unterminated row")?;
            let (input, pair) = row.split_once(", {").ok_or("missing expectation")?;
            let (a, b) = pair.split_once(", ").ok_or("missing second field")?;
            rows.push((quoted(input)?, a, b));
            line = rest.trim_start();
        }
    }
    Ok(rows)
}

fn rejected(input: &str, strict: bool) -> Operation {
    let atom = unsigned(input);
    if input.starts_with('+') {
        Operation::Plus
    } else if atom.starts_with(|c: char| c.is_ascii_alphabetic()) {
        Operation::Identifier
    } else if !strict
        && atom.starts_with('0')
        && atom.len() > 1
        && atom.bytes().all(|b| matches!(b, b'0'..=b'7'))
    {
        Operation::Octal
    } else {
        Operation::Syntax
    }
}

fn extract(source: &str) -> Result<Vec<(String, Case<'_>)>> {
    let mut cases = Vec::new();
    for name in ["accept", "accept_sloppy"] {
        let table = between(
            source,
            &format!("std::vector<AcceptedValue> const {name}{{"),
            "};",
        )?;
        for (i, (input, number, tail)) in rows(table)?.into_iter().enumerate() {
            let bits = number.parse::<f64>()?.to_bits();
            let suffix = quoted(tail)?;
            if !input.ends_with(suffix) {
                return Err("invalid decimal suffix".into());
            }
            let (operation, note) = if suffix.is_empty() {
                (Operation::Decimal(bits), "-")
            } else {
                (Operation::Prefix(bits), suffix)
            };
            let sloppy = Case {
                input,
                strict: false,
                operation,
                note,
                offset: "-",
            };
            cases.push((format!("{name}/sloppy/{i:02}"), sloppy));
            let mut strict = Case {
                strict: true,
                ..sloppy
            };
            if name == "accept_sloppy" {
                strict.operation = Operation::Syntax;
                strict.note = "leading_zeros_in_integer_part";
            }
            cases.push((format!("{name}/strict/{i:02}"), strict));
        }
    }
    for (name, mode, strict) in [
        ("reject", "strict", true),
        ("reject_sloppy", "sloppy", false),
    ] {
        let table = between(
            source,
            &format!("std::vector<RejectedValue> const {name}{{"),
            "};",
        )?;
        for (i, (input, reason, offset)) in rows(table)?.into_iter().enumerate() {
            let note = reason
                .strip_prefix("fast_float::parse_error::")
                .ok_or("missing reason")?;
            if offset.parse::<usize>()? > input.len() {
                return Err("invalid diagnostic location".into());
            }
            let case = Case {
                input,
                strict,
                operation: rejected(input, strict),
                note,
                offset,
            };
            cases.push((format!("{name}/{mode}/{i:02}"), case));
        }
    }

    let plus = between(source, "std::vector<std::string> const plus{", "};")?;
    let numbers = between(source, "std::vector<double> const expected{", "};")?;
    let mut numbers = numbers.split(", ");
    let strict = Case {
        input: quoted(between(source, "std::string const s = ", ";")?)?,
        strict: true,
        operation: Operation::Syntax,
        note: "-",
        offset: "-",
    };
    let mut i = 0;
    for input in plus.split(", ") {
        let number = numbers.next().ok_or("missing plus value")?.parse::<f64>()?;
        let case = Case {
            input: quoted(input)?,
            operation: Operation::Decimal(number.to_bits()),
            ..strict
        };
        cases.push((format!("plus/strict/{i:02}"), case));
        i += 1;
    }
    if numbers.next().is_some() {
        return Err("extra plus value".into());
    }
    cases.push((format!("plus/strict/{i:02}"), strict));
    cases.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(cases)
}

fn inventory(cases: &[(String, Case<'_>)]) -> Result<String> {
    let mut text = String::from("id\toperation\tinput\tvalue_bits\tsuffix_or_reason\toffset\n");
    for (id, case) in cases {
        case.metadata(id, &mut text)?;
    }
    let mut hash = Sha256::new();
    hash.update(text.as_bytes());
    let digest = hash.finish();
    if digest != INVENTORY_SHA256 {
        return Err(format!("different fast_float projection {digest}").into());
    }
    Ok(text)
}

/// Exercise every reviewed decimal-token projection in its upstream mode.
#[test]
fn profile() -> Result<()> {
    let source =
        fs::read_to_string(jillclimb_observations::upstream()?.join("tests/javascript_fmt.cpp"))?;
    let cases = extract(&source)?;
    if !jillclimb_observations::is_worker() {
        let output = PathBuf::from(env::var("TEST_UNDECLARED_OUTPUTS_DIR")?);
        fs::write(output.join("inventory.tsv"), inventory(&cases)?)?;
    }
    let subject = Subject::new()?;
    jillclimb_observations::run(cases, |case| case.evaluate(&subject))
}

/// Changed signs, mode, missing rows and malformed C++ records must
/// invalidate fixture extraction even if the remaining case IDs match.
#[test]
fn projection_controls() -> Result<()> {
    let source =
        fs::read_to_string(jillclimb_observations::upstream()?.join("tests/javascript_fmt.cpp"))?;
    let mut cases = extract(&source)?;
    inventory(&cases)?;
    let saved = cases[0].1;
    cases[0].1.operation = Operation::Decimal((-0.0_f64).to_bits());
    inventory(&cases).unwrap_err();
    cases[0].1 = saved;
    cases[0].1.strict = !saved.strict;
    inventory(&cases).unwrap_err();
    cases[0].1 = saved;
    cases.pop();
    inventory(&cases).unwrap_err();
    rows(r#"{"5.", {5., ""}}, {"1e", {1., "e"}"#).unwrap_err();
    quoted(r#""quoted\"token""#).unwrap_err();
    Ok(())
}

/// An accepted script, a wrong signed zero, or a tree with the wrong
/// operand, sign, links or mode cannot stand in for the required observation.
#[test]
fn observation_controls() -> Result<()> {
    let subject = Subject::new()?;
    let options = CompileOptions {
        strict: true,
        goal: Goal::Script,
    };
    assert!(matches!(
        reject(&subject, include_str!("cases/one.js"), options),
        Outcome::Mismatch(_)
    ));
    let wrong = Case {
        input: include_str!("cases/negative_zero.js"),
        strict: true,
        operation: Operation::Decimal(0),
        note: "-",
        offset: "-",
    };
    assert!(matches!(wrong.evaluate(&subject), Outcome::Mismatch(_)));
    let input = include_str!("cases/negative_identifier.raw.js");
    let tree = subject.parse(input, options)?;
    let nodes = tree.nodes().ok_or("missing tree")?;
    assert!(matches_tree(nodes, input, true, Kind::Identifier));
    assert!(!matches_tree(nodes, input, false, Kind::Identifier));
    assert!(!matches_tree(nodes, input, true, Kind::Number));
    let mut changed = nodes.to_vec();
    changed[1].token = nodes[0].token;
    assert!(!matches_tree(&changed, input, true, Kind::Identifier));
    changed[1] = nodes[1];
    changed[0].parent = None;
    assert!(!matches_tree(&changed, input, true, Kind::Identifier));
    Ok(())
}
