//! String operations through the public compilation and execution interface.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

/// Fresh realms reuse immutable bytecode after source disposal. Unpaired
/// surrogates survive replacement, splitting, locale casing and normalization.
#[test]
fn text_across_realms() {
    let policy = Policy::default();
    let source = String::from(
        r#"
        const s = String.fromCodePoint(0x1f600, 0xd800);
        const text = String.raw({raw: [s, "Iö"]}, "\0");
        const parts = text.replaceAll("\0", ":").split(":");
        parts[0].concat(parts[1].toLocaleLowerCase("tr").normalize("NFD"))
    "#,
    );
    let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
    drop(source);
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let Value::String(id) = run(realm.execute(&program)).unwrap() else {
            panic!()
        };
        realm
            .with_string(id, |units| {
                assert_eq!(units, [0xd83d, 0xde00, 0xd800, 0x131, 0x6f, 0x308]);
            })
            .unwrap();
    }
}

/// Indexed strings expose code units, while their iterators return each
/// encoded code point and remain exhausted on subsequent calls.
#[test]
fn iteration_and_indexing() {
    let source = r#"
        const s = "𐀀\udfff";
        const it = s[Symbol.iterator]();
        const pair = it.next();
        const lone = it.next();
        s[0].charCodeAt(0) === 0xd800 && pair.value.length === 2 &&
          lone.value === s[2] && !lone.done && it.next().done && it.next().done
    "#;
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// A trusted string workload can exceed the default fuel quota. Restoring
/// just that quota makes exhaustion terminal even inside a guest catch.
#[test]
fn fuel_is_realm_local() {
    let trusted = Policy::permissive();
    let mut restricted = trusted.clone();
    restricted.set(Resource::Fuel, Policy::default().limit(Resource::Fuel));
    let source = "let n;try{n='a'.repeat(5000000).length}catch(e){n=-1}n";
    let program = run(compile(&Local, source, CompileOptions::default(), &trusted)).unwrap();
    let realm = Realm::new(&Local, &restricted);
    assert!(matches!(
        run(realm.execute(&program)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
    ));
    let realm = Realm::new(&Local, &trusted);
    assert_eq!(
        run(realm.execute(&program)).unwrap(),
        Value::Number(5_000_000.0)
    );
}

fn check(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// A predicate converts its subject before reading the pattern's match
/// property, then requests string and numeric hints in that order.
#[test]
fn ordered_coercions() {
    check(
        r#"
        var log = "";
        var subject = {};
        subject[Symbol.toPrimitive] = function(h) { log += h; return "xyz"; };
        var needle = {};
        Object.defineProperty(needle, Symbol.match, {
            get: function() { log += "match"; return false; }
        });
        needle[Symbol.toPrimitive] = function(h) { log += h; return "y"; };
        var offset = {};
        offset[Symbol.toPrimitive] = function(h) { log += h; return 1; };
        String.prototype.startsWith.call(subject, needle, offset) &&
            log === "stringmatchstringnumber"
    "#,
    );
}

/// Pattern hooks receive the original subject and arguments. Their result
/// and thrown value propagate by identity without subject conversion.
#[test]
fn hooks_precede_coercion() {
    check(
        r#"
        var pattern = {}, value = {};
        value.toString = function() { throw 0; };
        pattern[Symbol.split] = function(s, limit) {
            if (this === pattern && s === value && limit === value) return value;
        };
        pattern[Symbol.replace] = function(s, replacement) {
            if (this === pattern && s === value) throw replacement;
        };
        var result = String.prototype.split.call(value, pattern, value);
        var caught;
        try { String.prototype.replace.call(value, pattern, result); }
        catch(e) { caught = e; }
        result === value && caught === result
    "#,
    );
}

/// A failing match check takes priority over the matchAll getter.
#[test]
fn match_all_checks_match_first() {
    check(
        r#"
        var pattern = {};
        Object.defineProperty(pattern, Symbol.match, { get: function(){ throw 1; } });
        Object.defineProperty(pattern, Symbol.matchAll, { get: function(){ throw 2; } });
        var result;
        try { "".matchAll(pattern); } catch(e) { result = e; }
        result === 1
    "#,
    );
}

/// Offsets count UTF-16 code units. The object returned by a replacement
/// callback is coerced exactly once and its dollar signs stay literal.
#[test]
fn replacer_coerces_result() {
    check(
        r#"
        var calls = 0;
        var subject = "𐀀z!";
        var replacement = {};
        replacement.toString = function(){ calls++; return "$&"; };
        var answer = subject.replace("z", function(part, index, s) {
            "use strict";
            if (this !== undefined || part !== "z" || index !== 2 || s !== subject)
                throw 1;
            return replacement;
        });
        answer === "𐀀$&!" && calls === 1
    "#,
    );
}

/// Nested string conversions advance on guest frames. A stricter frame
/// quota remains terminal inside a catch even with all other limits off.
#[test]
fn guest_conversion_depth() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let policy = Policy::permissive();
            let source = r#"
        var depth = 0, object = {};
        object.toString = function() {
            depth++;
            if (depth < 1536) return String(object);
            return "done";
        };
        var value;
        try { value = String(object); } catch(e) { value = "caught"; }
        value === "done" && depth === 1536
    "#;
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            let mut strict = policy;
            strict.set(Resource::Frames, Limit::Finite(32));
            let realm = Realm::new(&Local, &strict);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}
