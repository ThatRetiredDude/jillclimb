//! Execute compiled regular expression literals through the public API.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileError, CompileOptions, Policy, Realm, Value, compile, export_cache, import_cache,
};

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
