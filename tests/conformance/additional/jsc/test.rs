//! `WebKit`'s stress runner, projected to one no-JIT Script run per file.
//! Keep embedded diagnostics, strictness and iteration counts unchanged.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;

use jillclimb_observations::{Outcome, Result, Sha256, run, text, upstream};
use jillclimb_subject::{Grants, Observed, Subject};

const MANIFEST: &str = "8bc7f0e5f1193d79ccf1b41dc29960cca5fe4fae02f3efe10014f06318e831cf";

// Tools/Scripts/run-jsc-stress-tests, NoJIT. At the pinned revision
// Source/JavaScriptCore/jsc.cpp:651-663 installs this non-enumerable
// property. Options.cpp disables baseline JIT; OptionsList.h sets the
// warmup threshold to 500, so the optional clamp does not lower 100.
const LOOPS: &str = r#"
Object.defineProperty(globalThis, "testLoopCount",
    {value: 100, writable: true, configurable: true});
testLoopCount === 100
"#;

struct Script {
    source: String,
    grants: Grants,
    progress: Option<&'static str>,
    witness: Option<String>,
}

impl Script {
    fn new(name: &str, source: String) -> Self {
        let eval = match name {
            "destructuring-array-class-static.js"
            | "destructuring-assignment-require-object-coercible-params.js"
            | "destructuring-assignment-syntax.js"
            | "destructuring-for-in-of.js"
            | "destructuring-object-class-static.js" => Some("eval('6 * 7') === 42"),
            "destructuring-pattern-deep-recursion.js" => Some("(0, eval)('6 * 7') === 42"),
            "for-statement-head-destructuring-declaration-requires-initializer.js" => {
                Some("new Function('for (let [x] = [42]; ; ) return x')() === 42")
            }
            _ => None,
        };
        let print = match name {
            "regexp-backreference-backtrack-interpreter.js" => {
                Some(r"testNumber === 3 && /(b)\1/.exec('bb')[1] === 'b'")
            }
            "regexp-backreference-dangling-surrogate.js" => Some("testNumber === 7"),
            "regexp-lookbehind-greedy-backreference.js" => Some("errors === 0"),
            _ => None,
        };
        let progress = match name {
            n if n.starts_with("destructuring-evaluation-order-") => {
                Some("log.length > 0 && log.length === logExpected.length")
            }
            "regexp-noncapturing-group-backreference-count.js" => {
                Some(r"new RegExp('(?i:a)', 'u').test('A') && new RegExp('(?i:a)', 'v').test('A')")
            }
            // Upstream checks survival, without asserting a specific match.
            "yarr-jit-backreference-partially-captured-subpattern.js" => Some(
                r"r instanceof RegExp && 'cc'.match(/(c)\1/)[1] === 'c'
                    && 'cc'.replace(/(c)\1/, '$1') === 'c' && /(c)\1/.exec('cc')[1] === 'c'",
            ),
            _ => eval.or(print),
        };
        let witness = if name == "destructuring-class-in-constructor-exception.js" {
            // The original catches *every* exception. In a separate replay,
            // check that object rest finished and array rest threw TypeError.
            let marked = source
                .replacen("let [...", "__phase = 1; let [...", 1)
                .replacen(
                    "catch {",
                    "catch (__e) { if (__phase === 1 && __e instanceof TypeError) __phase = 2;",
                    1,
                );
            Some(format!(
                "let [...__items] = [9]; let __phase = 0;\n{marked}\n__phase === 2 && __items[0] === 9"
            ))
        } else {
            None
        };
        Self {
            source,
            grants: Grants {
                eval: eval.is_some(),
                print: print.is_some(),
            },
            progress,
            witness,
        }
    }

    fn observe(&self, subject: &Subject) -> Outcome {
        let run = subject.run(self.grants, |session| {
            if self.source.contains("testLoopCount") {
                let installed = session.script(LOOPS)?;
                if !matches!(installed, Observed::Boolean(true)) {
                    return Ok(Outcome::Unsupported(format!(
                        "testLoopCount: {installed:?}"
                    )));
                }
            }
            let result = session.script(&self.source)?;
            let detail = format!("Script completed: {result:?}");
            let check = if let Some(expr) = self.progress {
                session.script(expr)
            } else if let Some(witness) = &self.witness {
                subject.script(witness)
            } else {
                return Ok(Outcome::Pass(detail));
            };
            Ok(match check {
                Ok(Observed::Boolean(true)) => Outcome::Pass(format!("{detail}, progress=true")),
                Ok(value) => Outcome::Ambiguous(format!("{detail}, progress={value:?}")),
                Err(error) => {
                    Outcome::from(error).with_detail(&format!("{detail}, progress failed"))
                }
            })
        });
        let outcome = run.result.unwrap_or_else(Outcome::from);
        if run.output.is_empty() {
            return outcome;
        }
        // Some stress tests only print failures. Even a single blank line
        // disqualifies a normal completion. Preserve terminal errors too.
        let outcome = if let Outcome::Pass(detail) = outcome {
            Outcome::Mismatch(detail)
        } else {
            outcome
        };
        outcome.with_detail(&format!("print: {}", text(&run.output)))
    }
}

fn digest(bytes: &[u8]) -> String {
    let mut hash = Sha256::default();
    hash.update(bytes);
    hash.finish()
}

/// Run every pinned language script in its own realm, without JSC hooks.
#[test]
fn stress() -> Result<()> {
    let root = upstream()?;
    let manifest = fs::read_to_string(root.join("manifest.tsv"))?;
    assert_eq!(digest(manifest.as_bytes()), MANIFEST);
    let mut cases = Vec::new();
    for row in manifest.lines() {
        let (path, sha) = row.split_once('\t').ok_or("malformed JSC manifest")?;
        let bytes = fs::read(root.join(path))?;
        assert_eq!(digest(&bytes), sha, "{path}");
        if let Some(name) = path.strip_prefix("JSTests/stress/") {
            let script = Script::new(name, String::from_utf8(bytes)?);
            cases.push((path.to_owned(), script));
        }
    }
    // This shell reports a catchable range error for deeply nested eval.
    // Apply the same admission limit to every script in the profile.
    let subject = Subject::with_compilation_depth(8192)?;
    run(cases, |script| script.observe(&subject))
}

/// An uncaught assertion, wrong diagnostic or print cannot pass by completion.
#[test]
fn exceptions_and_diagnostics() -> Result<()> {
    let subject = Subject::new()?;
    let check = |source: &str| {
        let mut script = Script::new("", source.to_owned());
        script.grants.print = true;
        script.observe(&subject)
    };
    assert!(matches!(check("if (false) print()"), Outcome::Pass(_)));
    for source in [
        "if (true) throw new Error('failed')",
        "try { throw 'wrong' } catch (e) { if (e !== 'right') throw e }",
        "print()",
        "try { print('bad'); throw 0 } catch (e) {}",
    ] {
        let result = check(source);
        assert!(matches!(result, Outcome::Mismatch(_)), "{result:?}");
    }
    Ok(())
}

/// A skipped loop or check must be distinguishable from successful execution.
#[test]
fn progress() -> Result<()> {
    let subject = Subject::new()?;
    let check = |source: &str| {
        let mut script = Script::new("", source.to_owned());
        script.progress = Some("completed === 100");
        script.observe(&subject)
    };
    let loop_body = "var completed = 0; while (completed < testLoopCount) completed++";
    assert!(matches!(check(loop_body), Outcome::Pass(_)));
    assert!(matches!(check("var completed = 0"), Outcome::Ambiguous(_)));
    Ok(())
}
