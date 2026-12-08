//! Global URI transformations through the public embedding interface.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

/// The original integer formatter must survive changes to the public
/// prototype. An exotic conversion sees the string hint exactly once.
#[test]
fn integer_and_object_inputs() {
    let source = String::from(
        "
        const n = -9007199254740993n;
        const s = '-9007199254740993';
        BigInt.prototype.toString = function() { throw 1; };
        let seen = '';
        const obj = {};
        obj[Symbol.toPrimitive] = function(hint) {
            if (this !== obj) throw 2;
            seen += hint;
            return n;
        };
        encodeURI(n) === s && encodeURIComponent(obj) === s &&
            decodeURI(n) === s && decodeURIComponent(n) === s &&
            escape(n) === s && unescape(n) === s && seen === 'string'
    ",
    );
    let program = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Reject invalid percent-encoded UTF-8 but preserve unescaped UTF-16.
/// The legacy operations round-trip unpaired surrogate code units.
#[test]
fn surrogate_handling() {
    let policy = Policy::default();
    let source = r"
        let caught = 0;
        try { encodeURIComponent('\uD800'); } catch (e) { if (e instanceof URIError) caught++; }
        try { decodeURI('%ED%A0%80'); } catch (e) { if (e instanceof URIError) caught++; }
        try { decodeURI(Symbol()); } catch (e) { if (e instanceof TypeError) caught++; }
        caught === 3 && decodeURI('\uDC00') === '\uDC00' &&
            decodeURI('%2F%2f%23') === '%2F%2f%23' &&
            escape('\uD800x') === '%uD800x' && unescape('%ud800x') === '\uD800x'
    ";
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// The nested integer formatter shares the caller's frame quota.
/// A guest handler cannot intercept exhaustion or reset the budget.
#[test]
fn metered_formatter() {
    let mut policy = Policy::permissive();
    let source = "try { escape(7n) === '7' } catch (e) { false }";
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    policy.set(Resource::Frames, Limit::Finite(2));
    let realm = Realm::new(&Local, &policy);
    assert!(matches!(
        run(realm.execute(&program)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
    policy.set(Resource::Frames, Limit::Finite(3));
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Hexadecimal escapes retain each API's letter case and malformed-input
/// behavior, including the valid prefix written before a typed array throws.
#[test]
fn hexadecimal_code_units() {
    let source = r#"
        const unit = '\uDAeF';
        const invalid = 'a\u0146'; // Low byte looks like an ASCII F.
        const a = Uint8Array.fromHex('aB00');
        let caught = 0;
        try { a.setFromHex('fC' + invalid); } catch (e) { if (e instanceof SyntaxError) caught++; }
        try { decodeURI('%' + invalid); } catch (e) { if (e instanceof URIError) caught++; }
        caught === 2 && a.toHex() === 'fc00' && unescape('%' + invalid) === '%' + invalid &&
            escape(unit) === '%uDAEF' && unescape('%udAeF') === unit &&
            RegExp.escape(unit) === '\\udaef' && JSON.stringify(unit) === '"\\udaef"' &&
            encodeURIComponent('\u00FF') === '%C3%BF' && decodeURIComponent('%c3%bF') === '\u00FF'
    "#;
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Nested URI calls and a caught error must retain the outer decoding mode.
/// Construction must fail before the proxy sees a conversion request.
#[test]
fn nested_uri_conversions() {
    let source = r"
        let events = '';
        const input = new Proxy({}, {
            get(target, key, receiver) {
                if (key !== Symbol.toPrimitive || receiver !== input) throw 1;
                events += 'get;';
                return function(hint) {
                    if (this !== input) throw 2;
                    events += hint + ';';
                    try { encodeURI('\uD800'); }
                    catch (e) {
                        if (!(e instanceof URIError)) throw e;
                        events += 'caught;';
                    }
                    return '%2f' + encodeURIComponent({
                        toString() { events += 'inner;'; return '\u{10000}'; }
                    });
                };
            }
        });
        try { new decodeURI(input); }
        catch (e) {
            if (!(e instanceof TypeError)) throw e;
            events += 'new;';
        }
        decodeURI(input) === '%2f\u{10000}' &&
            decodeURIComponent(input) === '/\u{10000}' &&
            events === 'new;get;string;caught;inner;get;string;caught;inner;'
    ";
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}
