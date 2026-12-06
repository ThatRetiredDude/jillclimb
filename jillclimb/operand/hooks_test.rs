//! Operator regressions through the public compiler and evaluator.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("failed to compile {source} ({error})"));
    run(realm.execute(&program))
        .unwrap_or_else(|error| panic!("failed to evaluate {source} ({error})"))
}

/// Both forms of object conversion return a string that cannot be
/// parsed as a `BigInt`. All four orderings must return false.
#[test]
fn fractional_strings_are_unordered() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        function fraction() { return '1.5'; }
        const a = {valueOf: fraction};
        const b = {};
        b[Symbol.toPrimitive] = fraction;
        !(0n < a) && !(0n < b) && !(b > 0n) && !(a >= 0n) && !(0n <= b)
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// A symbol fails numeric conversion before the right hook. Ordering
/// obtains both primitives first and preserves the guest's thrown value.
#[test]
fn conversion_throw_order() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        const sym = Symbol.toPrimitive;
        const input = {};
        let count = 0;
        input[sym] = function() { ++count; throw input; };
        let first = false;
        try { sym * input; } catch (e) { first = count === 0 && e instanceof TypeError; }
        try { sym < input; } catch (e) { first && count === 1 && e === input; }
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Operators observe exact hints and keep separate destinations even
/// when a custom instance check itself performs an observable conversion.
#[test]
fn instance_handler_and_hints() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        let trace = '';
        const key = {};
        key[Symbol.toPrimitive] = function(hint) {
            trace += hint;
            return hint === 'string' ? 'x' : 7;
        };
        const target = {};
        target[Symbol.hasInstance] = function(value) {
            return this === target && value === key && (value in {x: true});
        };
        (key instanceof target) && key + 1 === 8 && -key === -7 &&
            trace === 'stringdefaultnumber'
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Fallback lookup observes mutations. The callback's code remains
/// callable after the source and the compiled program have been released.
#[test]
fn cross_program_fallback() {
    let realm = Realm::new(&Local, &Policy::default());
    eval(
        &realm,
        "let seen = 0;
         const obj = {valueOf: function() {
             seen = seen * 10 + 1;
             this.toString = function() { seen = seen * 10 + 2; return '7'; };
             return this;
         }};",
    );
    assert_eq!(
        eval(&realm, "3 * obj + +obj === 28 && seen === 1212"),
        Value::Boolean(true)
    );
}
