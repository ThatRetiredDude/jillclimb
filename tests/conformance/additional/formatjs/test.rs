//! Each expanded Vitest title counts once. All its comparisons must match
//! the pinned `FormatJS` expectations, even when locale data differs. The
//! guest uses jillclimb's native `Intl.NumberFormat` throughout.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use jillclimb_observations::Outcome;
use jillclimb_subject::{Grants, Observed, Session, Subject};

const ROOT: &str = "packages/intl-numberformat/tests";
const PERCENT: &str = "style:'percent',notation:'compact'";
const ACCOUNTING: &str = "style:'currency',currency:'USD',currencySign:'accounting'";
const MODES: [&str; 5] = ["auto", "always", "never", "exceptZero", "negative"];

// FormatJS skips the last two decimal columns. Test262 exercises every
// cell in the same-named .js files under intl402/NumberFormat/prototype/format/.
const DECIMAL_INPUTS: [(&str, &str); 9] = [
    ("negativeInfinity", "-Infinity"),
    ("negative", "-987"),
    ("negativeNearZero", "-0.0001"),
    ("negativeZero", "-0"),
    ("zero", "0"),
    ("positiveNearZero", "0.0001"),
    ("positive", "987"),
    ("positiveInfinity", "Infinity"),
    ("nan", "NaN"),
];

struct Case {
    title: String,
    required: usize,
    groups: Vec<Group>,
}

impl Case {
    fn evaluate(self, subject: &Subject) -> Outcome {
        let mut results = Vec::new();
        for group in self.groups {
            results.extend(group.evaluate(subject));
        }
        combined(&self.title, self.required, results)
    }
}

// A group keeps the formatters shared by a sequence of assertions in one fresh realm.
struct Group {
    setup: String,
    checks: Vec<Check>,
}

impl Group {
    fn new(locale: &str, options: &str, checks: Vec<Check>) -> Self {
        Self {
            setup: format!(
                include_str!("cases/number_format.js.in"),
                locale = locale,
                options = options
            ),
            checks,
        }
    }

    fn evaluate(&self, subject: &Subject) -> Vec<Outcome> {
        let run = subject.run(Grants::default(), |session| {
            session.script(&self.setup)?;
            let mut results = Vec::new();
            for check in &self.checks {
                results.push(check.evaluate(session));
            }
            Ok(results)
        });
        match run.result {
            Ok(results) => results,
            Err(error) => {
                let failure = Outcome::from(error);
                self.checks
                    .iter()
                    .map(|check| {
                        failure.clone().with_detail(&format!(
                            "{check:?} unreached after {} failed",
                            self.setup
                        ))
                    })
                    .collect()
            }
        }
    }
}

#[derive(Debug)]
enum Check {
    Text(String, String),
    PercentParts(String, Vec<Part>),
    MinusSources(String, Vec<String>),
    Affixes {
        value: String,
        mode: String,
        locale: String,
    },
}

impl Check {
    fn evaluate(&self, session: &Session<'_>) -> Outcome {
        let outcome = match self {
            Self::Text(expression, expected) => Outcome::compare(
                session.script(expression),
                &Observed::String(expected.encode_utf16().collect()),
            ),
            Self::PercentParts(expression, expected) => {
                let range = expected.iter().any(|part| part.source.is_some());
                match parts(
                    session,
                    expression,
                    include_str!("cases/percent_sign.raw.js"),
                    range,
                ) {
                    Ok(actual) => compare(&actual, expected),
                    Err(error) => error,
                }
            }
            Self::MinusSources(expression, expected) => {
                match parts(
                    session,
                    expression,
                    include_str!("cases/minus_sign.raw.js"),
                    true,
                ) {
                    Ok(actual) => {
                        let sources: Option<Vec<_>> =
                            actual.into_iter().map(|p| p.source).collect();
                        match sources {
                            Some(sources) => compare(&sources, expected),
                            None => Outcome::Mismatch("missing endpoint source".into()),
                        }
                    }
                    Err(error) => error,
                }
            }
            Self::Affixes {
                value,
                mode,
                locale,
            } => match affixes(session, value, mode, locale) {
                Ok(detail) => Outcome::Pass(detail),
                Err(error) => error,
            },
        };
        outcome.with_detail(&format!("{self:?}"))
    }
}

#[derive(Debug, PartialEq)]
struct Part {
    kind: String,
    value: String,
    source: Option<String>,
}

fn text(session: &Session<'_>, expression: &str) -> Result<String, Outcome> {
    let observed = session.script(expression)?;
    let Observed::String(units) = observed else {
        return Err(Outcome::Mismatch(format!(
            "expected string, got {observed:?}"
        )));
    };
    String::from_utf16(&units).map_err(|_| Outcome::Mismatch(format!("UTF-16 {units:?}")))
}

fn parts(
    session: &Session<'_>,
    expression: &str,
    filter: &str,
    range: bool,
) -> Result<Vec<Part>, Outcome> {
    let query = format!(
        include_str!("cases/select.js.in"),
        expression = expression,
        filter = filter
    );
    let observed = session.script(&query)?;
    // Every projection here contains at most two selected parts.
    let count = match observed {
        Observed::Number(0.0) => 0,
        Observed::Number(1.0) => 1,
        Observed::Number(2.0) => 2,
        _ => {
            return Err(Outcome::Mismatch(format!(
                "unexpected part count {observed:?}"
            )));
        }
    };
    let mut result = Vec::new();
    for index in 0..count {
        let p = format!(include_str!("cases/item.js.in"), index = index);
        let keys = text(session, &format!(include_str!("cases/keys.js.in"), p = p))?;
        let expected = if range {
            r#"["source","type","value"]"#
        } else {
            r#"["type","value"]"#
        };
        if keys != expected {
            return Err(Outcome::Mismatch(format!("{p} keys {keys:?}")));
        }
        result.push(Part {
            kind: text(session, &format!(include_str!("cases/kind.js.in"), p = p))?,
            value: text(session, &format!(include_str!("cases/value.js.in"), p = p))?,
            source: if range {
                Some(text(
                    session,
                    &format!(include_str!("cases/part_source.js.in"), p = p),
                )?)
            } else {
                None
            },
        });
    }
    Ok(result)
}

fn compare<T>(actual: &T, expected: &T) -> Outcome
where
    T: PartialEq + std::fmt::Debug,
{
    let detail = format!("{actual:?}");
    if actual == expected {
        Outcome::Pass(detail)
    } else {
        Outcome::Mismatch(detail)
    }
}

// Equality alone would credit two empty results, ignored sign options or
// fallback from ar-SS to ar, which can change the regional defaults.
fn affixes(
    session: &Session<'_>,
    value: &str,
    mode: &str,
    locale: &str,
) -> Result<String, Outcome> {
    let numeric = match value {
        "NaN" => "nan",
        "Infinity" | "-Infinity" => "infinity",
        _ => "integer",
    };
    let collect = |name: &str| {
        let has_value = session.script(&format!(
            include_str!("cases/formatted.js.in"),
            name = name,
            value = value,
            numeric = numeric
        ))?;
        if !matches!(has_value, Observed::Boolean(true)) {
            return Err(Outcome::Ambiguous(format!(
                "{name} missing nonempty {numeric} part"
            )));
        }
        parts(
            session,
            "formatted",
            include_str!("cases/sign_parts.raw.js"),
            false,
        )
    };
    let compact = collect("compact")?;
    let standard =
        collect("standard").map_err(|e| e.with_detail(&format!("compact {compact:?}")))?;
    let mut detail = format!("compact {compact:?}, standard {standard:?}");
    if compact != standard {
        return Err(Outcome::Mismatch(detail));
    }
    if !supported_signs(&compact, value, mode) {
        return Err(Outcome::Ambiguous(format!(
            "unsupported equal affixes {detail}"
        )));
    }
    for name in ["compact", "standard"] {
        let resolved = |script: &str| text(session, script).map_err(|e| e.with_detail(&detail));
        let resolved_locale = resolved(&format!(include_str!("cases/options.js.in"), name = name))?;
        let style = resolved(include_str!("cases/option_style.js"))?;
        let notation = resolved(include_str!("cases/notation.js"))?;
        let sign = resolved(include_str!("cases/sign_display.js"))?;
        detail.push_str(&format!(
            " {name}({resolved_locale:?},{style:?},{notation:?},{sign:?})"
        ));
        if resolved_locale != locale || style != "percent" || notation != name || sign != mode {
            return Err(Outcome::Unsupported(format!(
                "unsupported equal affixes {detail}"
            )));
        }
    }
    Ok(detail)
}

// ECMA-402 GetNumberFormatPattern distinguishes negative zero from other
// negative values for the negative and exceptZero sign modes.
fn supported_signs(parts: &[Part], value: &str, mode: &str) -> bool {
    let negative = value.starts_with('-');
    let zero = matches!(value, "0" | "-0" | "NaN");
    let signed = match mode {
        "auto" => negative,
        "always" => true,
        "never" => false,
        "exceptZero" => !zero,
        "negative" => negative && !zero,
        _ => return false,
    };
    let sign = if negative { "minusSign" } else { "plusSign" };
    parts.len() == 1 + usize::from(signed)
        && parts
            .iter()
            .all(|p| !p.value.is_empty() && p.source.is_none())
        && parts.iter().any(|p| p.kind == "percentSign")
        && (!signed || parts.iter().any(|p| p.kind == sign))
}

fn combined(title: &str, required: usize, outcomes: Vec<Outcome>) -> Outcome {
    let detail = format!("{title} {outcomes:?}");
    if outcomes.len() != required || required == 0 {
        return Outcome::Infrastructure(format!("expected {required} comparisons in {detail}"));
    }
    let mut selected = &outcomes[0];
    for outcome in &outcomes {
        if matches!(selected, Outcome::Pass(_)) || matches!(outcome, Outcome::Infrastructure(_)) {
            selected = outcome;
        }
    }
    match selected {
        Outcome::Pass(_) => Outcome::Pass(detail),
        Outcome::Mismatch(_) => Outcome::Mismatch(detail),
        Outcome::Unsupported(_) => Outcome::Unsupported(detail),
        Outcome::Ambiguous(_) => Outcome::Ambiguous(detail),
        Outcome::Quota(_) => Outcome::Quota(detail),
        Outcome::Timeout(_) => Outcome::Timeout(detail),
        Outcome::Infrastructure(_) => Outcome::Infrastructure(detail),
    }
}

// The pinned tables use only single quotes and one Unicode escape. Never
// evaluate TypeScript or pass an expected result into a guest program.
fn quoted(source: &str) -> jillclimb_observations::Result<Vec<String>> {
    let mut fields = Vec::new();
    let mut tail = source;
    while let Some((_, rest)) = tail.split_once('\'') {
        let (field, rest) = rest.split_once('\'').ok_or("unterminated fixture string")?;
        let field = field.replace(r"\u00a0", "\u{a0}");
        if field.contains('\\') {
            return Err("unknown fixture string escape".into());
        }
        fields.push(field);
        tail = rest;
    }
    Ok(fields)
}

fn row<const N: usize>(source: &str, line: usize) -> jillclimb_observations::Result<[String; N]> {
    let text = source
        .lines()
        .nth(line - 1)
        .ok_or("truncated notation fixture")?;
    quoted(text)?
        .try_into()
        .map_err(|_| format!("expected {N} strings at {line}").into())
}

fn notation(source: &str) -> jillclimb_observations::Result<Vec<(String, Case)>> {
    let mut cases = Vec::new();
    let mut add = |line: usize,
                   id: &str,
                   arg: &str,
                   required,
                   groups|
     -> jillclimb_observations::Result<()> {
        let [title] = row(source, line)?;
        cases.push((
            format!("notation-composition/{id}"),
            Case {
                title: format!("{line} {}", title.replace("%s", arg)),
                required,
                groups,
            },
        ));
        Ok(())
    };
    for line in 10..=12 {
        let [locale, expected] = row(source, line)?;
        let [kind, value] = row(source, 21)?;
        let [style] = row(source, 22)?;
        let group = Group::new(
            &locale,
            PERCENT,
            vec![
                Check::Text(include_str!("cases/format.js").into(), expected),
                Check::PercentParts(
                    include_str!("cases/parts.raw.js").into(),
                    vec![Part {
                        kind,
                        value,
                        source: None,
                    }],
                ),
                Check::Text(include_str!("cases/style.js").into(), style),
            ],
        );
        add(13, &format!("percent-{locale}"), &locale, 3, vec![group])?;
    }

    let locales = row::<4>(source, 34)?;
    let values = ["0", "-0", "0.5", "-12.34", "NaN", "Infinity", "-Infinity"];
    let names = [
        "zero",
        "neg-zero",
        "half",
        "negative",
        "nan",
        "infinity",
        "neg-infinity",
    ];
    if !source.contains(&format!("it.each([{}])(", values.join(", "))) {
        return Err("changed affix inputs".into());
    }
    for (i, mode) in MODES.iter().enumerate() {
        let [actual] = row(source, 36 + i)?;
        if *mode != actual {
            return Err("changed affix modes".into());
        }
    }
    for (id, value) in names.into_iter().zip(values) {
        let mut groups = Vec::new();
        for locale in &locales {
            for mode in MODES {
                groups.push(Group {
                    setup: format!(
                        include_str!("cases/standard.js.in"),
                        locale = locale,
                        mode = mode,
                        PERCENT = PERCENT
                    ),
                    checks: vec![Check::Affixes {
                        value: value.into(),
                        mode: mode.into(),
                        locale: locale.clone(),
                    }],
                });
            }
        }
        add(26, &format!("affix-{id}"), value, 20, groups)?;
    }

    let currency = format!("{ACCOUNTING},notation:'compact'");
    let [expected] = row(source, 65)?;
    let long = Group::new(
        "en",
        &format!("{currency},compactDisplay:'long'"),
        vec![Check::Text(
            include_str!("cases/negative.raw.js").into(),
            expected,
        )],
    );
    add(57, "accounting-long", "", 1, vec![long])?;

    // Keep the decimal strings exact. With default precision, a carry from
    // 999.5% gives 1.0K% while an exact 1000% gives 1K%.
    for line in 69..=71 {
        let [value, expected] = row(source, line)?;
        let group = Group::new(
            "en",
            PERCENT,
            vec![Check::Text(
                format!(include_str!("cases/string.js.in"), value = value),
                expected,
            )],
        );
        add(72, &format!("round-{value}"), &value, 1, vec![group])?;
    }
    for (i, value) in ["undefined", "false", "'always'"].into_iter().enumerate() {
        let line = source.lines().nth(80 + i).ok_or("missing grouping row")?;
        let (_, expected) = line
            .split_once(&format!("[{value},"))
            .ok_or("changed grouping token")?;
        let [expected]: [String; 1] = quoted(expected)?
            .try_into()
            .map_err(|_| "invalid grouping row")?;
        let group = Group::new(
            "en",
            &format!("notation:'compact',useGrouping:{value}"),
            vec![Check::Text(include_str!("cases/large.js").into(), expected)],
        );
        let arg = value.trim_matches('\'');
        add(84, &format!("group-{arg}"), arg, 1, vec![group])?;
    }

    let range = |line, arguments| -> jillclimb_observations::Result<Check> {
        let [expected] = row(source, line)?;
        Ok(Check::Text(
            format!(include_str!("cases/range.js.in"), arguments = arguments),
            expected,
        ))
    };
    let mut expected = Vec::new();
    for line in [99, 100] {
        let [kind, value, source] = row(source, line)?;
        expected.push(Part {
            kind,
            value,
            source: Some(source),
        });
    }
    let group = Group::new(
        "en",
        PERCENT,
        vec![
            range(95, "12,13")?,
            Check::PercentParts(include_str!("cases/range_parts.raw.js").into(), expected),
            range(102, "12,12")?,
        ],
    );
    add(90, "percent-ranges", "", 3, vec![group])?;
    let percent = Group::new(
        "de",
        PERCENT,
        vec![
            range(110, "-0.03,-0.02")?,
            range(111, "-0.03,0.02")?,
            Check::MinusSources(
                include_str!("cases/negative_zero_range.raw.js").into(),
                row::<2>(source, 117)?.into(),
            ),
        ],
    );
    let accounting = Group::new("en", &currency, vec![range(124, "-2000,-1000")?]);
    add(105, "signed-endpoints", "", 4, vec![percent, accounting])?;
    Ok(cases)
}

fn overlap(subject: &Subject, root: &Path) -> jillclimb_observations::Result<()> {
    let mut report = "case\tformatjs\tobservation\n".to_owned();
    let mut asserted = 0;
    let mut uncalled = 0;
    let mut infrastructure = false;
    for (name, inputs, opts) in [
        ("signDisplay-zh-TW", &DECIMAL_INPUTS[..], ""),
        (
            "signDisplay-currency-zh-TW",
            &DECIMAL_INPUTS[1..7],
            ACCOUNTING,
        ),
    ] {
        let fixture = fs::read_to_string(root.join(format!("{name}.test.ts")))?;
        let (_, table) = fixture
            .split_once("const tests = [")
            .ok_or("missing sign table")?;
        let (table, driver) = table
            .split_once("] as const")
            .ok_or("unterminated sign table")?;
        let fields = quoted(table)?;
        let width = inputs.len() + 1;
        if fields.len() != 4 * width {
            return Err("wrong sign table length".into());
        }
        for (i, row) in fields.chunks_exact(width).enumerate() {
            let mode = &row[0];
            if mode != MODES[i] {
                return Err("wrong sign mode".into());
            }
            let mut checks = Vec::new();
            for ((_, arg), expected) in inputs.iter().zip(&row[1..]) {
                checks.push(Check::Text(
                    format!(include_str!("cases/argument.js.in"), arg = arg),
                    expected.clone(),
                ));
            }
            let options = if opts.is_empty() {
                format!("signDisplay:'{mode}'")
            } else {
                format!("{opts},signDisplay:'{mode}'")
            };
            let group = Group::new("zh-TW", &options, checks);
            let outcomes = group.evaluate(subject);
            if outcomes.len() != inputs.len() {
                return Err("missing overlap comparison".into());
            }
            for ((field, arg), outcome) in inputs.iter().zip(outcomes) {
                let driver_call =
                    driver.contains(&format!("expect(nf.format({arg})).toEqual({field})"));
                let origin = if driver_call {
                    asserted += 1;
                    "asserted"
                } else if *arg == "Infinity" || *arg == "NaN" {
                    uncalled += 1;
                    "table-only"
                } else {
                    return Err("missing sign display assertion".into());
                };
                infrastructure |= matches!(outcome, Outcome::Infrastructure(_));
                report.push_str(&format!("{name}/{mode}/{field}\t{origin}\t{outcome:?}\n"));
            }
        }
    }
    let directory = env::var_os("TEST_UNDECLARED_OUTPUTS_DIR").ok_or("no report directory")?;
    fs::write(PathBuf::from(directory).join("overlap.tsv"), report)?;
    if asserted != 52 || uncalled != 8 || infrastructure {
        return Err("incomplete overlap report".into());
    }
    Ok(())
}

/// Only notation cases count toward the score. The overlapping sign tables
/// must still produce a complete report in both modes.
#[test]
fn profile() -> jillclimb_observations::Result<()> {
    let root = jillclimb_observations::upstream()?.join(ROOT);
    let source = fs::read_to_string(root.join("notation-composition.test.ts"))?;
    let cases = notation(&source)?;
    let n: usize = cases.iter().map(|(_, c)| c.required).sum();
    if n != 163 {
        return Err("incomplete notation inventory".into());
    }
    let subject = Subject::new().map_err(|e| format!("subject setup {e:?}"))?;
    let count = cases.len();
    let cases = cases
        .into_iter()
        .enumerate()
        .map(|(i, (id, case))| (id, (i, case)))
        .collect();
    let mut finished = false;
    let result = jillclimb_observations::run(cases, |(index, case)| {
        finished = index + 1 == count;
        case.evaluate(&subject)
    });
    if finished {
        overlap(&subject, &root)?;
    } else if !jillclimb_observations::is_worker() {
        let directory = env::var_os("TEST_UNDECLARED_OUTPUTS_DIR").ok_or("no report directory")?;
        if !PathBuf::from(directory).join("overlap.tsv").is_file() {
            return Err("missing overlap report".into());
        }
    }
    result
}

/// One wrong, absent or unsupported comparison at any position must keep the
/// entire parent out of the pass count, even if other comparisons agree.
#[test]
fn partial_results_fail_closed() {
    let mut results = vec![Outcome::Pass("first".into())];
    assert!(matches!(
        combined("group", 2, results),
        Outcome::Infrastructure(_)
    ));
    for i in 0..20 {
        results = (0..20).map(|_| Outcome::Pass("ok".into())).collect();
        results[i] = Outcome::Unsupported("missing".into());
        assert!(matches!(
            combined("group", 20, results),
            Outcome::Unsupported(_)
        ));
    }
    let mismatch = compare(&"a b", &"a\u{a0}b");
    assert!(matches!(
        combined("text", 1, vec![mismatch]),
        Outcome::Mismatch(_)
    ));
}

/// Equal placeholders cannot satisfy sign-display relations. Deep comparisons
/// preserve part order, values and the provenance of each range endpoint.
#[test]
fn affix_guards() {
    let mut parts = vec![Part {
        kind: "percentSign".into(),
        value: "%".into(),
        source: None,
    }];
    assert!(!supported_signs(&[], "0", "never"));
    assert!(!supported_signs(&parts, "0", "always"));
    assert!(supported_signs(&parts, "-0", "negative"));
    assert!(!supported_signs(&parts, "-0", "auto"));
    parts.push(Part {
        kind: "minusSign".into(),
        value: "-".into(),
        source: None,
    });
    assert!(supported_signs(&parts, "-0", "auto"));
    assert!(!supported_signs(&parts, "0", "always"));
    assert!(matches!(
        compare(&[&parts[0], &parts[1]], &[&parts[1], &parts[0]]),
        Outcome::Mismatch(_)
    ));
    parts[1].value.clear();
    assert!(!supported_signs(&parts, "-0", "auto"));
    assert!(matches!(
        compare(&["startRange", "endRange"], &["startRange", "startRange"]),
        Outcome::Mismatch(_)
    ));
}

/// A matching key count cannot hide an inherited value or source. Equal
/// affixes with empty, absent or wrong numeric parts earn no credit.
#[test]
fn malformed_guest_parts() {
    let subject = Subject::new().unwrap();
    let run = subject.run(Grants::default(), |session| {
        for (source, range, bad_keys) in [
            (
                include_str!("cases/malformed_guest_parts.raw.js"),
                false,
                r#"["extra","type"]"#,
            ),
            (
                include_str!("cases/malformed_guest_parts_2.raw.js"),
                true,
                r#"["extra","type","value"]"#,
            ),
        ] {
            let result = parts(session, source, include_str!("cases/percent_sign.raw.js"), range);
            let expected = format!("selected[0] keys {bad_keys:?}");
            assert!(
                matches!(result, Err(Outcome::Mismatch(ref message)) if message == &expected),
                "{result:?}"
            );
            assert_eq!(text(session, include_str!("cases/first_value.js")).unwrap(), "%");
            if range {
                assert_eq!(text(session, include_str!("cases/first_source.js")).unwrap(), "endRange");
            }
        }
        session.script(
            include_str!("cases/malformed_guest_parts_3.js"),
        )?;
        for (value, missing) in [
            ("0", "standard missing nonempty integer"),
            ("Infinity", "compact missing nonempty infinity"),
            ("NaN", "compact missing nonempty nan"),
        ] {
            let result = affixes(session, value, "never", "en");
            assert!(
                matches!(result, Err(Outcome::Ambiguous(ref message)) if message.contains(missing)),
                "{result:?}"
            );
        }
        session.script(
            include_str!("cases/malformed_guest_parts_4.js"),
        )?;
        let result = affixes(session, "0", "never", "en");
        assert!(
            matches!(result, Err(Outcome::Ambiguous(ref message)) if message == "compact missing nonempty integer part"),
            "{result:?}"
        );
        Ok(())
    });
    run.result.unwrap();
}

/// The percent parts can match after only one formatter drops the requested
/// region. Neither the standard nor the compact result may conceal fallback.
#[test]
fn check_region_on_both_formatters() {
    let subject = Subject::new().unwrap();
    for (compact, standard) in [("en", "en-US"), ("en-US", "en")] {
        let run = subject.run(Grants::default(), |session| {
            session.script(&format!(
                include_str!("cases/check_region_on_both_formatters.js.in"),
                compact = compact,
                PERCENT = PERCENT,
                standard = standard
            ))?;
            assert_eq!(
                text(
                    session,
                    include_str!("cases/check_region_on_both_formatters.js")
                )
                .unwrap(),
                compact
            );
            assert_eq!(
                text(
                    session,
                    include_str!("cases/check_region_on_both_formatters_2.js")
                )
                .unwrap(),
                standard
            );
            let result = affixes(session, "0", "auto", "en-US");
            assert!(matches!(result, Err(Outcome::Unsupported(_))), "{result:?}");
            Ok(())
        });
        run.result.unwrap();
    }
}
