//! Original mjsunit scripts, followed by an independent assertion-count replay.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;

use jillclimb_observations::{Outcome, Result, run, upstream};
use jillclimb_subject::{Error, Grants, Observed, Subject};

const CONTROLS: &str = include_str!("controls.js");
const AUDIT: &str = include_str!("audit.js");

struct Script {
    source: String,
    assertions: u16,
    prerequisite: Prerequisite,
}

impl Script {
    fn new(name: &str, source: String) -> Result<Self> {
        use Prerequisite::{Dynamic, GeneratorThrow, Language, TypedFrom};

        // Successful root calls in the unchanged fixtures. Expand loops and
        // local helpers, excluding nested calls inside mjsunit assertions.
        let (assertions, prerequisite) = match name {
            "for-of"
            | "set-ctor-from-set-iterator-slow-path"
            | "sloppy-no-duplicate-generators" => (4, Language),
            "for-of-array-iterator-optimization-custom-prototype" => (1, Language),
            "for-of-iterator-protocol-integrity" => (6, Language),
            "generator-destructuring" => (148, Dynamic),
            "generators-objects" => (30, GeneratorThrow), // 5 invalid receivers
            "generators-parsing" => (11, Dynamic),
            "generators-poisoned-properties" => (14, Language),
            "generators-runtime" => (58, Dynamic), // 3 descriptors × 3 checks
            "generators-states" => (30, Language), // 6 closed × 3, plus 12
            "iteration-semantics" => (43, Dynamic), // 6 non-objects × 3, plus 25
            "iteration-syntax" => (18, Dynamic),
            "iterator-close" => (374, Dynamic), // 368 sites, 6 repeated
            "iterator-prototype" => (28, Prerequisite::IteratorPrototype), // 9 constructors
            "map-iterator-11" => (13, Language),
            "regress-for-of-async-property" => (6, Dynamic),
            "regress-yield-expression-scope" => (3, Dynamic),
            "set-iterator-11" => (10, Language),
            "string-iterator" => (44, Language), // 18 manual steps, 11 in for-of
            "typed-array-iterator" => (48, Language), // 12 fixed, 9 × 4
            "typedarray-from-nonfunction-iterator" => (2, TypedFrom),
            _ => return Err(format!("unknown es6 script {name:?}").into()),
        };
        Ok(Self {
            source,
            assertions,
            prerequisite,
        })
    }

    fn observe(&self, subject: &Subject, helper: &str) -> Outcome {
        let grants = Grants {
            eval: matches!(self.prerequisite, Prerequisite::Dynamic),
            ..Grants::default()
        };
        let mut stage = "helper";
        let original = subject.run(grants, |session| {
            session.script(helper)?;
            stage = "fixture";
            session.script(&self.source)
        });
        let mut replay_source = self.source.as_str();
        let control;
        let raw = match original.result {
            Ok(value) => Some(value),
            Err(Error::Throw(None, Observed::Object(_)))
                if stage == "fixture"
                    && matches!(self.prerequisite, Prerequisite::IteratorPrototype) =>
            {
                const OLD: &str =
                    "assertSame(14, Object.getOwnPropertyNames(iteratorPrototype).length)";
                if self.source.matches(OLD).count() != 1 {
                    return Outcome::Mismatch("missing upstream property count".into());
                }
                // Never award credit for this control. Check the exact
                // current names and retain every other original assertion.
                control = self.source.replace(
                    OLD,
                    "assertSame(16, Object.getOwnPropertyNames(iteratorPrototype).length)",
                );
                replay_source = &control;
                None
            }
            Err(error) => return Outcome::from(error).with_detail(stage),
        };

        // Never count completion alone. In a fresh realm check the actual
        // assertions, then forward each call to the same upstream function.
        stage = "replay helper";
        let replay = subject.run(grants, |session| {
            session.script(helper)?;
            stage = "assertion controls";
            let controls = session.script(CONTROLS)?;
            if !matches!(controls, Observed::Boolean(true)) {
                return Ok(Outcome::Ambiguous(format!("{controls:?}")));
            }
            if let Some(source) = self.prerequisite.witness() {
                stage = "positive counterpart";
                let value = session.script(source)?;
                if !matches!(value, Observed::Boolean(true)) {
                    return Ok(Outcome::Unsupported(format!("{value:?}")));
                }
            }
            stage = "replay fixture";
            session.script(AUDIT)?;
            session.script(replay_source)?;
            stage = "assertion count";
            let actual = session.script("mjsunitCount()")?;
            let detail = format!("{actual:?}, expected {}", self.assertions);
            if matches!(actual, Observed::Number(n) if n == f64::from(self.assertions)) {
                Ok(Outcome::Pass(detail))
            } else {
                Ok(Outcome::Ambiguous(detail))
            }
        });
        let outcome = replay.result.unwrap_or_else(Outcome::from);
        match raw {
            Some(raw) => outcome.with_detail(&format!("original normal {raw:?}, {stage}")),
            None if matches!(outcome, Outcome::Pass(_)) => Outcome::Mismatch(format!(
                "Fixture threw. Verified 16 iterator names vs 14, {} assertions.",
                self.assertions
            )),
            None => outcome.with_detail(&format!("original fixture threw, {stage}")),
        }
    }
}

enum Prerequisite {
    Language,
    Dynamic,
    GeneratorThrow,
    IteratorPrototype,
    TypedFrom,
}

impl Prerequisite {
    /// Require working operations where an absent intrinsic could otherwise
    /// produce an expected exception.
    fn witness(&self) -> Option<&'static str> {
        match self {
            Self::Language => None,
            Self::Dynamic => Some("eval('6 * 7') === 42"),
            Self::IteratorPrototype => Some(
                "Object.getOwnPropertyNames(Iterator.prototype).sort().join(',') ===
                 'chunks,constructor,drop,every,filter,find,flatMap,forEach,includes,join,map,reduce,some,take,toArray,windows'",
            ),
            Self::GeneratorThrow => Some(
                "(() => {
                    const g = (function* () {})();
                    try { g.throw(23); } catch (e) { return e === 23; }
                    return false;
                })()",
            ),
            Self::TypedFrom => Some(
                "typeof Uint8Array.from === 'function' &&
                    Uint8Array.from(new Uint8Array([7]))[0] === 7",
            ),
        }
    }
}

/// Use the original extensionless labels. Each script keeps its own directive
/// prologue and lexical scope by executing separately from mjsunit.js.
#[test]
fn profile() -> Result<()> {
    let root = upstream()?.join("test/mjsunit");
    let helper = fs::read_to_string(root.join("mjsunit.js"))?;
    let mut cases = Vec::new();
    for entry in fs::read_dir(root.join("es6"))? {
        let entry = entry?;
        let filename = entry
            .file_name()
            .into_string()
            .map_err(|_| "invalid name")?;
        let name = filename.strip_suffix(".js").ok_or("not a JS fixture")?;
        let script = Script::new(name, fs::read_to_string(entry.path())?)?;
        cases.push((format!("es6/{name}"), script));
    }
    cases.sort_by(|a, b| a.0.cmp(&b.0));
    let subject = Subject::new()?;
    run(cases, |script| script.observe(&subject, &helper))
}

/// A skipped assertion or an untyped assertThrows swallowing a nested false
/// assertion must earn no credit. The original alone returns normally for both.
#[test]
fn skipped_and_swallowed_assertions() -> Result<()> {
    let helper = fs::read_to_string(upstream()?.join("test/mjsunit/mjsunit.js"))?;
    let subject = Subject::new()?;
    let mut script = Script {
        source: "assertArrayEquals([1, 2], [1, 2]);".into(),
        assertions: 1,
        prerequisite: Prerequisite::Language,
    };
    assert!(matches!(
        script.observe(&subject, &helper),
        Outcome::Pass(_)
    ));
    for source in [
        "if (false) assertTrue(true)",
        "assertThrows(() => assertSame(1, 2))",
        "try { assertEquals(1, 2) } catch (_) {} assertTrue(true)",
    ] {
        script.source = source.into();
        assert!(matches!(
            script.observe(&subject, &helper),
            Outcome::Ambiguous(_)
        ));
    }
    Ok(())
}
