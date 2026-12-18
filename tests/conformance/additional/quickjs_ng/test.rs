//! Each QuickJS-NG file must finish unmodified and drain its jobs. A fresh
//! replay checks the total assertion count and a deliberate failure. The
//! count alone cannot prove that each assertion ran exactly once.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;

use jillclimb_observations::Outcome;
use jillclimb_subject::{Error, ErrorKind, Grants, Observed, Session, Subject};

const HELPER: &str = "function assert(actual, expected, message) {";
const FAILURE: &str = "assertion failed: got |0|, expected |1| (end of replay)";

#[derive(Clone, Copy)]
enum Goal<'a> {
    Script,
    Module {
        helper: &'a str,
        exports: Option<&'a str>,
    },
}

impl Goal<'_> {
    fn execute(self, session: &Session<'_>, source: &str) -> Result<Observed, Error> {
        match self {
            Self::Script => session.script(source),
            Self::Module { helper, exports } => {
                let mut fixtures = vec![("./assert.js", helper)];
                if let Some(exports) = exports {
                    fixtures.push(("./fixture_string_exports.js", exports));
                }
                session.module(source, &fixtures)
            }
        }
    }

    fn observe(self, engine: &Subject, source: &str, checks: u16) -> Outcome {
        let grants = Grants::default();
        let original = engine.run(grants, |session| {
            let value = self.execute(session, source)?;
            session.jobs()?;
            Ok(value)
        });
        let value = match original.result {
            Ok(value) => value,
            Err(error) => return Outcome::from(error).with_detail("original"),
        };

        let replay = engine.run(grants, |session| self.replay(session, source, checks));
        let outcome = match replay.result {
            Ok(outcome) => outcome,
            Err(error) => error.into(),
        };
        outcome.with_detail(&format!("original completed {value:?}, jobs drained"))
    }

    fn replay(self, session: &Session<'_>, source: &str, checks: u16) -> Result<Outcome, Error> {
        // Only this second run changes the source. Keep the entire upstream
        // assert implementation, its arguments, and every caller intact.
        let helper = match self {
            Self::Script => source,
            Self::Module { helper, .. } => helper,
        };
        if helper.matches(HELPER).count() != 1 {
            return Err(Error::Setup("expected exactly one assertion helper".into()));
        }
        let counted = helper.replacen(
            HELPER,
            &format!(include_str!("cases/replay.js.in"), HELPER = HELPER),
            1,
        );
        let (goal, root) = match self {
            Self::Script => (self, counted.as_str()),
            Self::Module { exports, .. } => (
                Goal::Module {
                    helper: &counted,
                    exports,
                },
                source,
            ),
        };
        session.script(include_str!("cases/replay.js"))?;
        let probe = format!(include_str!("cases/replay_2.js.in"), root = root);
        let thrown = match goal.execute(session, &probe) {
            Err(Error::Throw(Some(ErrorKind::Error), Observed::Object(error))) => error,
            Err(other) => return Err(other),
            Ok(value) => {
                return Ok(Outcome::Ambiguous(format!(
                    "missing assertion failure, got {value:?}"
                )));
            }
        };
        let Observed::Object(reader) = session.script(include_str!("cases/message.js"))? else {
            return Ok(Outcome::Ambiguous("missing diagnostic reader".into()));
        };
        let message = session.call_object(&reader, &thrown)?;
        if !matches!(&message, Observed::String(units) if units.iter().copied().eq(FAILURE.encode_utf16()))
        {
            return Ok(Outcome::Ambiguous(format!(
                "unexpected Error diagnostic {message:?}"
            )));
        }
        let count = session.script(include_str!("cases/count.js"))?;
        if !matches!(count, Observed::Number(n) if n == f64::from(checks) + 1.0) {
            return Ok(Outcome::Ambiguous(format!(
                "replay observed {count:?} calls including the final probe, expected {checks} plus one"
            )));
        }
        Ok(Outcome::Pass(format!(
            "{checks} assertions and the expected final Error"
        )))
    }
}

/// Both runs preserve the original script or module goal and its fixtures.
#[test]
fn profile() -> jillclimb_observations::Result<()> {
    let root = jillclimb_observations::upstream()?.join("tests");
    let helper = fs::read_to_string(root.join("assert.js"))?;
    let exports = fs::read_to_string(root.join("fixture_string_exports.js"))?;
    let mut cases = Vec::new();
    for (name, goal, checks) in [
        (
            "test_bigint.js",
            Goal::Module {
                helper: &helper,
                exports: None,
            },
            // 60 comparisons, 6 arithmetic, 11 string conversions (two checks per
            // expected throw), 3 × 1,337 Map iterations, 6 other Map and 19 width checks.
            4113,
        ),
        // 22 direct checks plus two three-iteration loops.
        ("test_closure.js", Goal::Script, 28),
        // 18 iteration and nine exception checks. Success skips the last
        // assertion in test_try_catch1.
        ("test_loop.js", Goal::Script, 27),
        (
            "test_string_exports.js",
            Goal::Module {
                helper: &helper,
                exports: Some(&exports),
            },
            10,
        ),
    ] {
        let source = fs::read_to_string(root.join(name))?;
        cases.push((format!("tests/{name}"), (goal, source, checks)));
    }
    let engine = Subject::new()?;
    jillclimb_observations::run(cases, |(goal, source, checks)| {
        goal.observe(&engine, &source, checks)
    })
}

/// Skipping a check, missing the final error, throwing the wrong error or
/// failing an original assertion must never earn a pass.
#[test]
fn script_controls() -> jillclimb_observations::Result<()> {
    let engine = Subject::new()?;
    let upstream =
        fs::read_to_string(jillclimb_observations::upstream()?.join("tests/test_loop.js"))?;
    let (helper, _) = upstream
        .split_once("/*---")
        .ok_or("missing script helper")?;
    let goal = Goal::Script;
    let source = format!(include_str!("cases/script_controls.js.in"), helper = helper);
    let outcome = goal.observe(&engine, &source, 1);
    assert!(matches!(outcome, Outcome::Pass(_)), "{outcome:?}");
    let failed = goal.observe(
        &engine,
        &format!(
            include_str!("cases/script_controls_2.js.in"),
            helper = helper
        ),
        1,
    );
    assert!(matches!(failed, Outcome::Mismatch(_)), "{failed:?}");
    let skipped = goal.observe(
        &engine,
        &format!(
            include_str!("cases/script_controls_3.js.in"),
            helper = helper
        ),
        1,
    );
    assert!(matches!(skipped, Outcome::Ambiguous(_)), "{skipped:?}");
    let wrong = format!(
        include_str!("cases/script_controls_4.js.in"),
        HELPER = HELPER,
        FAILURE = FAILURE
    );
    let wrong = goal.observe(&engine, &wrong, 1);
    assert!(matches!(wrong, Outcome::Mismatch(_)), "{wrong:?}");
    for body in ["", include_str!("cases/script_controls.js")] {
        let outcome = goal.observe(
            &engine,
            &format!(
                include_str!("cases/script_controls_5.js.in"),
                HELPER = HELPER,
                body = body
            ),
            1,
        );
        assert!(matches!(outcome, Outcome::Ambiguous(_)), "{outcome:?}");
    }
    Ok(())
}

/// Real module assertions and expected exceptions require exact fixture
/// linking. The same source cannot pass as a script or with a missing import.
#[test]
fn module_controls() -> jillclimb_observations::Result<()> {
    let engine = Subject::new()?;
    let helper = fs::read_to_string(jillclimb_observations::upstream()?.join("tests/assert.js"))?;
    let goal = Goal::Module {
        helper: &helper,
        exports: None,
    };
    let source = include_str!("cases/module_controls.js");
    let outcome = goal.observe(&engine, source, 2);
    assert!(matches!(outcome, Outcome::Pass(_)), "{outcome:?}");
    let wrong = goal.observe(
        &engine,
        &source.replace("new SyntaxError", "new TypeError"),
        2,
    );
    assert!(matches!(wrong, Outcome::Mismatch(_)), "{wrong:?}");
    let missing = goal.observe(&engine, &source.replace("./assert.js", "./missing.js"), 2);
    assert!(matches!(missing, Outcome::Unsupported(_)), "{missing:?}");
    let script = Goal::Script.observe(&engine, source, 2);
    assert!(matches!(script, Outcome::Mismatch(_)), "{script:?}");
    Ok(())
}
