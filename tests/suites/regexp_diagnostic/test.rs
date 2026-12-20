//! Capture resolution through the public compiler and intrinsic constructors.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_subject::{CompileOptions, Error, Goal, Observed, Subject};

/// The parser reports the literal's start even in unreachable code.
/// Legacy identity escapes and forward references remain valid.
#[test]
fn early_errors() {
    let engine = Subject::new().unwrap();
    for goal in [Goal::Script, Goal::Module] {
        let options = CompileOptions {
            goal,
            strict: false,
        };
        for source in [
            include_str!("cases/early_errors.raw.js"),
            include_str!("cases/early_errors_2.raw.js"),
        ] {
            assert!(matches!(
                engine.compile(source, options),
                Err(Error::Syntax(11))
            ));
        }
    }
    let result = engine.script(include_str!("cases/early_errors_3.js"));
    assert!(matches!(result, Ok(Observed::Boolean(true))), "{result:?}");
}

/// A failed recompile preserves all matcher slots and lastIndex.
/// Both entry points define a redacted own message without invoking guest code.
#[test]
fn intrinsic_error_and_unchanged_matcher() {
    let source = include_str!("cases/intrinsic_error_and_unchanged_matcher.js");
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let engine = Subject::new().unwrap();
            let result = engine.script(source);
            assert!(matches!(result, Ok(Observed::Boolean(true))), "{result:?}");
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Each entry point publishes the parser's cause, not the source pattern.
#[test]
fn constructor_causes() {
    let engine = Subject::new().unwrap();
    let result = engine.script(include_str!("cases/constructor_causes.js"));
    assert!(matches!(result, Ok(Observed::Boolean(true))), "{result:?}");
}
