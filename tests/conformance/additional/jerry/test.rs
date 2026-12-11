//! Independent `JerryScript` `RegExp` scripts. The upstream desktop runner drains
//! jobs and invokes `__checkAsync` only when defined. None of these scripts
//! defines it. Its native `assert` accepts exactly one boolean true.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;

use jillclimb_observations::Outcome;
use jillclimb_subject::{Error, Grants, Observed, Subject};

// Count calls on the upstream success paths, excluding assert(false).
// The descriptor loop makes 7 x 4 calls. The web compatibility helper checks
// 33 null results and 52 singletons (3 calls each), with 8 error checks.
const SCRIPTS: [(&str, usize, Check); 20] = [
    ("accessors-descriptors", 28, Check::Plain),
    ("alternatives", 16, Check::Plain),
    ("assertions", 56, Check::Plain),
    ("backreference", 7, Check::Plain),
    ("backtrack", 81, Check::Plain),
    ("capture-groups", 74, Check::Plain),
    ("character-class", 39, Check::Plain),
    ("construct", 74, Check::Plain),
    ("flags", 25, Check::Eval),
    ("lastindex", 30, Check::Plain),
    ("literal", 7, Check::Eval),
    ("new-target", 3, Check::Plain),
    ("non-capture-groups", 62, Check::Plain),
    ("prototype-match", 12, Check::Match),
    ("prototype-source", 17, Check::Source),
    ("prototype-split", 2, Check::Plain),
    ("prototype-test", 1, Check::Plain),
    ("simple-atom-and-iterations", 41, Check::Plain),
    ("unicode", 137, Check::Unicode),
    ("web-compatibility", 197, Check::Eval),
];

#[derive(Clone, Copy)]
enum Check {
    Plain,
    Eval,
    Match,
    Source,
    Unicode,
}

impl Check {
    fn grants(self) -> Grants {
        Grants {
            eval: matches!(self, Self::Eval),
            ..Grants::default()
        }
    }

    // A missing or broken intrinsic can make a negative assertion pass.
    // Check its positive counterpart separately from the unmodified script.
    fn probe(self) -> Option<&'static str> {
        match self {
            Self::Plain => None,
            Self::Eval => Some("eval('/x/').exec('x')[0] === 'x'"),
            // ECMA-262 22.2.6.8 reads flags. The old test expects global
            // alone to select iteration. Keep that conflict in the inventory.
            Self::Match => Some(
                "var calls = 0, result = {0: 1};
                 var r = {global: true, exec() { return ++calls === 1 ? result : null; }};
                 RegExp.prototype[Symbol.match].call(r, '') === result && calls === 1",
            ),
            Self::Source => Some(
                "var d = Object.getOwnPropertyDescriptor(RegExp.prototype, 'source');
                 d !== undefined && typeof d.get === 'function' &&
                     typeof d.get.call === 'function' && d.get.call(/x/) === 'x'",
            ),
            Self::Unicode => Some("new RegExp('x', 'u').exec('x')[0] === 'x'"),
        }
    }
}

fn evaluate(subject: &Subject, source: &str, expected: usize, check: Check) -> Outcome {
    let run = subject.run(check.grants(), |session| {
        session.install_assert()?;
        let result = session.script(source)?;
        session.jobs()?;
        Ok(result)
    });
    let count = format!("assertions={}/{expected}", run.assertions);
    let result = match run.result {
        Ok(result) => result,
        Err(Error::Assertion)
            if matches!(check, Check::Match) && run.assertions == 9 && expected == 12 =>
        {
            // Keep the original failure. The replay checks the last three
            // assertions against the result of the current flags algorithm.
            const BEFORE: &str = "assert(result.length === 1);\nassert(typeof result[0] === \"string\");\nassert(result[0] === \"3.14\");";
            const AFTER: &str = "assert(result.length === undefined);\nassert(typeof result[0] === \"number\");\nassert(result[0] === 3.14);";
            if source.matches(BEFORE).count() != 1 {
                return Outcome::Mismatch(count);
            }
            let control = subject.run(check.grants(), |session| {
                session.install_assert()?;
                session.script(&source.replace(BEFORE, AFTER))?;
                session.script(
                    check
                        .probe()
                        .ok_or_else(|| Error::Setup("missing match probe".into()))?,
                )
            });
            return match control.result {
                Ok(Observed::Boolean(true)) if control.assertions == expected => {
                    Outcome::Mismatch(format!(
                        "Assertion {count}. Verified original exec result, numeric 3.14 and no length."
                    ))
                }
                Ok(value) => Outcome::Mismatch(format!(
                    "{count}, replay {value:?}, checks={}",
                    control.assertions
                )),
                Err(error) => Outcome::from(error).with_detail(&count),
            };
        }
        Err(error) => return Outcome::from(error).with_detail(&count),
    };
    let detail = format!("normal {result:?} {count}");
    if run.assertions != expected || expected == 0 {
        return Outcome::Ambiguous(detail);
    }
    if let Some(probe) = check.probe() {
        let positive = subject.run(check.grants(), |session| session.script(probe));
        match positive.result {
            Ok(Observed::Boolean(true)) => {}
            Ok(value) => return Outcome::Unsupported(format!("{detail} prerequisite={value:?}")),
            Err(error) => {
                return Outcome::from(error).with_detail(&format!("{detail} prerequisite"));
            }
        }
    }
    Outcome::Pass(detail)
}

/// Every independent pinned file runs as an unmodified script in a fresh realm.
#[test]
fn jerry() -> jillclimb_observations::Result<()> {
    let root = jillclimb_observations::upstream()?;
    let manifest = fs::read_to_string(root.join("manifest.tsv"))?;
    let mut paths = manifest
        .lines()
        .map(|line| line.split_once('\t').map(|(path, _)| path));
    assert_eq!(paths.next(), Some(Some("LICENSE")));
    let mut cases = Vec::new();
    for (name, expected, check) in SCRIPTS {
        let path = format!("tests/jerry/regexp-{name}.js");
        assert_eq!(paths.next(), Some(Some(path.as_str())));
        let source = fs::read_to_string(root.join(&path))?;
        cases.push((path, (source, expected, check)));
    }
    assert_eq!(paths.next(), None);
    let subject = Subject::new()?;
    jillclimb_observations::run(cases, |(source, expected, check)| {
        evaluate(&subject, &source, expected, check)
    })
}

/// Skipped, extra or swallowed assertions and throws after success earn no credit.
#[test]
fn assertion_accounting() -> jillclimb_observations::Result<()> {
    let subject = Subject::new()?;
    let run = |source: &str| evaluate(&subject, source, 1, Check::Plain);
    assert!(matches!(
        run("if (assert(true) !== true) throw 1"),
        Outcome::Pass(_)
    ));
    for source in ["if (false) assert(true)", "assert(true); assert(true)"] {
        assert!(matches!(run(source), Outcome::Ambiguous(_)), "{source}");
    }
    for source in [
        "try { assert(false); } catch (_) {} assert(true)",
        "assert(1)",
        "assert()",
        "assert(true, true)",
        "assert(true); throw 1",
    ] {
        assert!(matches!(run(source), Outcome::Mismatch(_)), "{source}");
    }
    Ok(())
}
