//! Pinned upstream scripts that expect catchable host limits.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::{env, fs};

use jillclimb::{CompileOptions, HostBinding, Policy, Realm, Value, compile};
use jillclimb_host::run;
use jillclimb_limited_host::{GC, Limited};

fn source(name: &str) -> String {
    fs::read_to_string(env::var_os(name).unwrap()).unwrap()
}

fn execute(realm: &Realm<'_, Limited>, source: &str) -> Value {
    let code = run(compile(
        &Limited,
        source,
        CompileOptions::default(),
        &Policy::permissive(),
    ))
    .unwrap();
    run(realm.execute(&code)).unwrap()
}

fn transcript(realm: &Realm<'_, Limited>, source: &str) -> String {
    execute(
        realm,
        r#"let output = ""; function print(value) { output += value + "\n"; }"#,
    );
    execute(realm, source);
    let Value::String(id) = execute(realm, "output") else {
        panic!("missing print transcript")
    };
    realm.with_string(id, String::from_utf16).unwrap().unwrap()
}

/// Recursive calls and generators unwind. The catch block can collect garbage.
#[test]
fn test262_recursion() {
    let realm = Realm::new(&Limited, &Policy::permissive());
    run(realm.install(
        None,
        "gc",
        HostBinding::Function {
            arity: 0,
            service: GC,
        },
    ))
    .unwrap();
    execute(
        &realm,
        "let collected = false; const $262 = { gc() { gc(); collected = true; } };",
    );
    execute(&realm, &source("RECURSION"));
    assert_eq!(
        execute(
            &realm,
            "collected && typeof r === 'object' && r.length === 0"
        ),
        Value::Boolean(true)
    );
}

/// Deep destructuring fails at the host's grammar limit. Shallow eval still works.
#[test]
fn jsc_grammar_depth() {
    let realm = Realm::new(&Limited, &Policy::permissive());
    execute(&realm, &source("PATTERNS"));
    assert_eq!(execute(&realm, "(0, eval)('6 * 7')"), Value::Number(42.0));
}

/// JSON traversal stops even when the reviver keeps adding nested values.
#[test]
fn duktape_json_depth() {
    for name in [
        "JSON_PARSE",
        "JSON_STRINGIFY",
        "ARRAY_REVIVER",
        "OBJECT_REVIVER",
    ] {
        let source = source(name);
        // A second block checks wide inputs after the depth error.
        let expected: String = source
            .split("/*===\n")
            .skip(1)
            .map(|block| block.split_once("===*/").unwrap().0)
            .collect();
        assert!(expected.lines().any(|line| line == "RangeError"));
        let realm = Realm::new(&Limited, &Policy::permissive());
        assert_eq!(transcript(&realm, &source), expected, "{name}");
        assert_eq!(
            execute(
                &realm,
                r#"JSON.parse('{"v":1}', (k,v) => k === 'v' ? 42 : v).v"#
            ),
            Value::Number(42.0),
            "{name}"
        );
    }
}

/// Oversized powers throw before allocating the result. Smaller powers still work.
#[test]
fn hermes_bigint_size() {
    let source = source("POWER");
    let realm = Realm::new(&Limited, &Policy::permissive());
    let output = transcript(&realm, &source);
    let expected: Vec<_> = source
        .lines()
        .filter(|line| line.starts_with("// CHECK"))
        .map(|line| line.split_once(": ").unwrap().1)
        .collect();
    assert!(!expected.is_empty());
    assert_eq!(output.lines().count(), expected.len());
    for (line, expected) in output.lines().zip(expected) {
        // Hermes also checks the wording of the negative-exponent error.
        if expected.starts_with("RangeError: ") {
            assert!(line.starts_with("RangeError: "));
        } else {
            assert_eq!(line, expected);
        }
    }
}
