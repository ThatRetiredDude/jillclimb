//! All lowercasing and uppercasing records in ICU4C's casing.txt.
//! The nonempty locales compare against ICU's particular language data.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;

use jillclimb_observations::Outcome;
use jillclimb_subject::{Observed, Subject};

const FILE: &str = "icu4c/source/test/testdata/casing.txt";
const CASING: &str = r#"Headers { "Input", "Output", "Locale" }"#;
const TITLE: &str = r#"Headers { "Input", "Output", "Locale", "Type", "Options" }"#;
const FOLD: &str = r#"Headers { "Input", "Output", "Options" }"#;

struct Case {
    script: String,
    expected: Vec<u16>,
}

impl Case {
    fn evaluate(self, subject: &Subject) -> Outcome {
        Outcome::compare(
            subject.script(&self.script),
            &Observed::String(self.expected),
        )
    }
}

// This pinned resource file uses one row per line and no escaped fields.
// Require that subset so a quoted ICU field is also a JS string literal.
fn fields(row: &str, last: bool) -> Result<Vec<&str>, &'static str> {
    let text = row.strip_prefix("{ \"").ok_or("missing ICU row")?;
    let end = if last { "\" }" } else { "\" }," };
    let (body, comment) = text.split_once(end).ok_or("unterminated ICU row")?;
    if !comment.is_empty() && !comment.trim_start().starts_with("//") {
        return Err("trailing ICU data");
    }
    let mut values = Vec::new();
    for value in body.split("\", \"") {
        if value.contains(['"', '\\', '\n', '\r', '\u{2028}', '\u{2029}']) {
            return Err("unsupported ICU quoting");
        }
        values.push(value);
    }
    Ok(values)
}

fn extract(source: &str) -> Result<Vec<(String, Case)>, &'static str> {
    let (_, data) = source
        .split_once("\n    TestData {\n")
        .ok_or("missing ICU TestData")?;
    let mut lines = data
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with("//"));
    let mut cases = Vec::new();
    // Exclude titlecasing/1..=15 and casefolding/1..=2. ECMAScript
    // String has neither titlecasing nor full case folding. Check both
    // excluded sections to detect additional operations or records.
    for (name, header, count, width, method) in [
        ("lowercasing", CASING, 3, 3, Some("LowerCase")),
        ("uppercasing", CASING, 3, 3, Some("UpperCase")),
        ("titlecasing", TITLE, 15, 5, None),
        ("casefolding", FOLD, 2, 3, None),
    ] {
        if lines.next() != Some(format!("{name} {{").as_str())
            || lines.next() != Some(header)
            || lines.next() != Some("Cases {")
        {
            return Err("unexpected ICU section or columns");
        }
        for index in 1..=count {
            let row = lines.next().ok_or("truncated ICU section")?;
            let values = fields(row, index == count)?;
            if values.len() != width {
                return Err("incorrect ICU row width");
            }
            if let Some(method) = method {
                let [input, output, locale] = values[..] else {
                    return Err("missing ICU casing field");
                };
                let script = if locale.is_empty() {
                    format!(
                        include_str!("cases/default_case.js.in"),
                        input = input,
                        method = method
                    )
                } else {
                    format!(
                        include_str!("cases/locale_case.js.in"),
                        input = input,
                        method = method,
                        locale = locale
                    )
                };
                let expected = output.encode_utf16().collect();
                cases.push((format!("{name}/{index}"), Case { script, expected }));
            }
        }
        if lines.next() != Some("}") || lines.next() != Some("}") {
            return Err("extra or missing ICU cases");
        }
    }
    if !lines.eq(["}", "}"]) {
        return Err("trailing or missing ICU sections");
    }
    Ok(cases)
}

/// Every pinned case runs in a fresh realm. Compare all UTF-16 units.
#[test]
fn casing() -> jillclimb_observations::Result<()> {
    let source = fs::read_to_string(jillclimb_observations::upstream()?.join(FILE))?;
    let rows = extract(&source)?;
    let subject = Subject::new();
    jillclimb_observations::run(rows, |case| match &subject {
        Ok(subject) => case.evaluate(subject),
        Err(error) => Outcome::Infrastructure(error.to_string()),
    })
}

/// Preserve the requested locale, precise section widths and string bounds.
#[test]
fn inputs() -> jillclimb_observations::Result<()> {
    let source = fs::read_to_string(jillclimb_observations::upstream()?.join(FILE))?;
    let rows = extract(&source)?;
    assert_eq!(rows.len(), 6);
    assert!(rows[0].1.script.starts_with("\" "));
    assert!(rows[1].1.script.ends_with(".toLowerCase()"));
    assert!(rows[2].1.script.ends_with(r#".toLocaleLowerCase("tur")"#));
    assert!(rows[4].1.script.ends_with(".toUpperCase()"));
    assert!(rows[5].1.script.ends_with(r#".toLocaleUpperCase("az")"#));
    assert_ne!(rows[1].1.expected, rows[2].1.expected);
    assert_ne!(rows[4].1.expected, rows[5].1.expected);
    assert!(extract(&source.replace(CASING, FOLD)).is_err());
    assert!(extract(&source.replace("uppercasing {", "lowercasing {")).is_err());
    assert!(extract(&source.replace("\"tur\"", "\"tur\", \"\"")).is_err());
    assert!(extract(&source.replace("Cases {", "Cases {\n{ \"\", \"\", \"\" },")).is_err());
    assert!(extract(&source[..source.find("casefolding {").unwrap()]).is_err());
    for row in [r#"{ "\u0049", "i", "" }"#, r#"{ "a";x;"b", "abc", "" }"#] {
        assert_eq!(fields(row, true), Err("unsupported ICU quoting"));
    }
    Ok(())
}

/// Dropping a locale, a supplementary code point or the return value
/// must never satisfy an upstream string expectation.
#[test]
fn wrong_results() -> jillclimb_observations::Result<()> {
    let subject = Subject::new()?;
    for (script, expected) in [
        (include_str!("cases/lower.js"), "ı"),
        (include_str!("cases/a.js"), "a𐐭"),
        (include_str!("cases/undefined.js"), "undefined"),
    ] {
        let case = Case {
            script: script.to_owned(),
            expected: expected.encode_utf16().collect(),
        };
        assert!(matches!(case.evaluate(&subject), Outcome::Mismatch(_)));
    }
    Ok(())
}
