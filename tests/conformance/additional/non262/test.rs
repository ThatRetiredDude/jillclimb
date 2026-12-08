//! Unicode-mode regular expressions from the `SpiderMonkey` shell. Run unmodified scripts
//! with a narrow implementation of the shell assertions they call.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;

use jillclimb_observations::{Outcome, Result, text};
use jillclimb_subject::{Grants, Observed, Subject};

// Each fresh realm gets the same finite fuel ceiling. The unmodified
// Unicode 17 script constructs 5,988 regular expressions. No case retries.
const FUEL: usize = 50_000_000;

// shell.js uses SameValue on the array length and each indexed element.
// Match metadata outside the indexed elements is deliberately irrelevant.
// The only reportCompare calls here are completion sentinels. Refuse any
// other signature instead of approximating the legacy numeric tolerance.
const SHELL: &str = r#"
var reported = false;
function assertEq(actual, expected) {
    assert(!reported && Object.is(actual, expected));
}
function assertEqArray(actual, expected) {
    var n = actual.length;
    assertEq(n, expected.length);
    for (var i = 0; i < n; i++) assertEq(actual[i], expected[i]);
}
function reportCompare(expected, actual, description) {
    assert(!reported && Object.is(expected, actual) &&
           ((expected === true && description === undefined) ||
            (Object.is(expected, 0) && description === "ok")));
    reported = true;
    print(" PASSED! " + (description === undefined ? "" : description));
}
"#;

const FINISH: &str = " PASSED! \n";
const SCRIPTS: [(&str, Checks); 4] = [
    (
        "RegExp/character-escape-class-s-mongolian-vowel-separator.js",
        Checks {
            assertions: 12,
            output: FINISH,
            skip_if: None,
            dispute: None,
        },
    ),
    (
        "RegExp/regress-2018582.js",
        Checks {
            assertions: 8,
            output: " PASSED! ok\n",
            skip_if: Some("!this.hasOwnProperty(\"Intl\")"),
            dispute: None,
        },
    ),
    (
        "RegExp/unicode-ignoreCase.js",
        Checks {
            // Unicode 17 adds 56 rows to the 2,938 already exported to
            // Test262. Require the entire script for one verdict. Each
            // row checks two arrays, each with a length and one element.
            assertions: 2994 * 2 * 2,
            output: "1135377: Implement RegExp unicode flag -- ignoreCase flag.\n PASSED! \n",
            skip_if: Some("!this.hasOwnProperty('Intl')"),
            dispute: None,
        },
    ),
    (
        "RegExp/unicode-index.js",
        Checks {
            assertions: 3,
            output: "1135377: Implement RegExp unicode flag -- Pattern match should start from \
                lead surrogate when lastIndex points corresponding trail surrogate.\n PASSED! \n",
            skip_if: None,
            // RegExpBuiltinExec maps both code units to the same character
            // for matching. It converts the end back to a code unit index
            // but reports the original start. The upstream expects the
            // complete pair at index 0, as observed by the pinned engines.
            // https://tc39.es/ecma262/#sec-regexpbuiltinexec
            // https://github.com/tc39/ecma262/issues/128
            dispute: Some("tc39/ecma262#128, start index inside a surrogate pair"),
        },
    ),
];

#[derive(Clone, Copy)]
struct Checks {
    assertions: usize,
    output: &'static str,
    skip_if: Option<&'static str>,
    dispute: Option<&'static str>,
}

impl Checks {
    fn run(&self, subject: &Subject, source: &str) -> Outcome {
        let grants = Grants {
            print: true,
            ..Grants::default()
        };
        let run = subject.run(grants, |session| {
            if let Some(condition) = self.skip_if {
                match session.script(condition)? {
                    Observed::Boolean(false) => {}
                    Observed::Boolean(true) => return Ok(Completion::Skipped(condition)),
                    value => return Ok(Completion::InvalidCondition(value)),
                }
            }
            session.install_assert()?;
            session.script(SHELL)?;
            session.script(source)?;
            Ok(Completion::Reported(session.script("reported")?))
        });
        let detail = format!(
            "assertions including report {}/{}, output {}",
            run.assertions,
            self.assertions + 1,
            text(&run.output)
        );
        match run.result {
            Err(error) => Outcome::from(error).with_detail(&detail),
            Ok(Completion::Skipped(condition)) => {
                Outcome::Unsupported(format!("skip-if({condition}) was true, {detail}"))
            }
            Ok(Completion::InvalidCondition(value)) => {
                Outcome::Mismatch(format!("non-boolean skip-if result {value:?}, {detail}"))
            }
            Ok(Completion::Reported(value)) => {
                if !matches!(value, Observed::Boolean(true))
                    || run.assertions != self.assertions + 1
                    || !self.output.encode_utf16().eq(run.output)
                {
                    Outcome::Mismatch(format!("reported {value:?}, {detail}"))
                } else if let Some(dispute) = self.dispute {
                    Outcome::Ambiguous(format!("upstream match, {dispute}, {detail}"))
                } else {
                    Outcome::Pass(detail)
                }
            }
        }
    }
}

enum Completion {
    Skipped(&'static str),
    InvalidCondition(Observed),
    Reported(Observed),
}

/// Each file runs as a sloppy script with only print and the counted assertion
/// service. A satisfied skip condition never earns credit.
#[test]
fn profile() -> Result<()> {
    let root = jillclimb_observations::upstream()?.join("js/src/tests/non262");
    let mut cases = Vec::new();
    for (name, checks) in SCRIPTS {
        let source = fs::read_to_string(root.join(name))?;
        cases.push((name.to_owned(), (source, checks)));
    }
    let subject = Subject::with_fuel(FUEL)?;
    jillclimb_observations::run(cases, |(source, checks)| checks.run(&subject, &source))
}

/// Verify `SameValue`, ordered array elements, exact output and terminal
/// reporting. Neither a skipped assertion nor a matching print is enough.
#[test]
fn shell_controls() -> Result<()> {
    let subject = Subject::with_fuel(FUEL)?;
    let checks = Checks {
        assertions: 2,
        output: FINISH,
        skip_if: None,
        dispute: None,
    };
    let good = "var a = [NaN]; a.index = 42; assertEqArray(a, [NaN]); reportCompare(true, true)";
    assert!(matches!(checks.run(&subject, good), Outcome::Pass(_)));
    for source in [
        "assertEqArray([0], [-0]); reportCompare(true, true)",
        "assertEqArray([1], ['1']); reportCompare(true, true)",
        "assertEqArray([], [1]); reportCompare(true, true)",
        "assertEqArray([0], [0]); reportCompare(false, false)",
        "assertEqArray([0], [0]); reportCompare(0, 0, 'ok')",
        "if (false) assertEqArray([0], [0]); reportCompare(true, true)",
        "assertEqArray([0], [0]); assertEq(1, 1); print(' PASSED! ')",
        "assertEqArray([0], [0]); reportCompare(true, true); print('extra')",
        "assertEqArray([0], [0]); reportCompare(true, true); throw 1",
    ] {
        assert!(
            matches!(checks.run(&subject, source), Outcome::Mismatch(_)),
            "{source}"
        );
    }
    let skipped = Checks {
        skip_if: Some("true"),
        ..checks
    };
    assert!(matches!(
        skipped.run(&subject, good),
        Outcome::Unsupported(_)
    ));
    let disputed = Checks {
        dispute: Some("disputed"),
        ..checks
    };
    assert!(matches!(
        disputed.run(&subject, good),
        Outcome::Ambiguous(_)
    ));
    Ok(())
}
