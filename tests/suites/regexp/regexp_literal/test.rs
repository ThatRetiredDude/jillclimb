//! Execute compiled regular expression literals through the public API.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::error::Error as _;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileError, CompileOptions, Goal, Policy, Realm, RegExpSyntax, SyntaxCause, Value, compile,
    export_cache, import_cache, parse,
};

/// Parsing and compilation preserve the first rejected literal's byte
/// offset and grammar cause without retaining or displaying guest text.
#[test]
fn literal_syntax_causes() {
    let prefix = "/*🔒*/ /ok/; if (false) ";
    for policy in [Policy::default(), Policy::permissive()] {
        for goal in [Goal::Script, Goal::Module] {
            let options = CompileOptions {
                goal,
                strict: false,
            };
            for (literal, expected) in [
                (r"/]secret/u", RegExpSyntax::AtomCharacter),
                (r"/a|{1}/v", RegExpSyntax::AtomCharacter),
                (r"/x+{/u", RegExpSyntax::AtomCharacter),
                (r"/a{7,3}/", RegExpSyntax::Quantifier),
                (r"/(xy){1,/v", RegExpSyntax::Quantifier),
                (r"/^{/u", RegExpSyntax::Quantifier),
                (r"/\2(.)/u", RegExpSyntax::Backreference),
                (r"/\k<secret>(?<other>x)/", RegExpSyntax::Backreference),
                (r"/{7,3}/", RegExpSyntax::Pattern),
                (r"/^{7,3}/u", RegExpSyntax::Pattern),
                (r"/(?<=a)+/u", RegExpSyntax::Pattern),
                (r"/x/uv", RegExpSyntax::Pattern),
            ] {
                let source = format!("{prefix}{literal}; /(/;");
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
                        format!("JavaScript syntax error at byte {}", prefix.len())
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
    for source in ["let x; let x;", "/[", "/missing"] {
        let issue = run(compile(&Local, source, options, &policy))
            .err()
            .unwrap();
        assert!(matches!(issue, CompileError::Syntax { cause: None, .. }));
        assert!(issue.source().is_none());
    }
    let source = r"/a{/.test('a{') && /\]/v.test(']') && /x\{/u.test('x{')";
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
    let source = String::from(
        r#"
        function make(RegExp) { return /(?<bug>🐛+)/dugy; }
        const first = make(null);
        const second = make(false);
        const m = first.exec("🐛🐛!");
        first !== second && first.lastIndex === 4 && second.lastIndex === 0 &&
          m.groups.bug === "🐛🐛" && m.indices.groups.bug === m.indices[1] &&
          m.indices[0][1] === 4 && second.test("🐛") && second.lastIndex === 2
    "#,
    );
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
        for source in [r"if (false) /(/", r"try { /a/uv; } catch (e) {}", r"/x/gg"] {
            assert!(matches!(
                run(compile(&Local, source, CompileOptions::default(), &policy)),
                Err(CompileError::Syntax { .. })
            ));
        }
    }
}
