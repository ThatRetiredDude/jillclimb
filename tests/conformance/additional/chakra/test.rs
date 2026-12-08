//! `ChakraCore` Array regressions with explicit stdout baselines and no flags.
//! Run every such default in `test/Array/rlexe.xml` once, in catalog order.
//! Other entries select engine modes or arguments, or use a pass marker.
//! Outside the catalog are `memset_simd.js` (disabled), `memset_tester.js` and
//! three unused baselines (`SpliceBtreeMemoryCorruption`, `array_splice5` and
//! `shift_unshift_es5`). No `WebKit` tests or `ChakraCore` tools run here.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeMap;
use std::fs;

use jillclimb_observations::{Outcome, Result, Sha256};
use jillclimb_subject::{Error, Grants, Observed, Subject};

const SHELL: &str = "var WScript = { Echo: print, Arguments: [] }, console = { log: print };";

struct Script {
    source: String,
    expected: String,
    requirement: Requirement,
}

impl Script {
    fn run(&self, subject: &Subject, framework: &str) -> Outcome {
        let grants = Grants {
            eval: matches!(self.requirement, Requirement::Eval),
            ..Grants::default()
        };
        let mut phase = "setup";
        let run = subject.run(grants, |session| {
            session.install_streaming_print()?;
            session.script(SHELL)?;
            if matches!(self.requirement, Requirement::Framework) {
                // The script guards LoadScriptFile. Preload the real assertions
                // in the same realm without granting a filesystem loader.
                phase = "assertion library";
                session.script(framework)?;
            }
            phase = "script";
            session.script(&self.source)
        });
        let outcome = match run.result {
            // TODO(anp) Supply a distinct same-thread realm for LoadScript
            // once the public host can grant it. Never substitute this realm.
            result @ (Ok(_) | Err(Error::Throw(..)))
                if matches!(self.requirement, Requirement::SameThreadRealm) =>
            {
                Outcome::Unsupported(format!("no WScript.LoadScript grant, result {result:?}"))
            }
            Err(error) => Outcome::from(error),
            Ok(completion) => {
                // EchoCallback in bin/ch/WScriptJsrt.cpp omits embedded NUL.
                // Retain the unmodified transcript as evidence in every case.
                let actual = lines(run.output.iter().copied().filter(|u| *u != 0));
                let expected = lines(self.expected.encode_utf16());
                let normal = format!("normal {completion:?}");
                if actual != expected {
                    Outcome::Mismatch(format!("{normal}, expected {:?}", self.expected))
                } else if matches!(self.requirement, Requirement::SpliceApply) {
                    // A missing apply could itself produce the expected TypeError
                    // when these scripts try to replace a non-writable element.
                    match subject.script("Array.prototype.splice.apply([7], [0,1])[0] === 7") {
                        Ok(Observed::Boolean(true)) => Outcome::Pass(normal),
                        probe @ (Ok(_) | Err(Error::Throw(..))) => {
                            Outcome::Unsupported(format!("{normal}, splice.apply probe {probe:?}"))
                        }
                        Err(error) => Outcome::from(error).with_detail(&normal),
                    }
                } else {
                    Outcome::Pass(normal)
                }
            }
        };
        outcome.with_detail(&format!(
            "{phase}, raw stdout {}",
            jillclimb_observations::text(&run.output)
        ))
    }
}

enum Requirement {
    None,
    Eval,
    Framework,
    SameThreadRealm,
    SpliceApply,
}

// test/runtests.py replaces CR+LF by LF on both streams. Bare CR, empty
// lines, spaces and the final newline are significant.
fn lines(units: impl Iterator<Item = u16>) -> Vec<u16> {
    let mut result = Vec::new();
    for unit in units {
        if unit == u16::from(b'\n') {
            while result.last() == Some(&u16::from(b'\r')) {
                result.pop();
            }
        }
        result.push(unit);
    }
    result
}

// Consume only the pinned catalog's line-oriented, unconditional defaults.
// Reject unrecognized rules rather than dropping them or inventing a baseline.
fn catalog(input: &str) -> Result<Vec<(&str, &str)>> {
    let mut xml = input.lines().map(str::trim);
    if xml.next() != Some(r#"<?xml version="1.0" encoding="utf-8"?>"#)
        || xml.next() != Some("<regress-exe>")
    {
        return Err("invalid Array catalog".into());
    }
    let mut selected = Vec::new();
    let mut pairs = Sha256::new();
    let mut outside = Vec::new();
    let mut flags = 0;
    let mut markers = 0;
    loop {
        match xml.next() {
            Some("</regress-exe>") => break,
            Some("<!--") if xml.any(|line| line == "-->") => continue,
            Some("<test>") if xml.next() == Some("<default>") => {}
            _ => return Err("invalid catalog entry".into()),
        }
        let mut fields = BTreeMap::new();
        for line in xml.by_ref() {
            if line == "</default>" {
                break;
            }
            if line.starts_with("<!--") && line.ends_with("-->") {
                continue;
            }
            let (tag, text) = line
                .strip_prefix('<')
                .and_then(|s| s.split_once('>'))
                .ok_or("missing tag")?;
            let value = text
                .strip_suffix(&format!("</{tag}>"))
                .ok_or("unclosed tag")?;
            if !matches!(
                tag,
                "files" | "baseline" | "tags" | "timeout" | "compile-flags"
            ) || value.is_empty()
                || value.contains(['<', '>', '&'])
                || fields.insert(tag, value).is_some()
            {
                return Err(format!("invalid Array catalog field {tag}").into());
            }
        }
        if xml.next() != Some("</test>") {
            return Err("unexpected conditional or missing closing tag".into());
        }
        let name = fields.remove("files").ok_or("missing script")?;
        let ordinal = 1 + selected.len() + flags + markers;
        if let Some(mode) = fields.get("compile-flags") {
            flags += 1;
            outside.push(format!(
                "outside profile #{ordinal} {name}, compile-flags {mode}"
            ));
        } else if let Some(baseline) = fields.remove("baseline") {
            for (path, suffix) in [(name, ".js"), (baseline, ".baseline")] {
                let stem = path.strip_suffix(suffix).ok_or("unexpected file type")?;
                if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    return Err("invalid Array catalog path".into());
                }
            }
            if fields.get("tags").is_some_and(|tags| *tags != "Slow") {
                return Err("unrecognized Array profile tags".into());
            }
            pairs.update(format!("test/Array/{name}\ttest/Array/{baseline}\n").as_bytes());
            selected.push((name, baseline));
        } else {
            markers += 1;
            outside.push(format!(
                "outside profile #{ordinal} {name}, no explicit stdout baseline"
            ));
        }
    }
    if xml.next().is_some() || (flags, markers, selected.len()) != (63, 20, 48) {
        return Err("Array catalog changed".into());
    }
    // A swapped baseline preserves the script inventory but changes verdicts.
    if pairs.finish() != "b195b301173e83788695a4a8912d4a752bc60712476b9268cdea379d0926793b" {
        return Err("unexpected Array script/baseline pairs".into());
    }
    println!("{}", outside.join("\n"));
    Ok(selected)
}

/// All selected scripts retain their original goal, loop counts and expected output.
#[test]
fn profile() -> Result<()> {
    let root = jillclimb_observations::upstream()?;
    let array = root.join("test/Array");
    let xml = fs::read_to_string(array.join("rlexe.xml"))?;
    let framework = fs::read_to_string(root.join("test/UnitTestFramework/UnitTestFramework.js"))?;
    let mut cases = Vec::new();
    for (name, baseline) in catalog(&xml)? {
        let requirement = match name {
            "array_init.js" | "array_init2.js" => Requirement::Eval,
            "array_splice_515632.js" => Requirement::Framework,
            "shift_unshift.js" => Requirement::SameThreadRealm,
            "array_splice.js" | "array_splice_double.js" => Requirement::SpliceApply,
            _ => Requirement::None,
        };
        let script = Script {
            source: fs::read_to_string(array.join(name))?,
            expected: fs::read_to_string(array.join(baseline))?,
            requirement,
        };
        cases.push((format!("test/Array/{name}"), script));
    }
    let subject = Subject::new()?;
    jillclimb_observations::run(cases, |case| case.run(&subject, &framework))
}

/// Echo preserves blank lines, ordered string-hint conversion and partial output.
#[test]
fn echo() -> Result<()> {
    let script = Script {
        source: r#"
            WScript.Echo();
            print(undefined, null, [1,2], "x\0y");
            console.log("before", {
                valueOf: function () { return 1; },
                toString: function () { print("nested"); return "end"; }
            });
            try {
                print("prefix", { toString: function () { throw 42; } });
            } catch (n) { WScript.Echo(n); }
        "#
        .into(),
        expected: "\r\nundefined null 1,2 xy\nbeforenested\n end\nprefix42\r\r\n".into(),
        requirement: Requirement::None,
    };
    let outcome = script.run(&Subject::new()?, "");
    assert!(matches!(outcome, Outcome::Pass(_)), "{outcome:?}");
    Ok(())
}

/// Matching stdout before a throw, missing lines and whitespace differences fail.
#[test]
fn incomplete_or_different_output() -> Result<()> {
    let subject = Subject::new()?;
    for (source, expected) in [
        ("print('ok'); throw 1", "ok\n"),
        ("print('ok')", "ok\n\n"),
        ("print('ok')", "ok"),
        ("print('a\\rb')", "ab\n"),
        ("print(' x ')", "x\n"),
    ] {
        let script = Script {
            source: source.into(),
            expected: expected.into(),
            requirement: Requirement::None,
        };
        let outcome = script.run(&subject, "");
        assert!(matches!(outcome, Outcome::Mismatch(_)), "{outcome:?}");
    }
    Ok(())
}

/// Unknown fields, broken pairings and paths outside the fixture tree fail closed.
#[test]
fn invalid_catalog() -> Result<()> {
    let xml = fs::read_to_string(jillclimb_observations::upstream()?.join("test/Array/rlexe.xml"))?;
    for replacement in [
        "<baseline>array_ctr.baseline</baseline>",
        "<baseline>../array_fastinit.baseline</baseline>",
        "<alternate>array_fastinit.baseline</alternate>",
        "<baseline>array_fastinit.baseline</baseline>\n<files>pop3.js</files>",
    ] {
        let broken = xml.replace("<baseline>array_fastinit.baseline</baseline>", replacement);
        catalog(&broken).expect_err("invalid catalog accepted");
    }
    Ok(())
}
