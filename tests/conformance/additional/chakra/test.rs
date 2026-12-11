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
use jillclimb_subject::{Error, ErrorKind, Grants, Observed, Subject};

const SHELL: &str = "var WScript = { Echo: print, Arguments: [] }, console = { log: print };";
const LOAD_SCRIPT: &str = r"
    WScript.LoadScript = function (source, mode) {
        if (typeof source !== 'string' || mode !== 'samethread') throw new TypeError();
        const child = $newRealm();
        if (child === globalThis || child.Array === Array) throw new Error();
        child.$evalScript(source);
        return child;
    };
";
const SHIFT_STATE: &str = r"
    Array.isArray(arr) && arr.length === 10 && !Object.hasOwn(arr, 0) &&
    arr[0] === 'hello world' && arr[1] === 123 && arr[9] === 'p9' &&
    Object.getOwnPropertyDescriptor(Object.prototype, '0').set === undefined
";

struct Script {
    source: String,
    expected: String,
    requirement: Requirement,
}

impl Script {
    fn run(&self, subject: &Subject, framework: &str) -> Outcome {
        let grants = Grants {
            eval: matches!(
                self.requirement,
                Requirement::Eval | Requirement::SameThreadRealm
            ),
            ..Grants::default()
        };
        let mut phase = "setup";
        let mut read_only_shift = false;
        let run = subject.run(grants, |session| {
            session.install_streaming_print()?;
            session.script(SHELL)?;
            if matches!(self.requirement, Requirement::SameThreadRealm) {
                session.install_realm_factory()?;
                session.script(LOAD_SCRIPT)?;
            }
            if matches!(self.requirement, Requirement::Framework) {
                // The script guards LoadScriptFile. Preload the real assertions
                // in the same realm without granting a filesystem loader.
                phase = "assertion library";
                session.script(framework)?;
            }
            phase = "script";
            let result = session.script(&self.source);
            if matches!(self.requirement, Requirement::InheritedShift)
                && matches!(&result, Err(Error::Throw(Some(ErrorKind::Type), _)))
            {
                read_only_shift = matches!(session.script(SHIFT_STATE)?, Observed::Boolean(true));
            }
            result
        });
        let outcome = match run.result {
            Err(Error::Throw(Some(ErrorKind::Type), _))
                if read_only_shift && self.shift_prefix(&run.output) =>
            {
                Outcome::Mismatch("TypeError writing inherited index 0 in case 8".into())
            }
            Err(error) => Outcome::from(error),
            Ok(completion) => {
                // EchoCallback in bin/ch/WScriptJsrt.cpp omits embedded NUL.
                // Retain the unmodified transcript as evidence in every case.
                let actual = lines(run.output.iter().copied().filter(|u| *u != 0));
                let expected = lines(self.expected.encode_utf16());
                let normal = format!("normal {completion:?}");
                if actual != expected
                    && matches!(completion, Observed::Object(_))
                    && self.locale_length(&actual)
                {
                    Outcome::Mismatch("normal object, borrowed toLocaleString used length 4".into())
                } else if actual != expected {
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

    fn shift_prefix(&self, actual: &[u16]) -> bool {
        let expected = self.expected.replace("\r\n", "\n");
        let Some((before, _)) = expected.split_once("Test case 8\n") else {
            return false;
        };
        actual
            .iter()
            .copied()
            .eq(before.encode_utf16().chain("Test case 8\n".encode_utf16()))
    }

    fn locale_length(&self, actual: &[u16]) -> bool {
        if !matches!(self.requirement, Requirement::TypedLocale) {
            return false;
        }
        let expected = self.expected.replace("\r\n", "\n");
        let slot = "\n0.00,31.00\n";
        expected.matches(slot).count() == 1
            && actual
                .iter()
                .copied()
                .eq(expected.replace(slot, "\n0,31,,\n").encode_utf16())
    }
}

enum Requirement {
    None,
    Eval,
    Framework,
    SameThreadRealm,
    SpliceApply,
    InheritedShift,
    TypedLocale,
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
            "protoLookupWithGetters.js" => Requirement::InheritedShift,
            "toLocaleString.js" => Requirement::TypedLocale,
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

/// Only the explicit same-thread grant can create a global, run a script,
/// and preserve lexical bindings without leaking them into its parent.
#[test]
fn load_script() -> Result<()> {
    let subject = Subject::new()?;
    let script = Script {
        source: r#"
            const child = WScript.LoadScript("'use strict'; let x = 6; var y = 7;", 'samethread');
            WScript.Echo(child.eval("x * y"), child.y, typeof x, typeof y);
            const other = WScript.LoadScript("", 'samethread');
            WScript.Echo(other.Array !== child.Array, other.eval('typeof x'));
            try { WScript.LoadScript("", 'otherthread'); }
            catch (e) { WScript.Echo(e instanceof TypeError); }
        "#
        .into(),
        expected: "42 7 undefined undefined\ntrue undefined\ntrue\n".into(),
        requirement: Requirement::SameThreadRealm,
    };
    let outcome = script.run(&subject, "");
    assert!(matches!(outcome, Outcome::Pass(_)), "{outcome:?}");
    let run = subject.run(Grants::default(), |session| {
        assert!(session.install_realm_factory().is_err());
        session.script("typeof $newRealm === 'undefined'")
    });
    assert!(matches!(run.result, Ok(Observed::Boolean(true))));
    Ok(())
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

/// The original shift throws in case 8. Run the rest separately, catching
/// each case 11 `TypeError` so later operations can observe partial writes.
/// V8 and `JavaScriptCore` agree on this transcript, including seven throws.
#[test]
fn inherited_writes_after_shift() -> Result<()> {
    let path = jillclimb_observations::upstream()?.join("test/Array/protoLookupWithGetters.js");
    let script = fs::read_to_string(path)?;
    let (_, tail) = script
        .split_once("write(\"Test case 9\");")
        .ok_or("missing case 9")?;
    let mut source = String::from("function write(value) { print(value); }\n");
    let mut guard = false;
    let mut operations = 0;
    for line in tail.lines() {
        guard |= line == "write(\"Test case 11\");";
        if guard && line.starts_with("arr.") {
            source.push_str("try { ");
            source.push_str(line);
            source.push_str(
                " } catch (e) { if (!(e instanceof TypeError)) throw e; write('TypeError'); }",
            );
            operations += 1;
        } else {
            source.push_str(line);
        }
        source.push('\n');
    }
    assert_eq!(operations, 9);
    let run = Subject::new()?.run(Grants::default(), |session| {
        session.install_streaming_print()?;
        session.script(&source)
    });
    assert!(run.result.is_ok(), "{:?}", run.result);
    assert_eq!(
        String::from_utf16(&run.output)?,
        include_str!("inherited.txt")
    );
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
