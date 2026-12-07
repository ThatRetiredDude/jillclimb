//! CLDR locale identifiers through public `Intl.Locale` scripts.
//!
//! All 1,856 likely-subtag rows and 1,777 canonicalization rows are
//! applicable. `minimize` favors region. The script-favoring column
//! supplies inherited values, but has no separate JS operation. The
//! adjacent display-name file exercises a different API. These results
//! compare pinned CLDR data. They need not agree across locale data versions.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeSet;
use std::fs;

use jillclimb_observations::{Outcome, Result, Sha256, run, upstream};
use jillclimb_subject::{Error, ErrorKind, Observed, Subject};

/// Headerless UTF-8 rows of ID, projected input and expected output,
/// separated by tab and terminated by LF in source order.
const PROJECTION: &str = "e4eb2b638b836f236295e4fab1d3cf97b8eb3680d9e6a5a9a57942cf52f58711";

struct Locale {
    input: String,
    method: Option<&'static str>,
    expected: String,
}

impl Locale {
    fn evaluate(&self, subject: &Subject) -> Outcome {
        // Require the result's Intl.Locale internal slot. A bare string
        // with a successful toString method cannot satisfy this profile.
        let suffix = match self.method {
            Some(name) => format!(".{name}()"),
            None => String::new(),
        };
        let source = format!(
            "Intl.Locale.prototype.toString.call(new Intl.Locale('{}'){suffix})",
            self.input
        );
        Outcome::compare(
            subject.script(&source),
            &Observed::String(self.expected.encode_utf16().collect()),
        )
    }
}

/// Every nonempty field in these two files uses the base language ID
/// grammar. Reject unknown syntax, duplicates and script-literal escapes.
fn language_id(tag: &str) -> bool {
    let letters = |s: &str| s.bytes().all(|b| b.is_ascii_alphabetic());
    let mut parts = tag.split('-').peekable();
    let language = parts.next().unwrap_or_default();
    if !matches!(language.len(), 2 | 3 | 5..=8) || !letters(language) {
        return false;
    }
    parts.next_if(|s| s.len() == 4 && letters(s));
    parts.next_if(|s| {
        (s.len() == 2 && letters(s)) || (s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
    });
    let mut seen = BTreeSet::new();
    for s in parts {
        let variant =
            (5..=8).contains(&s.len()) || (s.len() == 4 && s.as_bytes()[0].is_ascii_digit());
        if !variant
            || !s.bytes().all(|b| b.is_ascii_alphanumeric())
            || !seen.insert(s.to_ascii_lowercase())
        {
            return false;
        }
    }
    true
}

fn rows<const N: usize>(text: &str) -> impl Iterator<Item = Result<[&str; N]>> {
    text.lines().enumerate().filter_map(|(index, line)| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let fields: Vec<_> = line.split(';').map(str::trim).collect();
        Some(
            fields
                .try_into()
                .map_err(|_| format!("expected {N} columns on line {}", index + 1).into()),
        )
    })
}

fn extract(likely: &str, canonical: &str) -> Result<Vec<(String, Locale)>> {
    let mut cases = Vec::new();
    for row in rows(likely) {
        let [source, add, script, region] = row?;
        // ECMA-402 maximize and minimize, step 3. All four FAIL rows
        // have canonical private-use language IDs and no removal fields.
        let add = if add == "FAIL" {
            if !script.is_empty() || !region.is_empty() {
                return Err(format!("unexpected removal result for {source}").into());
            }
            source
        } else {
            add
        };
        let script = if script.is_empty() { add } else { script };
        let region = if region.is_empty() { script } else { region };
        if ![source, add, script, region].into_iter().all(language_id) {
            return Err(format!("invalid likely-subtag row for {source}").into());
        }
        for (op, expected) in [("maximize", add), ("minimize", region)] {
            cases.push((
                format!("likelySubtags/{source}/{op}"),
                Locale {
                    input: source.into(),
                    method: Some(op),
                    expected: expected.into(),
                },
            ));
        }
    }
    for row in rows(canonical) {
        let [source, canonical] = row?;
        let input = source.replace('_', "-");
        let expected = canonical.replace('_', "-");
        if !language_id(&input) || !language_id(&expected) {
            return Err(format!("invalid canonicalization row for {source}").into());
        }
        cases.push((
            format!("localeCanonicalization/{source}/canonicalize"),
            Locale {
                input,
                method: None,
                expected,
            },
        ));
    }
    Ok(cases)
}

/// The independently frozen projection and ID digest cover every row.
/// Guest scripts receive only inputs and actions, with no expected values.
#[test]
fn locale_identifiers() -> Result<()> {
    let dir = upstream()?.join("common/testData/localeIdentifiers");
    let cases = extract(
        &fs::read_to_string(dir.join("likelySubtags.txt"))?,
        &fs::read_to_string(dir.join("localeCanonicalization.txt"))?,
    )?;
    let mut hash = Sha256::new();
    for (id, case) in &cases {
        hash.update(format!("{id}\t{}\t{}\n", case.input, case.expected).as_bytes());
    }
    assert_eq!(hash.finish(), PROJECTION);
    let subject = Subject::new()?;
    run(cases, |case| case.evaluate(&subject))
}

/// Inherited fields, explicit region preferences and error fallback have
/// distinct meanings. Conversion preserves upstream IDs and spelling.
#[test]
fn projection() -> Result<()> {
    let cases = extract(
        "und-Adlm-AQ;ff-Adlm-AQ;;\nady;ady-Cyrl-RU;ady;\nzh-Hant;zh-Hant-TW;zh-Hant;zh-TW\nqaa-CH;FAIL;;",
        "en_US_aaland;en_US",
    )?;
    let expected: Vec<_> = cases
        .iter()
        .map(|(_, case)| case.expected.as_str())
        .collect();
    assert_eq!(
        expected,
        [
            "ff-Adlm-AQ",
            "ff-Adlm-AQ",
            "ady-Cyrl-RU",
            "ady",
            "zh-Hant-TW",
            "zh-TW",
            "qaa-CH",
            "qaa-CH",
            "en-US"
        ]
    );
    assert_eq!(
        cases[8].0,
        "localeCanonicalization/en_US_aaland/canonicalize"
    );
    assert_eq!(cases[8].1.input, "en-US-aaland");
    Ok(())
}

/// Do not silently drop invalid fields or accept missing or wrong results.
#[test]
fn negative_controls() -> Result<()> {
    for row in [
        "en;;;",
        "en;en",
        "en;FAIL;en;",
        "en_US;en-Latn-US;;",
        "en;en;!;en",
    ] {
        assert!(extract(row, "").is_err());
    }
    for row in [
        "en_;en",
        "art_lojban_LOJBAN;jbo",
        "en;;",
        "en;en'",
        "root;und",
    ] {
        assert!(extract("", row).is_err());
    }
    let s = Subject::new()?;
    let expected = Observed::String("en".encode_utf16().collect());
    let wrong = Outcome::compare(s.script("new Intl.Locale('fr').toString()"), &expected);
    assert!(matches!(wrong, Outcome::Mismatch(_)));
    for source in [
        "let Intl = {}; new Intl.Locale('en').toString()",
        "Intl.Locale.prototype.toString.call('en')",
        "Intl.Locale.prototype.toString.call(Object.create(Intl.Locale.prototype))",
    ] {
        let result = s.script(source);
        assert!(
            matches!(result, Err(Error::Throw(Some(ErrorKind::Type), _))),
            "{result:?}"
        );
        assert!(matches!(
            Outcome::compare(result, &expected),
            Outcome::Mismatch(_)
        ));
    }
    Ok(())
}
