//! Arguments through the public compiler and asynchronous evaluator.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Pristine, Realm, Value, compile};

/// Simple sloppy formals share writes with their own surviving indices.
/// Strict, default, and rest parameters never acquire that alias.
#[test]
fn parameter_environments() {
    let policy = Policy::default();
    let template = run(Pristine::new(&Local, &policy)).unwrap();
    for (source, expected) in [
        (
            "function f(a,b){a=8;arguments[1]=13;return arguments[0]+b} f(5,6)",
            21,
        ),
        ("function f(a,a){a=9;return arguments[0]} f(1)", 1),
        (
            r"function f(x,\u0078){x=4;arguments[0]=3;return x+arguments[1]} f(1,2)",
            8,
        ),
        (
            "function f(x){'use strict';x=3;return arguments[0]} f(2)",
            2,
        ),
        (
            "function f(x,y=arguments[0]){x=3;arguments[0]=10;return x+y} f(7)",
            10,
        ),
        ("function f(...r){arguments[0]=9;return r[0]} f(2)", 2),
        ("function f(){return ()=>arguments[1]} f(8,3)()", 3),
        ("function f(arguments){return arguments} f(9)", 9),
        ("function f(){let arguments=7;return arguments} f(1)", 7),
        (
            "function f(){var arguments;return arguments.length} f(1,2,3)",
            3,
        ),
        ("function f(x){var x;arguments[0]=2;return x} f(1)", 2),
        (
            "function f(x){function x(){} return arguments[0]===x ? 1 : 0} f(1)",
            1,
        ),
        (
            "function f(a=arguments){var arguments=6;return arguments+a.length} f(undefined,9)",
            8,
        ),
        (
            "function f({[arguments[1]]:x}){let arguments;return x} f({p:6},'p')",
            6,
        ),
        (
            "function f(a=()=>arguments.length){let arguments;return a()} f(undefined,9)",
            2,
        ),
        ("function f({x}){arguments[0]=42;return x} f({x:6})", 6),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::from_template(&Local, &policy, &template);
        assert_eq!(
            run(realm.execute(&program))
                .unwrap_or_else(|error| panic!("{source} failed with {error}")),
            Value::Number(f64::from(expected)),
            "{source}"
        );
    }
}

/// A saved arguments object aliases a closure after its frame has returned.
/// A second realm running the same program keeps an independent copy.
#[test]
fn captured_parameter_across_evaluations() {
    let policy = Policy::default();
    let source =
        "var args;function make(x){args=arguments;return ()=>x} var get=make(1);args.callee===make";
    let start = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let left = Realm::new(&Local, &policy);
    let right = Realm::new(&Local, &policy);
    for realm in [&left, &right] {
        assert_eq!(run(realm.execute(&start)).unwrap(), Value::Boolean(true));
    }
    drop(start);
    let write = run(compile(
        &Local,
        "args[0]=5",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    run(left.execute(&write)).unwrap();
    let read = run(compile(&Local, "get()", CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(left.execute(&read)).unwrap(), Value::Number(5.0));
    assert_eq!(run(right.execute(&read)).unwrap(), Value::Number(1.0));
}
