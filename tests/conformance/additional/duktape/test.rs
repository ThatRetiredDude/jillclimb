//! Duktape's bi-json language scripts with their literal stdout baselines.
//! doc/testcases.rst and src-tools/lib/testing/duktape/parse_test_expect.js
//! define the framing. The pinned files use only top-level block comments.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;
use std::iter::repeat_n;

use jillclimb_observations::{Outcome, Result, Sha256, run, text, upstream};
use jillclimb_subject::{Grants, Observed, Subject};

const DIRECTORY: &str = "tests/ecmascript/bi-json";

struct Script {
    source: String,
    expected: String,
    blocks: usize,
    metadata: &'static str,
    guard: Guard,
}

impl Script {
    fn read(suffix: &str, raw: &str) -> Result<Self> {
        if !raw.is_ascii() || !raw.ends_with('\n') || raw.contains(['\r', '\0']) {
            return Err("unexpected Duktape source encoding".into());
        }
        let mut source = String::with_capacity(raw.len());
        let mut expected = String::new();
        let mut blocks = 0;
        let mut metadata = "standard";
        let mut lines = raw.split_inclusive('\n');
        while let Some(line) = lines.next() {
            match line {
                "/*===\n" => {
                    blocks += 1;
                    mask(&mut source, line);
                    loop {
                        let line = lines.next().ok_or("unterminated Duktape expectation")?;
                        mask(&mut source, line);
                        if line == "===*/\n" {
                            break;
                        }
                        if line.contains("/*") || line.contains("*/") {
                            return Err("malformed Duktape expectation".into());
                        }
                        expected.push_str(line);
                    }
                }
                "/*---\n" if metadata == "standard" => {
                    let value = lines.next().ok_or("missing Duktape metadata")?;
                    metadata = match value {
                        "nonstandard: true\n" => "nonstandard",
                        "custom: true\n" => "custom",
                        _ => return Err("unknown Duktape metadata".into()),
                    };
                    if lines.next() != Some("---*/\n") {
                        return Err("unterminated Duktape metadata".into());
                    }
                    for item in [line, value, "---*/\n"] {
                        mask(&mut source, item);
                    }
                }
                _ => {
                    if ["/*===", "===*/", "/*---", "---*/", "//>", "/*@"]
                        .iter()
                        .any(|tag| line.contains(tag))
                    {
                        return Err("unsupported Duktape directive".into());
                    }
                    source.push_str(line);
                }
            }
        }
        if blocks == 0 || source.trim().is_empty() {
            return Err("missing Duktape expectation or script".into());
        }
        let guard = match suffix {
            "dec-string" => Guard::Count(262_144, 1024),
            "enc-string" => Guard::Count(0, 262_144),
            "enc-codepoints" => Guard::Count(65_536, 0),
            _ if expected.contains("SyntaxError") => Guard::Parse,
            _ => Guard::None,
        };
        if expected.is_empty() && !matches!(guard, Guard::Count(_, _)) {
            return Err("unexpected empty Duktape expectation".into());
        }
        Ok(Self {
            source,
            expected,
            blocks,
            metadata,
            guard,
        })
    }

    fn evaluate(&self, subject: &Subject) -> Outcome {
        let result = subject.run(Grants { print: true }, |realm| realm.script(&self.source));
        let matches = result
            .output
            .iter()
            .copied()
            .eq(self.expected.encode_utf16());
        let detail = format!("{} stdout={}", self.metadata, transcript(&result.output));
        if let Err(error) = result.result {
            return Outcome::from(error).with_detail(&detail);
        }
        if !matches {
            return Outcome::Mismatch(detail);
        }
        self.confirm(subject).with_detail(&detail)
    }

    // Never award a negative-only match to an absent operation. Stress
    // scripts with no output after the loops get a separate counted replay.
    // Their primary run above has no guest instrumentation.
    fn confirm(&self, subject: &Subject) -> Outcome {
        let check = match self.guard {
            Guard::None => return Outcome::Pass("completed".into()),
            Guard::Parse => "JSON.parse('17') === 17",
            Guard::Count(parsed, serialized) => return self.count(subject, parsed, serialized),
        };
        match subject.script(check) {
            Ok(Observed::Boolean(true)) => {
                Outcome::Pass("completed, positive control passed".into())
            }
            Ok(value) => Outcome::Unsupported(format!("positive control returned {value:?}")),
            Err(error) => Outcome::from(error).with_detail("positive control failed"),
        }
    }

    fn count(&self, subject: &Subject, parsed: u32, serialized: u32) -> Outcome {
        // Each JSON operation in these three scripts takes exactly one
        // argument. Count completed calls without changing their result.
        let replay = subject.run(Grants { print: true }, |realm| {
            realm.script(
                r#"
                var parsed = 0, serialized = 0;
                (function (parse, stringify) {
                    JSON.parse = function (s) { var v = parse(s); parsed++; return v; };
                    JSON.stringify = function (s) { var v = stringify(s); serialized++; return v; };
                })(JSON.parse, JSON.stringify);
            "#,
            )?;
            realm.script(&self.source)?;
            Ok((realm.script("parsed")?, realm.script("serialized")?))
        });
        let detail = format!("counted replay stdout={}", transcript(&replay.output));
        let observed = match replay.result {
            Ok(value) => value,
            Err(error) => return Outcome::from(error).with_detail(&detail),
        };
        let counts = format!("completed parse/stringify calls: {observed:?}");
        if replay
            .output
            .iter()
            .copied()
            .eq(self.expected.encode_utf16())
            && matches!(observed, (Observed::Number(p), Observed::Number(s)) if p == f64::from(parsed) && s == f64::from(serialized))
        {
            Outcome::Pass(counts)
        } else {
            Outcome::Ambiguous(counts).with_detail(&detail)
        }
    }
}

enum Guard {
    None,
    Parse,
    Count(u32, u32),
}

// Keep exact exceptions for large transcripts small. Hash the original
// code units to preserve lone surrogates and every line ending.
fn transcript(units: &[u16]) -> String {
    if units.len() <= 4096 {
        return text(units);
    }
    let mut hash = Sha256::new();
    for unit in units {
        hash.update(&unit.to_be_bytes());
    }
    format!("{} units utf16be-sha256={}", units.len(), hash.finish())
}

fn sha256(data: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(data.as_bytes());
    hash.finish()
}

// Keep original executable source and every byte offset and line break.
// The expected output and metadata remain exclusively in the host.
fn mask(source: &mut String, line: &str) {
    source.extend(repeat_n(' ', line.len() - 1));
    source.push('\n');
}

/// Every case is a complete script in an independent sloppy realm.
#[test]
fn profile() -> Result<()> {
    let mut files =
        fs::read_dir(upstream()?.join(DIRECTORY))?.collect::<std::io::Result<Vec<_>>>()?;
    files.sort_unstable_by_key(fs::DirEntry::file_name);
    let mut cases = Vec::new();
    // Hash the independent inventory of original source and expectation
    // bytes, including metadata, block boundaries and exact line counts.
    let mut inventory = Sha256::new();
    inventory.update(b"path\tsource_sha256\tprofile\tblocks\tlines\tbytes\texpect_sha256\n");
    for entry in files {
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "invalid Duktape path")?;
        let suffix = name
            .strip_prefix("test-bi-json-")
            .and_then(|s| s.strip_suffix(".js"))
            .ok_or("unexpected Duktape file")?;
        let id = format!("{DIRECTORY}/{name}");
        let raw = fs::read_to_string(entry.path())?;
        let script = Script::read(suffix, &raw)?;
        let row = format!(
            "{id}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            sha256(&raw),
            script.metadata,
            script.blocks,
            script.expected.lines().count(),
            script.expected.len(),
            sha256(&script.expected)
        );
        inventory.update(row.as_bytes());
        // These use a finite JSON depth in //tests/suites/limited_host.
        if !matches!(
            suffix,
            "dec-reclimit" | "enc-reclimit" | "dec-reviver-array-rec" | "dec-reviver-object-rec"
        ) {
            cases.push((id, script));
        }
    }
    if inventory.finish() != "47fb6ffe801cc1d73c99f58c7e85a63610477ed9c4845f2b2686304698d47d08" {
        return Err("Duktape input or expected output changed".into());
    }
    let subject = Subject::new()?;
    run(cases, |script| script.evaluate(&subject))
}

/// Duktape concatenates all blocks without stripping their last LF, even
/// across empty blocks. Preserve original offsets of executable statements.
#[test]
fn framing() -> Result<()> {
    let source = "/*---\ncustom: true\n---*/\n/*===\n===*/\nprint('a');\n/*===\n a \n\n===*/\n";
    let script = Script::read("fixture", source)?;
    assert_eq!(script.expected, " a \n\n");
    assert_eq!(script.blocks, 2);
    assert_eq!(script.metadata, "custom");
    assert_eq!(script.source.len(), source.len());
    assert_eq!(script.source.find("print"), source.find("print"));
    assert_eq!(script.source.lines().count(), source.lines().count());
    assert!(!script.source.contains("custom") && !script.source.contains(" a "));
    for raw in [
        "print();\n",
        "/*===\n===*/\n",
        "/*===\n",
        "/*===\n/*===\n===*/\nprint();\n",
        "/*===\nx\n===*/\n/*---\nskip: true\n---*/\nprint();\n",
        "/*===\nx\n===*/\nprint(); //>x\n",
    ] {
        assert!(Script::read("fixture", raw).is_err());
    }
    Ok(())
}

/// Even matching stdout earns no credit after a throw or quota.
/// Reject dropped, reordered, trimmed or extra lines and skipped loops.
#[test]
fn negative_controls() -> Result<()> {
    let subject = Subject::new()?;
    let mut script = Script::read(
        "fixture",
        "/*===\n a \n\nb\n===*/\nprint(' a '); print(); print('b');\n",
    )?;
    assert!(matches!(script.evaluate(&subject), Outcome::Pass(_)));
    for wrong in [" a \nb\n", "a\n\nb\n", "b\n\n a \n", " a \n\nb\n\n"] {
        script.expected = wrong.into();
        assert!(matches!(script.evaluate(&subject), Outcome::Mismatch(_)));
    }
    let mut stress = Script::read(
        "dec-string",
        "/*===\n===*/\nJSON.parse(JSON.stringify('x'));\n",
    )?;
    assert!(matches!(stress.evaluate(&subject), Outcome::Ambiguous(_)));
    stress.guard = Guard::Count(1, 1);
    assert!(matches!(stress.evaluate(&subject), Outcome::Pass(_)));
    stress.source = "if(false)JSON.parse(JSON.stringify('x'));".into();
    assert!(matches!(stress.evaluate(&subject), Outcome::Ambiguous(_)));
    stress.source = "throw new RangeError()".into();
    assert!(matches!(stress.evaluate(&subject), Outcome::Mismatch(_)));
    let limited = Subject::with_parse_work(4096)?;
    stress.source = " ".repeat(4097);
    assert!(matches!(stress.evaluate(&limited), Outcome::Quota(_)));
    Ok(())
}
