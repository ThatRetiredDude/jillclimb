//! Operator regressions through the public compiler and evaluator.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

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
        let program = run(compile(&Local, source, options, &Policy::default()))
            .unwrap_or_else(|error| panic!("{source} failed to compile ({error})"));
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            let result = run(realm.execute(&program))
                .unwrap_or_else(|error| panic!("{source} failed to execute ({error})"));
            assert_eq!(result, Value::Boolean(true), "{source}");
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

/// Mixed arithmetic rejects the converted number without inspecting the
/// original objects again or consulting a replacement error constructor.
#[test]
fn mixed_arithmetic_after_conversion() {
    check_modes(
        "
        let order = '';
        const original = TypeError, marker = {};
        TypeError = function() { throw marker; };
        const a = { [Symbol.toPrimitive](hint) { order += 'a' + hint; return 6n; } };
        const b = { [Symbol.toPrimitive](hint) { order += 'b' + hint; return 'private'; } };
        const bad = { [Symbol.toPrimitive]() { throw marker; } };
        function rejects(run, text) {
            try { run(); return false; } catch (e) {
                const desc = Object.getOwnPropertyDescriptor(e, 'message');
                return e instanceof original && desc !== undefined && desc.value === text &&
                    !desc.enumerable && desc.writable && desc.configurable;
            }
        }
        let same = false;
        try { a / bad; } catch (e) { same = e === marker; }
        const nan = 'Cannot convert NaN to BigInt';
        same && a + b === '6private' &&
            rejects(() => a - b, nan) && rejects(() => b - a, nan) &&
            order === 'anumberadefaultbdefaultanumberbnumberbnumberanumber' &&
            rejects(() => 4n + undefined, nan) &&
            rejects(() => -Infinity * 1n, 'Cannot convert infinity to BigInt') &&
            rejects(() => 3n << '42', 'Cannot mix BigInt and Number') &&
            rejects(() => 0.5 ** 1n, 'Cannot mix BigInt and Number') &&
            6n == '6' && 6n < 7 && 2n + 3n === 5n
    ",
    );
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

/// Conversion traps receive the same receiver and exact hint as ordinary
/// methods. A proxy sees the converted symbol or integer spelling once.
#[test]
fn intercepted_conversion_and_membership() {
    check_modes(
        "
        const sym = Symbol();
        let log = '';
        const source = new Proxy({}, { get(t,k,r) {
            if (r !== child || k !== Symbol.toPrimitive) throw 10;
            return function(hint) {
                if (this !== child) throw 11;
                log += hint;
                return hint === 'string' ? sym : 7;
            }
        }});
        const child = Object.create(source);
        const handler = { has(t,k) {
            if (this !== handler) throw 12;
            if (k === sym) { log += 's'; return {}; }
            if (k === '9007199254740993') { log += 'b'; return 0; }
            throw 13;
        }};
        const target = Object.create(new Proxy({}, handler));
        Reflect.get = Reflect.has = function() { throw 14; };
        BigInt.prototype.toString = function() { throw 15; };
        -child === -7 && child+1 === 8 && (child in target)
            && !(9007199254740993n in target) && log === 'numberdefaultstringsb'
    ",
    );
}

/// The next conversion method is read after the prior method returns.
/// An own property installed in between shadows the proxy ancestor.
#[test]
fn intercepted_fallback_is_live() {
    check_modes(
        "
        let log = '';
        const input = Object.create(new Proxy({}, { get(t,k,r) {
            if (r !== input) throw 1;
            if (k === Symbol.toPrimitive) { log += 'h'; return null; }
            if (k !== 'valueOf') throw 2;
            log += 'v';
            return function() {
                if (this !== input) throw 3;
                log += '1';
                Object.defineProperty(this, 'toString', {value:function() {
                    if (this !== input) throw 4;
                    log += '2';
                    return '9';
                }});
                return this;
            }
        }}));
        +input === 9 && log === 'hv12'
    ",
    );
}

/// The right operand check precedes key conversion. Once conversion
/// starts, a guest throw takes precedence over a revoked proxy error.
#[test]
fn membership_abrupt_order() {
    check_modes(
        "
        let effects = 0, checks = 0;
        const reason = {};
        const pair = Proxy.revocable({}, { has(){ throw 1; } });
        const key = { toString(){ ++effects; pair.revoke(); return 'x'; } };
        try { key in null; } catch(e) {
            if (e instanceof TypeError && effects === 0) ++checks;
        }
        try { key in pair.proxy; } catch(e) {
            if (e instanceof TypeError && effects === 1) ++checks;
        }
        const bad = { toString(){ ++effects; throw reason; } };
        try { bad in pair.proxy; } catch(e) {
            if (e === reason && effects === 2) ++checks;
        }
        const target = Object.defineProperty({}, 'x', {value:undefined});
        const hidden = new Proxy(target, {has(){ return false; }});
        try { 'x' in hidden; } catch(e) { if (e instanceof TypeError) ++checks; }
        checks === 4
    ",
    );
}

/// Recursive membership traps use guest frames. A restricted realm cannot
/// catch exhaustion when it executes the same verified program.
#[test]
fn recursive_membership_trap() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = "
            let remaining = 240;
            const p = new Proxy({}, {has(t, k) {
                return --remaining === 0 || (k in p);
            }});
            try { ('key' in p) && remaining === 0; } catch (e) { false; }
        ";
            let mut policy = Policy::permissive();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(64));
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Initializing a realm's heap cannot change branch decisions or the
/// binary64 results of scalar conversions, including signed zero and NaN.
#[test]
fn scalar_conversions_across_realms() {
    for policy in [Policy::default(), Policy::permissive()] {
        let fresh = Realm::new(&Local, &policy);
        let initialized = Realm::new(&Local, &policy);
        // A nonempty string is truthy even when its numeric value is zero.
        assert_eq!(eval(&initialized, "'0' ? +'0' : false"), Value::Number(0.0));
        for (source, expected) in [
            ("null ? false : +null", 0.0),
            ("true ? +true : false", 1.0),
            ("!false ? +false : false", 0.0),
            ("!(void 0) ? +(void 0) : false", f64::NAN),
            ("-0 ? false : +(-0)", -0.0),
            ("!(-0) ? 1 / +(-0) : false", f64::NEG_INFINITY),
            ("(0 / 0) ? false : -(0 / 0)", f64::NAN),
            ("5e-324 ? +5e-324 : false", f64::from_bits(1)),
            ("-1 / 0 ? -(-1 / 0) : false", f64::INFINITY),
        ] {
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            for realm in [&fresh, &initialized] {
                let Value::Number(actual) = run(realm.execute(&program)).unwrap() else {
                    panic!("wrong branch for {source}");
                };
                assert_eq!(actual.to_bits(), expected.to_bits(), "{source}");
            }
        }
    }
}
