//! `ForInOfStatement` lookahead and assignment evaluation order.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileError, CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

const LOOP: &str = include_str!("cases/loop.js.in");

/// The `async of` lookahead inspects the first tokens of the target.
/// Evaluate the iterable once, then each receiver, setter and loop body.
#[test]
fn property_named_async_preserves_order() {
    let policy = Policy::default();
    for target in [
        include_str!("cases/property_named_async_preserves_order.raw.js"),
        include_str!("cases/property_named_async_preserves_order_2.raw.js"),
        include_str!("cases/property_named_async_preserves_order_3.raw.js"),
    ] {
        let source = LOOP.replace("TARGET", target);
        let code = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&code)).unwrap(),
            Value::Number(1_243_253.0),
            "{target}"
        );
    }
}

/// A bare async identifier followed by of and a chain that cannot be
/// assigned to are early syntax errors, even inside an uncalled function.
#[test]
fn invalid_targets_are_early_errors() {
    let policy = Policy::default();
    for source in [
        include_str!("cases/invalid_targets_are_early_errors.raw.js"),
        include_str!("cases/invalid_targets_are_early_errors_2.raw.js"),
    ] {
        assert!(
            matches!(
                run(compile(&Local, source, CompileOptions::default(), &policy)),
                Err(CompileError::Syntax { .. })
            ),
            "{source}"
        );
    }
}

/// Line terminators and comments do not split the initial async-of token
/// pair. Parentheses around the identifier change the first token.
#[test]
fn lookahead_across_line_terminators() {
    let policy = Policy::default();
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        for separator in ["\n", "\r", "\u{2028}", "\u{2029}", "/*\n*/", "//\r\n"] {
            let bare = format!(
                include_str!("cases/lookahead_across_line_terminators.js.in"),
                separator = separator
            );
            assert!(
                matches!(
                    run(compile(&Local, &bare, options, &policy)),
                    Err(CompileError::Syntax { .. })
                ),
                "{bare:?}"
            );
            let grouped = bare.replace("for (async", "for ((async)");
            let code = run(compile(&Local, &grouped, options, &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(realm.execute(&code)).unwrap(),
                Value::Number(5.0),
                "{grouped:?}"
            );
        }
    }
}
