//! ICU4X's full plural category fixture (Unicode-3.0). Availability depends on
//! locale data. ECMA-402 § Intl.PluralRules.prototype.resolvedOptions fixes
//! the order independently. Both checks contribute to one verdict per row.
//! The operands and rule parser fixtures test private ICU4X APIs.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;

use jillclimb_observations::{Outcome, Sha256, text};
use jillclimb_subject::{Grants, Observed, Session, Subject};

const ORDER: [&str; 6] = ["zero", "one", "two", "few", "many", "other"];
const ROWS_SHA256: &str = "a0681057c3320499b23fc4f60b06d82a610008de00052ed51635339dbbbce5f9";

struct Case<'a> {
    locale: &'a str,
    kind: &'static str,
    categories: Vec<&'a str>,
}

impl<'a> Case<'a> {
    // Consume every field of the pinned format. Only literal ASCII locale
    // tokens and the two mapped plural types may enter a guest script.
    fn parse(input: &'a str) -> jillclimb_observations::Result<Vec<(String, Self)>> {
        let rows = input
            .strip_prefix("[\n  {\n")
            .and_then(|s| s.strip_suffix("\n  }\n]\n"))
            .ok_or("expected ICU4X categories array")?;
        let mut cases = Vec::new();
        let mut digest = Sha256::new();
        for row in rows.split("\n  },\n  {\n") {
            let (locale, rest) = row
                .strip_prefix("    \"langid\": \"")
                .and_then(|s| s.split_once("\",\n    \"plural_type\": \""))
                .ok_or("expected langid and plural_type")?;
            if locale.len() != 2 || !locale.bytes().all(|b| b.is_ascii_lowercase()) {
                return Err("expected two-letter language".into());
            }
            let (kind, names) = rest
                .strip_suffix("\"\n    ]")
                .and_then(|s| s.split_once("\",\n    \"categories\": [\n      \""))
                .ok_or("expected categories")?;
            let kind = match kind {
                "Cardinal" => "cardinal",
                "Ordinal" => "ordinal",
                _ => return Err("unknown plural type".into()),
            };
            let categories: Vec<_> = names.split("\",\n      \"").collect();
            if !ordered(&categories) {
                return Err("invalid upstream category list".into());
            }
            digest.update(format!("{locale}\t{kind}\t{}\n", categories.join(",")).as_bytes());
            cases.push((
                format!("categories/{locale}/{kind}"),
                Self {
                    locale,
                    kind,
                    categories,
                },
            ));
        }
        if digest.finish() != ROWS_SHA256 {
            return Err("ICU4X fixture projection changed".into());
        }
        Ok(cases)
    }

    fn evaluate(&self, subject: &Subject) -> Outcome {
        let options = format!(
            include_str!("cases/plural_rules.js.in"),
            self.locale, self.kind
        );
        let run = subject.run(Grants::default(), |session| {
            match session.script(include_str!("cases/available.js"))? {
                Observed::Boolean(true) => self.inspect(session, &options),
                Observed::Boolean(false) => {
                    Ok(Outcome::Unsupported("Intl.PluralRules unavailable".into()))
                }
                other => Ok(Outcome::Mismatch(format!("availability probe {other:?}"))),
            }
        });
        match run.result {
            Ok(outcome) => outcome,
            Err(error) => error.into(),
        }
    }

    fn inspect(
        &self,
        session: &Session<'_>,
        options: &str,
    ) -> Result<Outcome, jillclimb_subject::Error> {
        let locale = session.script(&format!(
            include_str!("cases/categories.js.in"),
            options = options
        ))?;
        let kind = session.script(include_str!("cases/type.js"))?;
        let (Observed::String(locale_text), Observed::String(kind_text)) = (&locale, &kind) else {
            return Ok(Outcome::Mismatch(format!(
                "locale={locale:?} type={kind:?}"
            )));
        };
        let array = session.script(include_str!("cases/is_array.js"))?;
        if !matches!(array, Observed::Boolean(true)) {
            return Ok(Outcome::Mismatch(format!("Array.isArray {array:?}")));
        }
        let length = session.script(include_str!("cases/length.js"))?;
        let Some(count) =
            (1_u32..=6).find(|&n| matches!(length, Observed::Number(v) if v == f64::from(n)))
        else {
            return Ok(Outcome::Mismatch(format!(
                "invalid array length {length:?}"
            )));
        };
        let mut actual = Vec::new();
        for i in 0..count {
            let value = session.script(&format!(include_str!("cases/category.js.in"), i = i))?;
            let Some(name) = ORDER.into_iter().find(|s| equal(&value, s)) else {
                return Ok(Outcome::Mismatch(format!(
                    "invalid category at {i} in array of length {count}, {value:?}"
                )));
            };
            actual.push(name);
        }
        let available = self.categories.len() == actual.len()
            && self.categories.iter().all(|name| actual.contains(name));
        let ordered = ordered(&actual);
        let detail = format!(
            "locale={} type={} categories={actual:?} available={available} ordered={ordered}",
            text(locale_text),
            text(kind_text)
        );
        if equal(&locale, self.locale) && equal(&kind, self.kind) && available && ordered {
            Ok(Outcome::Pass(detail))
        } else {
            Ok(Outcome::Mismatch(detail))
        }
    }
}

fn equal(value: &Observed, expected: &str) -> bool {
    matches!(value, Observed::String(units) if units.iter().copied().eq(expected.encode_utf16()))
}

fn ordered(categories: &[&str]) -> bool {
    let mut remaining = ORDER.into_iter();
    for category in categories {
        if !remaining.any(|name| name == *category) {
            return false;
        }
    }
    !categories.is_empty()
}

/// Each ICU4X row checks the complete category array in its own fresh realm.
#[test]
fn categories() -> jillclimb_observations::Result<()> {
    let input = fs::read_to_string(
        jillclimb_observations::upstream()?
            .join("components/plurals/tests/fixtures/categories.json"),
    )?;
    let cases = Case::parse(&input)?;
    let subject = Subject::new();
    jillclimb_observations::run(cases, |case| match &subject {
        Ok(subject) => case.evaluate(subject),
        Err(error) => Outcome::Infrastructure(format!("initialization {error:?}")),
    })
}

/// Reordering and missing members fail independently. Coercion, fallback and
/// inherited or omitted array positions cannot satisfy the host check.
#[test]
fn rejects_false_matches() {
    let subject = Subject::new().expect("initialize subject");
    let case = Case {
        locale: "en",
        kind: "cardinal",
        categories: vec!["one", "other"],
    };
    let check = |locale, kind, names| {
        let options = format!(
            include_str!("cases/options.js.in"),
            locale = locale,
            kind = kind,
            names = names
        );
        subject
            .run(Grants::default(), |s| case.inspect(s, &options))
            .result
            .unwrap()
    };
    let correct = include_str!("cases/rejects_false_matches.raw.js");
    assert!(matches!(check("en", "cardinal", correct), Outcome::Pass(_)));
    assert!(matches!(
        check("fr", "cardinal", correct),
        Outcome::Mismatch(_)
    ));
    assert!(matches!(
        check("en", "ordinal", correct),
        Outcome::Mismatch(_)
    ));
    for (names, reason) in [
        (
            include_str!("cases/rejects_false_matches_2.raw.js"),
            "available=true ordered=false",
        ),
        (
            include_str!("cases/rejects_false_matches_3.raw.js"),
            "available=false ordered=true",
        ),
        (
            include_str!("cases/rejects_false_matches_4.raw.js"),
            "available=false ordered=false",
        ),
        (
            include_str!("cases/rejects_false_matches_5.raw.js"),
            "available=false ordered=true",
        ),
        (
            include_str!("cases/rejects_false_matches_6.raw.js"),
            "Array.isArray",
        ),
        (
            include_str!("cases/rejects_false_matches_7.raw.js"),
            "invalid category at 0",
        ),
        (
            include_str!("cases/rejects_false_matches_8.raw.js"),
            "invalid category at 0",
        ),
    ] {
        assert!(
            matches!(check("en", "cardinal", names), Outcome::Mismatch(s) if s.contains(reason)),
            "{names}"
        );
    }
}
