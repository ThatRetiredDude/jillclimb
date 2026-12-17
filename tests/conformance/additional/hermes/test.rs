//! Hermes synchronous `BigInt`, destructuring and iterator-close `FileCheck` profile.
//!
//! Select direct `test/hermes` scripts whose filenames contain bigint, destr,
//! iterator-close or for-of-close. Exclude regress-bigint-add-gc (requires gc)
//! and regress-intl-number-format-bigint-input (crash-only, no `FileCheck`).
//! The bounded integration host runs bigint-binary-exponentiate.
//! Run each remaining script once. Optimization, compiler and bytecode
//! variants share one set of assertions. Retain Hermes diagnostic and locale
//! expectations even when ECMAScript allows different output.
//!
//! Follow `lib/CompilerDriver/CompilerDriver.cpp`'s non-strict default and
//! `lib/VM/JSLib/print.cpp`'s incremental, space-delimited `ToString` output.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;

use jillclimb_observations::{Outcome, Sha256};
use jillclimb_subject::{Grants, Observed, Subject};

// Tab-separated script ID, mode, source line, directive kind and canonical
// literal. Hash every LF-terminated row in script ID and source order.
const CHECK_DIGEST: &str = "7f102f5cf7543c1e37489369f7496973f37efbbd3e5998680c1ea8ffac5b2069";

struct Script {
    source: String,
    checks: Vec<Check>,
    mode: Mode,
}

impl Script {
    fn parse(source: String) -> Result<Self, String> {
        let mut mode = None;
        let mut checks = Vec::new();
        for (index, line) in source.lines().enumerate() {
            let Some(comment) = line.trim_start().strip_prefix("//") else {
                continue;
            };
            let comment = comment.trim_start();
            let number = index + 1;
            if let Some(run) = comment.strip_prefix("RUN:") {
                // Only inspect FileCheck arguments. Never execute a RUN command.
                let current = match run.rsplit_once('|').map(|(_, tail)| tail.trim()) {
                    Some(
                        "%FileCheck --match-full-lines %s" | "%FileCheck %s --match-full-lines",
                    ) => Mode::Line,
                    Some("%FileCheck %s") => Mode::Substring,
                    _ => {
                        return Err(format!(
                            "unrecognized FileCheck invocation at line {number}"
                        ));
                    }
                };
                if mode.replace(current).is_some_and(|prior| prior != current) {
                    return Err(format!("conflicting FileCheck modes at line {number}"));
                }
            } else if comment.starts_with("CHECK") {
                let (kind, literal) = match comment.split_once(':') {
                    Some(("CHECK", text)) => (Kind::Find, text),
                    Some(("CHECK-LABEL", text)) => (Kind::Label, text),
                    Some(("CHECK-NEXT", text)) if !checks.is_empty() => (Kind::Next, text),
                    _ => return Err(format!("invalid directive at line {number}")),
                };
                let literal = horizontal_space(literal);
                if literal.is_empty() || literal.contains("{{") || literal.contains("[[") {
                    return Err(format!("expected literal pattern at line {number}"));
                }
                checks.push(Check {
                    kind,
                    number,
                    literal,
                });
            }
        }
        let mode = mode.ok_or("missing RUN")?;
        if checks.is_empty() {
            return Err("missing assertions".into());
        }
        if mode == Mode::Substring && checks.iter().any(|check| check.kind != Kind::Find) {
            return Err("only CHECK is supported in substring mode".into());
        }
        Ok(Self {
            source,
            checks,
            mode,
        })
    }

    fn evaluate(&self, subject: &Subject, guard_shift: bool) -> Outcome {
        let run = subject.run(Grants::default(), |session| {
            session.install_streaming_print()?;
            session.script(&self.source)
        });
        let evidence = format!("output={}", jillclimb_observations::text(&run.output));
        let completed = match run.result {
            Ok(value) => value,
            Err(error) => return Outcome::from(error).with_detail(&evidence),
        };
        let Ok(output) = String::from_utf16(&run.output) else {
            return Outcome::Ambiguous(format!("non-Unicode output {evidence}"));
        };
        let mut outcome = self.compare(&output);

        // All three BigInt >>> assertions expect TypeError. Check that the
        // constructor and the Number operation work in a separate fresh realm.
        if guard_shift && matches!(outcome, Outcome::Pass(_)) {
            let probe = "typeof BigInt === 'function' && BigInt(-1) === -1n && \
                         BigInt(10) === 10n && (-1 >>> 10) === 4194303";
            outcome = match subject.script(probe) {
                Ok(Observed::Boolean(true)) => outcome.with_detail("shift prerequisite=true"),
                Ok(value) => Outcome::Unsupported(format!("shift prerequisite={value:?}")),
                Err(error) => Outcome::from(error).with_detail("shift prerequisite"),
            };
        }
        outcome.with_detail(&format!("completed={completed:?} {evidence}"))
    }

    fn compare(&self, output: &str) -> Outcome {
        let lines: Vec<_> = output.lines().map(horizontal_space).collect();
        let Some(missing) = self.missing_line(&lines) else {
            return Outcome::Pass(format!("matched {} checks", self.checks.len()));
        };
        if self.mode == Mode::Substring {
            let normalized = lines.join("\n");
            let mut rest = normalized.as_str();
            for check in &self.checks {
                let Some((_, tail)) = rest.split_once(&check.literal) else {
                    return Outcome::Mismatch(format!(
                        "missing substring at source line {}",
                        check.number
                    ));
                };
                rest = tail;
            }
            // A partial match can hide a wrong sign or exception name.
            return Outcome::Ambiguous(format!(
                "substring-only match at source line {}",
                missing.number
            ));
        }
        Outcome::Mismatch(format!("failed check at source line {}", missing.number))
    }

    fn missing_line(&self, mut lines: &[String]) -> Option<&Check> {
        // Hermes external/llvh/lib/Support/FileCheck.cpp bounds each region
        // at the first occurrence of its terminating CHECK-LABEL.
        for group in self
            .checks
            .split_inclusive(|check| check.kind == Kind::Label)
        {
            let mut region = lines;
            if let Some(label) = group.last()
                && label.kind == Kind::Label
            {
                let Some(end) = lines.iter().position(|line| *line == label.literal) else {
                    return Some(label);
                };
                (region, lines) = lines.split_at(end + 1);
            }
            for check in group {
                let Some(index) = region.iter().position(|line| *line == check.literal) else {
                    return Some(check);
                };
                if check.kind == Kind::Next && index != 0 {
                    return Some(check);
                }
                region = &region[index + 1..];
            }
        }
        None
    }
}

struct Check {
    kind: Kind,
    number: usize,
    literal: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Line,
    Substring,
}

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    Find,
    Label,
    Next,
}

fn horizontal_space(line: &str) -> String {
    line.split([' ', '\t'])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Verify the complete pin before selecting scripts for unbounded execution.
#[test]
fn hermes() -> jillclimb_observations::Result<()> {
    let mut cases = Vec::new();
    let mut checks = 0;
    for file in fs::read_dir(jillclimb_observations::upstream()?.join("test/hermes"))? {
        let file = file?;
        let name = file
            .file_name()
            .into_string()
            .map_err(|_| "non-Unicode filename")?;
        let id = format!("test/hermes/{name}");
        let script =
            Script::parse(fs::read_to_string(file.path())?).map_err(|e| format!("{id}: {e}"))?;
        checks += script.checks.len();
        cases.push((id, (script, name == "bigint-binary-lshr.js")));
    }
    if checks != 3384 {
        return Err(format!("expected 3384 Hermes checks, found {checks}").into());
    }
    cases.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut hash = Sha256::new();
    for (id, (script, _)) in &cases {
        for check in &script.checks {
            let row = format!(
                "{id}\t{:?}\t{}\t{:?}\t{}\n",
                script.mode, check.number, check.kind, check.literal
            );
            hash.update(row.as_bytes());
        }
    }
    if hash.finish() != CHECK_DIGEST {
        return Err("Hermes FileCheck inventory changed".into());
    }
    // The power test expects a host cap on otherwise representable results.
    cases.retain(|(id, _)| id != "test/hermes/bigint-binary-exponentiate.js");
    let subject = Subject::new()?;
    jillclimb_observations::run(cases, |(script, guard_shift)| {
        script.evaluate(&subject, guard_shift)
    })
}

/// CHECK can skip output until the first following label. NEXT cannot skip blank
/// lines. Only ASCII spaces and tabs are folded inside a line.
#[test]
fn labels_and_adjacency() {
    let script = Script::parse(
        "// RUN: %hermes %s | %FileCheck %s --match-full-lines\n\
         // CHECK: a.*\n//CHECK-LABEL: b\n// CHECK-NEXT: x y"
            .into(),
    )
    .unwrap();
    assert!(matches!(
        script.compare("extra\na.*\n\nb\r\n x \t y \n"),
        Outcome::Pass(_)
    ));
    for bad in [
        "",
        "aaa\nb\nx y",
        "a.*a\nb\nx y",
        "b\na.*\nb\nx y",
        "a.*\nb\n\nx y",
        "a.*\nb\nx\u{a0}y",
        "a.*\nb",
    ] {
        assert!(
            matches!(script.compare(bad), Outcome::Mismatch(_)),
            "{bad:?}"
        );
    }
}

/// Bare substring checks retain their upstream match result, but partial
/// values and reused substrings earn no credit.
#[test]
fn substring_evidence() {
    let script =
        Script::parse("// RUN: %hermes %s | %FileCheck %s\n//CHECK: 3\n//CHECK: 3".into()).unwrap();
    assert!(matches!(script.compare("3\n3\n"), Outcome::Pass(_)));
    assert!(matches!(script.compare("3\n"), Outcome::Mismatch(_)));
    assert!(matches!(script.compare("3\n-3\n"), Outcome::Ambiguous(_)));
    assert!(matches!(script.compare("33\n"), Outcome::Ambiguous(_)));
}

/// Unsupported checks and an empty assertion inventory cannot silently pass.
#[test]
fn invalid_directives() {
    for invalid in [
        "",
        "CHECK-NEXT: x",
        "CHECK:",
        "CHECK-NOT: x",
        "CHECK: {{x}}",
        "CHECK: [[name]]",
        "CHECK: x\n// RUN: %hermes %s | %FileCheck %s",
    ] {
        let source = format!("// RUN: %hermes %s | %FileCheck --match-full-lines %s\n//{invalid}");
        assert!(Script::parse(source).is_err());
    }
}

/// A successful print sequence cannot mask an abrupt completion.
#[test]
fn throw_after_output() -> jillclimb_observations::Result<()> {
    let subject = Subject::new()?;
    let source =
        "// RUN: %hermes %s | %FileCheck --match-full-lines %s\n// CHECK: ok 12\nprint('ok', 12);";
    let script = Script::parse(source.into())?;
    assert!(matches!(script.evaluate(&subject, false), Outcome::Pass(_)));
    let script = Script::parse(format!("{source}\nthrow 1;"))?;
    assert!(
        matches!(script.evaluate(&subject, false), Outcome::Mismatch(detail) if detail.contains("ok 12"))
    );
    Ok(())
}
