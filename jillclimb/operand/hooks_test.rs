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

fn check_modes(source: &str) {
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        let program = run(compile(&Local, source, options, &Policy::default())).unwrap();
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        }
    }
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

/// An inherited integer index observes the buffer after key coercion.
/// Invalid or detached indices suppress matching prototype properties.
#[test]
fn typed_membership_after_key_conversion() {
    let source = "
        const buffer = new ArrayBuffer(0, {maxByteLength: 2});
        const view = new Uint8Array(buffer);
        const child = Object.create(view);
        let steps = 0;
        const grow = { toString() { ++steps; buffer.resize(2); return 1n; } };
        const detach = { toString() { ++steps; buffer.transfer(); return -0; } };
        Uint8Array.prototype[0] = 7;
        Uint8Array.prototype['-0'] = 8;
        Uint8Array.prototype['01'] = 9;
        Reflect.has = function() { throw 17; };
        !(0 in child) && (grow in child) && (-0 in view) && !('-0' in child)
            && ('01' in child) && !(detach in view) && !(1n in child)
            && ('01' in child) && steps === 2
    ";
    check_modes(source);
}

/// A typed array on the prototype chain checks its live bounds. A
/// successful write creates an unconverted property on the child.
#[test]
fn inherited_typed_references() {
    let source = "
        const buffer = new ArrayBuffer(2, {maxByteLength: 2});
        const view = new Uint8Array(buffer);
        const child = Object.create(view);
        const item = { valueOf() { throw 21; } };
        view[1] = 33;
        Reflect.get = function() { throw 22; };
        Reflect.set = function() { throw 23; };
        const valid = child[1] === 33 && child[1n] === 33 && child['1'] === 33;
        child[1n] = item;
        const shadow = child[1] === item && view[1] === 33 && delete child[1n];
        child['-0'] = item;
        child[2n] = item;
        const invalid = !('-0' in child) && !(2 in child) && child[1] === 33;
        buffer.resize(1);
        valid && shadow && invalid && child[1] === undefined && !(1 in child)
    ";
    check_modes(source);
}
