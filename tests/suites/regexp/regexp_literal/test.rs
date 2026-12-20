//! Execute compiled regular expression literals through the public API.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::error::Error as _;

use jillclimb::{
    CompileError, CompileOptions, Goal, Policy, Realm, RegExpSyntax, SyntaxCause, Value, compile,
    export_cache, import_cache, parse,
};
use jillclimb_host::{Local, run};

/// Parsing and compilation preserve the first rejected literal's byte
/// offset and grammar cause without retaining or displaying guest text.
#[test]
fn literal_syntax_causes() {
    let prefix = include_str!("cases/literal_syntax_causes.raw.js");
    for policy in [Policy::default(), Policy::permissive()] {
        for goal in [Goal::Script, Goal::Module] {
            let options = CompileOptions {
                goal,
                strict: false,
            };
            for (literal, expected) in [
                (
                    include_str!("cases/literal_syntax_causes_2.raw.js"),
                    RegExpSyntax::AtomCharacter,
                ),
                (
                    include_str!("cases/literal_syntax_causes_3.raw.js"),
                    RegExpSyntax::AtomCharacter,
                ),
                (
                    include_str!("cases/literal_syntax_causes_4.raw.js"),
                    RegExpSyntax::AtomCharacter,
                ),
                (
                    include_str!("cases/literal_syntax_causes_5.raw.js"),
                    RegExpSyntax::Quantifier,
                ),
                (
                    include_str!("cases/literal_syntax_causes_6.raw.js"),
                    RegExpSyntax::Quantifier,
                ),
                (
                    include_str!("cases/literal_syntax_causes_7.raw.js"),
                    RegExpSyntax::Quantifier,
                ),
                (
                    include_str!("cases/literal_syntax_causes_8.raw.js"),
                    RegExpSyntax::Backreference,
                ),
                (
                    include_str!("cases/literal_syntax_causes_9.raw.js"),
                    RegExpSyntax::Backreference,
                ),
                (
                    include_str!("cases/literal_syntax_causes_10.raw.js"),
                    RegExpSyntax::Pattern,
                ),
                (
                    include_str!("cases/literal_syntax_causes_11.raw.js"),
                    RegExpSyntax::Pattern,
                ),
                (
                    include_str!("cases/literal_syntax_causes_12.raw.js"),
                    RegExpSyntax::Pattern,
                ),
                (
                    include_str!("cases/literal_syntax_causes_13.raw.js"),
                    RegExpSyntax::Flags,
                ),
            ] {
                let source = format!(
                    include_str!("cases/literal_syntax_causes.js.in"),
                    prefix = prefix,
                    literal = literal
                );
                let parsed = run(parse(&Local, &source, options, &policy)).err().unwrap();
                let compiled = run(compile(&Local, &source, options, &policy))
                    .err()
                    .unwrap();
                for error in [parsed, compiled] {
                    assert!(
                        matches!(error, CompileError::Syntax { offset, cause: Some(SyntaxCause::RegExp(cause)) }
                            if offset == prefix.len() && cause == expected),
                        "{source}: {error:?}"
                    );
                    let cause = error.source().unwrap();
                    assert_eq!(cause.downcast_ref::<RegExpSyntax>(), Some(&expected));
                    assert!(!cause.to_string().contains("secret"));
                    assert_eq!(
                        error.to_string(),
                        format!(
                            "JavaScript syntax error at byte {}: {expected}",
                            prefix.len()
                        )
                    );
                }
            }
        }
    }
}

/// Lexical failures have no pattern cause. Legacy and escaped Unicode
/// braces still denote characters when their grammar permits it.
#[test]
fn outside_pattern_errors() {
    let policy = Policy::default();
    let options = CompileOptions::default();
    for source in [
        include_str!("cases/outside_pattern_errors.raw.js"),
        include_str!("cases/outside_pattern_errors_2.raw.js"),
        include_str!("cases/outside_pattern_errors_3.raw.js"),
    ] {
        let issue = run(compile(&Local, source, options, &policy))
            .err()
            .unwrap();
        assert!(matches!(issue, CompileError::Syntax { cause: None, .. }));
        assert!(issue.source().is_none());
    }
    let source = include_str!("cases/outside_pattern_errors_4.js");
    let program = run(compile(&Local, source, options, &policy)).unwrap();
    assert_eq!(
        run(Realm::new(&Local, &policy).execute(&program)).unwrap(),
        Value::Boolean(true)
    );
}

/// Both compiled and cached literals create fresh intrinsic matchers even
/// if the guest shadows the constructor. Indices count UTF-16 code units.
#[test]
fn literals_in_isolated_realms() {
    let policy = Policy::default();
    let source = String::from(include_str!("cases/literals_in_isolated_realms.js"));
    let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
    drop(source);
    let cached = run(import_cache(
        &Local,
        program.source().unwrap(),
        CompileOptions::default(),
        &policy,
        &mut export_cache(&program),
    ))
    .unwrap();
    for policy in [policy, Policy::permissive()] {
        for executable in [&program, &cached] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(realm.execute(executable)).unwrap(),
                Value::Boolean(true)
            );
        }
    }
}

/// Initial syntax checks are mandatory even in unreachable code and under
/// a permissive policy. No guest catch block can turn those failures into values.
#[test]
fn invalid_literals_are_early_errors() {
    for policy in [Policy::default(), Policy::permissive()] {
        for source in [
            include_str!("cases/invalid_literals_are_early_errors.raw.js"),
            include_str!("cases/invalid_literals_are_early_errors_2.raw.js"),
            include_str!("cases/invalid_literals_are_early_errors_3.raw.js"),
        ] {
            assert!(matches!(
                run(compile(&Local, source, CompileOptions::default(), &policy)),
                Err(CompileError::Syntax { .. })
            ));
        }
    }
}
