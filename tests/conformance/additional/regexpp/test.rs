//! Project regexpp's pinned literal fixtures onto public Script parsing and compilation.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::path::Path;

use jillclimb_observations::{Outcome, Result, Sha256};
use jillclimb_subject::{CompileOptions, Error, Kind, PatternGrammar, Subject, SyntaxFeatures};

const ROW_DIGEST: &str = "b9f0bef5e88beb33a5d8024988ba75469890a7154f464a944c1f3f1952f758cd";
const CONFLICTS: &str = include_str!("conflicts.tsv");

struct Case {
    grammar: PatternGrammar,
    literal: String,
    expected: Expected,
    detail: String,
}

#[derive(Clone, Copy)]
enum Expected {
    Ast,
    Error,
    HistoricalError(&'static str),
}

#[derive(Debug, Eq, PartialEq)]
enum Reading {
    Literal,
    Syntax(usize),
}

struct Inventory {
    rows: Vec<(String, Case)>,
    digest: Sha256,
    conflicts: BTreeMap<&'static str, &'static str>,
}

impl Inventory {
    fn read(directory: &Path) -> Result<Vec<(String, Case)>> {
        let mut inventory = Self {
            rows: Vec::new(),
            digest: Sha256::new(),
            conflicts: BTreeMap::new(),
        };
        for row in CONFLICTS.lines() {
            let (id, clause) = row.split_once('\t').ok_or("invalid conflict entry")?;
            if clause.is_empty() || inventory.conflicts.insert(id, clause).is_some() {
                return Err(format!("invalid conflict for {id}").into());
            }
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(directory)? {
            names.push(
                entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| "non-UTF-8 filename")?,
            );
        }
        names.sort_unstable();
        for name in names {
            inventory.file(&name, &fs::read_to_string(directory.join(&name))?)?;
        }
        if !inventory.conflicts.is_empty() || inventory.digest.finish() != ROW_DIGEST {
            return Err("regexpp projection or conflict inventory changed".into());
        }
        Ok(inventory.rows)
    }

    fn file(&mut self, name: &str, text: &str) -> Result<()> {
        let mut lines = text.lines();
        if lines.next() != Some("{") || lines.next() != Some("  \"options\": {") {
            return Err("expected options".into());
        }
        let first = lines
            .next()
            .and_then(|line| line.strip_suffix(','))
            .ok_or("missing option")?;
        let second = lines.next().ok_or("missing option")?;
        let mut options = [first, second];
        options.sort_unstable();
        let [edition, strict] = options;
        let edition: u16 = edition
            .strip_prefix("    \"ecmaVersion\": ")
            .ok_or("missing edition")?
            .parse()?;
        let strict: bool = strict
            .strip_prefix("    \"strict\": ")
            .ok_or("missing strict")?
            .parse()?;
        if lines.next() != Some("  },") || lines.next() != Some("  \"patterns\": {") {
            return Err("expected patterns".into());
        }
        let start = self.rows.len();
        loop {
            let key = lines
                .next()
                .and_then(|line| line.strip_prefix("    \""))
                .and_then(|line| line.strip_suffix("\": {"))
                .ok_or("expected literal")?;
            let literal = decode_key(key)?;
            let id = format!("{name}/{}", self.rows.len() - start + 1);
            let (tag, expected) = match lines.next() {
                Some("      \"ast\": {") => ("ast", Expected::Ast),
                Some("      \"error\": {") => match self.conflicts.remove(id.as_str()) {
                    Some(clause) => ("error", Expected::HistoricalError(clause)),
                    None => ("error", Expected::Error),
                },
                _ => return Err("expected ast or error".into()),
            };
            let mut hex = String::new();
            for unit in literal.encode_utf16() {
                write!(hex, "{unit:04x}")?;
            }
            self.digest
                .update(format!("{id}\t{edition}\t{strict}\t{tag}\t{hex}\n").as_bytes());
            let mut detail =
                format!("ecmaVersion={edition} strict={strict} expected={tag} utf16be={hex}");
            if let Expected::HistoricalError(clause) = expected {
                write!(detail, " modern=accept ECMA-262={clause}")?;
            }
            self.rows.push((
                id,
                Case {
                    grammar: PatternGrammar::new(edition, !strict)
                        .ok_or("unsupported pattern edition")?,
                    literal,
                    expected,
                    detail,
                },
            ));
            if lines.find(|line| !line.starts_with("        ")) != Some("      }") {
                return Err("invalid pattern record".into());
            }
            match lines.next() {
                Some("    },") => (),
                Some("    }") => break,
                _ => return Err("invalid pattern separator".into()),
            }
        }
        if !lines.eq(["  }", "}"]) {
            return Err("unexpected fixture trailer".into());
        }
        Ok(())
    }
}

// The fixtures are individually pinned, pretty-printed JSON. Read the record
// boundaries and discriminants, leaving the nested regexpp AST opaque.
fn decode_key(encoded: &str) -> Result<String> {
    let mut key = String::new();
    let mut chars = encoded.chars();
    while let Some(character) = chars.next() {
        let decoded = match character {
            '"' | '\0'..='\u{1f}' => return Err("invalid fixture key".into()),
            '\\' => match chars.next() {
                Some('\\') => '\\',
                Some('n') => '\n',
                Some('r') => '\r',
                Some('u') => {
                    let mut code = 0;
                    for _ in 0..4 {
                        let digit = chars.next().ok_or("truncated Unicode escape")?;
                        code = code * 16 + digit.to_digit(16).ok_or("invalid Unicode escape")?;
                    }
                    char::from_u32(code).ok_or("non-scalar fixture key")?
                }
                _ => return Err("unexpected fixture key escape".into()),
            },
            other => other,
        };
        key.push(decoded);
    }
    Ok(key)
}

fn observe(subject: &Subject, literal: &str) -> std::result::Result<Reading, Outcome> {
    // Even an empty input or line comment must fill the expression position.
    let source = format!("(\n{literal}\n);");
    let parsed = match subject.parse(&source, CompileOptions::default()) {
        Ok(tree) => {
            let Some(nodes) = tree.nodes() else {
                return Err(Outcome::Infrastructure("missing parse tree".into()));
            };
            let [token, group, statement, script] = nodes else {
                return Err(Outcome::Ambiguous("unexpected parse tree".into()));
            };
            if script.kind != Kind::Script
                || statement.kind != Kind::ExpressionStatement
                || group.kind != Kind::Group
                || token.kind != Kind::RegExp
                || token.token.start != 2
                || token.token.text(&source) != Some(literal)
            {
                return Err(Outcome::Ambiguous(
                    "expected one complete RegExp literal".into(),
                ));
            }
            Reading::Literal
        }
        Err(Error::Syntax(offset)) => Reading::Syntax(offset),
        Err(error) => return Err(error.into()),
    };
    let compiled = match subject.compile(&source, CompileOptions::default()) {
        Ok(_) => Reading::Literal,
        Err(Error::Syntax(offset)) => Reading::Syntax(offset),
        Err(error) => return Err(error.into()),
    };
    if compiled != parsed {
        return Err(Outcome::Ambiguous(format!(
            "parse={parsed:?} compile={compiled:?}"
        )));
    }
    Ok(parsed)
}

fn verdict(expected: Expected, reading: Reading, missing: Option<&str>) -> Outcome {
    let detail = format!("actual={reading:?}");
    match (expected, reading) {
        (Expected::Ast, Reading::Literal) => Outcome::Pass(detail),
        (Expected::Error, Reading::Syntax(_)) => match missing {
            None => Outcome::Pass(detail),
            Some(reason) => Outcome::Unsupported(format!("{detail} {reason}")),
        },
        (Expected::HistoricalError(_), Reading::Syntax(_)) => {
            Outcome::Unsupported(format!("{detail} accidental historical match"))
        }
        (Expected::Ast, Reading::Syntax(_))
        | (Expected::Error | Expected::HistoricalError(_), Reading::Literal) => {
            Outcome::Mismatch(detail)
        }
    }
}

/// A syntax rejection earns no credit without evidence of modern grammar support.
#[test]
fn profile() -> Result<()> {
    let cases =
        Inventory::read(&jillclimb_observations::upstream()?.join("test/fixtures/parser/literal"))?;
    let subject = Subject::new()?;
    let mut missing = None;
    for probe in [
        "/./dgimsuy",
        r"/[[a-z]--[e]]/v",
        r"/[\p{ASCII}&&\p{Letter}]/v",
        r"/(?<=a)(?<Ω>b)\k<Ω>/u",
        "/(?<x>a)|(?<x>b)/",
        "/(?i-ms:a)/",
        r"/\a/",
    ] {
        let observed = observe(&subject, probe);
        if observed != Ok(Reading::Literal) {
            missing = Some(format!("positive control {probe:?} observed {observed:?}"));
            break;
        }
    }
    jillclimb_observations::run(cases, |case| {
        let outcome = match observe(&subject, &case.literal) {
            Ok(Reading::Literal) => {
                // Only after both modern entry points accept the exact
                // literal can an edition-specific rejection earn credit.
                let features = SyntaxFeatures {
                    patterns: case.grammar,
                    ..SyntaxFeatures::CURRENT
                };
                let source = format!("(\n{}\n);", case.literal);
                match subject.parse_with_features(&source, CompileOptions::default(), features) {
                    Ok(_) => verdict(case.expected, Reading::Literal, missing.as_deref()),
                    Err(Error::Syntax(offset)) => {
                        let expected = match case.expected {
                            Expected::HistoricalError(_) => Expected::Error,
                            other => other,
                        };
                        verdict(expected, Reading::Syntax(offset), missing.as_deref())
                            .with_detail("modern=Literal")
                    }
                    Err(error) => error.into(),
                }
            }
            Ok(reading) => verdict(case.expected, reading, missing.as_deref()),
            Err(failure) => failure,
        };
        outcome.with_detail(&case.detail)
    })
}

/// Keys retain raw line separators, escaped controls, astral text and doubled slashes.
#[test]
fn projection_preserves_spelling() -> Result<()> {
    assert_eq!(decode_key(r"/\\u0041\u001f\r\n/")?, "/\\u0041\u{1f}\r\n/");
    assert_eq!(decode_key("/\u{2028}🦋\u{2029}/")?, "/\u{2028}🦋\u{2029}/");
    for invalid in [r"\u0", r"\uxxxx", r"\uD800", r"\q", "\\"] {
        decode_key(invalid).unwrap_err();
    }
    Ok(())
}

/// Apparent successes from comments, other expressions and invalid flags are rejected.
#[test]
fn requires_a_complete_literal() -> Result<()> {
    let subject = Subject::new()?;
    assert_eq!(observe(&subject, r"/a\/b/u"), Ok(Reading::Literal));
    for invalid in ["", "//", "/* */", "/a/uv", "/(/"] {
        assert!(matches!(observe(&subject, invalid), Ok(Reading::Syntax(_))));
    }
    for other in ["1", "/a/, /b/", "/a/ // trailing text"] {
        assert!(matches!(
            observe(&subject, other),
            Err(Outcome::Ambiguous(_))
        ));
    }
    Ok(())
}

/// Flipped expectations and unsupported or obsolete negative matches never pass.
#[test]
fn rejects_false_matches() {
    let legacy = Expected::HistoricalError("13.2.7.2");
    assert!(matches!(
        verdict(Expected::Ast, Reading::Syntax(2), None),
        Outcome::Mismatch(_)
    ));
    assert!(matches!(
        verdict(Expected::Error, Reading::Literal, None),
        Outcome::Mismatch(_)
    ));
    assert!(matches!(
        verdict(legacy, Reading::Literal, None),
        Outcome::Mismatch(_)
    ));
    assert!(matches!(
        verdict(legacy, Reading::Syntax(2), None),
        Outcome::Unsupported(_)
    ));
    assert!(matches!(
        verdict(Expected::Error, Reading::Syntax(2), Some("missing")),
        Outcome::Unsupported(_)
    ));
}
