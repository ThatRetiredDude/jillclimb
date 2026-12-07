//! Regular expression replacement through the public interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn check(source: &str) {
    let source = String::from(source);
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

/// The original matches survive recompilation during a callback.
/// Group identity, UTF-16 offsets and guest writes remain observable.
#[test]
fn frozen_pattern() {
    check(
        r#"
        const re = new RegExp("(?<a>a)|(?<b>b)", "dgv");
        let seen = "", prev, good = true;
        const out = "🐛ba".replaceAll(re, function(word, a, b, i, input, groups) {
            good = good && groups !== prev && input === "🐛ba" &&
                a === groups.a && b === groups.b;
            prev = groups;
            seen += i + word;
            if (i === 2) {
                good = good && re.lastIndex === 0;
                re.compile("z","i");
                re.lastIndex = 18;
            }
            return "$&" + word;
        });
        good && out === "🐛$&b$&a" && seen === "2b3a" && re.lastIndex === 18
    "#,
    );
}

/// A guest exec may reuse an object, whose getters observe all calls
/// and later mutations. Backwards results still convert the replacer result.
#[test]
fn reused_object() {
    check(
        r#"
        let calls = 0, trace = "", index = 1;
        const result = {
            get 0() { trace += "W"; return "x"; },
            get length() { trace += "L"; return 2; },
            get 1() { trace += "C"; return calls; },
            get groups() { trace += "G"; return null; },
            get index() { trace += "I"; return index; }
        };
        const re = new RegExp("x","g");
        re.exec = function(s) {
            trace += "E";
            calls++;
            return calls === 3 ? null : result;
        };
        let good = true;
        const out = "abc".replace(re,function(word,cap,i,s,groups) {
            trace += "F";
            good = good && cap === "3" && word === "x" &&
                i === index && s === "abc" && groups === null;
            index = 0;
            return { toString() { trace += "T"; return i; } };
        });
        good && out === "a1c" && trace === "EWEWELWICGFTLWICGFT"
    "#,
    );
}

/// A replacer's return conversion can enlarge a later row. Reusing
/// the argument window preserves holes and passes raw groups untouched.
#[test]
fn replacement_window_after_coercion() {
    check(
        r#"
        const replace = RegExp.prototype[Symbol.replace];
        const raw = new Proxy({}, {get() {throw 1;}});
        const a = {0: 'a', index: 0, length: 1, groups: null};
        const b = {0: 'b', index: 1, length: 1, groups: raw};
        const list = [a,b,null];
        let calls = 0;
        const rx = {flags: 'g', exec() {return list[calls++];}};
        const out = replace.call(rx, 'ab', function(...args) {
            if (calls !== 3) throw 2;
            if (args[0] === 'a') {
                if (args.length !== 4 || args[3] !== null) throw 3;
                return {toString() { b.length = 10; b[9] = 42; return 'A'; }};
            }
            if (args.length !== 13 || args[8] !== undefined || args[9] !== '42' ||
                args[10] !== 1 || args[11] !== 'ab' || args[12] !== raw) throw 4;
            return 'B';
        });
        out === 'AB'
        "#,
    );
}

/// Numbered and repeated named references convert each observed value
/// exactly once, even when a name's property changes between reads.
#[test]
fn effectful_template() {
    check(
        r#"
        let hits = 0;
        const groups = { get name() { hits++; return hits; } };
        const re = new RegExp("x");
        re.exec = function(s) {
            return {length: 3, 0: "too long", 1: {toString() {return undefined;}}, index: -9, groups: groups};
        };
        const out = "x".replace(re,"$1:$2:$<name>:$<name>:$'");
        hits === 2 && out === "undefined::1:2:"
    "#,
    );
}

/// A backwards result still consumes each named read. Repeated numbered
/// captures, missing values and a conversion to 'undefined' stay distinct.
#[test]
fn overlapping_template_rows() {
    check(
        r#"
        let next = 0, reads = '';
        const re = { flags: 'g', global: true, exec() {
            if (next === 3) return null;
            const row = ++next;
            let first = true;
            const groups = { get x() {
                reads += row;
                if (first) { first = false; return undefined; }
                return {toString() { reads += 'u'; return undefined; }};
            }};
            return {0: 'X', 1: row, length: 3, index: [1, 0, 2][row - 1], groups};
        }};
        const text = RegExp.prototype[Symbol.replace].call(re, 'abc', '$1[$<x>-$<x>-$2]$1');
        text === 'a1[-undefined-]13[-undefined-]3' && reads === '11u22u33u'
    "#,
    );
}

/// Many suspended guest replacements fit on a bounded native stack. A
/// stricter frame quota terminates the same verified code outside a catch.
#[test]
fn nested_calls() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::permissive();
            let source = r#"
            const re = new RegExp("x","g");
            function visit(n) {
                return "xx".replace(re,function(w,i,s) {
                    if (i === 1) return "b";
                    if (n === 0) return "a";
                    return visit(n - 1) === "ab" ? "a" : "!";
                });
            }
            let good = false;
            try { good = visit(64) === "ab"; } catch (e) { good = false; }
            good
        "#;
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            policy.set(Resource::Frames, Limit::Finite(24));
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

/// Generic replacement reads flags once and advances by a full code point
/// for an empty match with Unicode sets, even when unicode is false.
#[test]
fn unicode_sets_advance() {
    check(
        r#"
        let flagsReads = 0, first = true;
        const re = {
            global: true, unicode: false,
            get flags() { flagsReads++; return "gv"; },
            exec() {
                if (!first) return null;
                first = false;
                return { 0: "", index: 0 };
            }
        };
        const out = RegExp.prototype[Symbol.replace].call(re, "🐛", "x");
        flagsReads === 1 && re.lastIndex === 2 && out === "x🐛"
    "#,
    );
}

/// Convert a subject once before exec or replacement. A Symbol causes
/// a guest error while a `BigInt` supplies the same string to all callbacks.
#[test]
fn converted_subjects() {
    check(
        r#"
        const re = /2/g;
        let value = Symbol(), log = "";
        const input = { [Symbol.toPrimitive](hint) {
            if (hint !== "string") throw 1;
            log += "S";
            return value;
        }};
        function replace(match, index, subject) {
            if (subject !== "232" || match !== "2") throw 2;
            log += index;
            return "X";
        }
        try { re.exec(input); } catch(e) { if (e instanceof TypeError) log += "E"; }
        try { re[Symbol.replace](input, replace); }
        catch(e) { if (e instanceof TypeError) log += "R"; }
        value = 232n;
        re.exec(input).input === "232" && re[Symbol.replace](input, replace) === "X3X" &&
            log === "SESRSS02"
    "#,
    );
}

/// Aliasing the intrinsic source getter as flags must preserve the raw
/// string. `BigInt` conversions bypass overrides, and groups can be a string.
#[test]
fn aliased_flags() {
    check(
        r#"
        const rx = new RegExp("g");
        const get = Object.getOwnPropertyDescriptor(RegExp.prototype, "source").get;
        Object.defineProperty(rx, "flags", { get: get });
        BigInt.prototype.toString = function() { throw 200; };
        let count = 0;
        rx.exec = function() {
            if (++count % 2 === 0) return null;
            return {0: 2n, 1: 22n, 2: -1n, length: 3, index: 0, groups: "\uD800X"};
        };
        const a = rx[Symbol.replace](21n, "$1:$2:$<0>:$<1>:$<length>");
        const b = rx[Symbol.replace](21n, (w,c,d,i,s,g) => {
            if (w === "2" && c === "22" && d === "-1" && i === 0 &&
                s === "21" && g === "\uD800X") return 123n;
            return "wrong";
        });
        a === "22:-1:\uD800:X:21" && b === "1231" && count === 4
    "#,
    );
}

/// A slash outside a character class is a valid pattern character under v.
/// Its escaped source also protects both Unicode line separators.
#[test]
fn source_escapes() {
    check(
        r#"
        const text = "/\u2028\u2029";
        const original = new RegExp(text, "v");
        const source = original.source;
        const restored = new RegExp(source, "v");
        source === "\\/\\u2028\\u2029" &&
            original.toString() === "/" + source + "/v" &&
            text.replace(restored, "ok") === "ok"
    "#,
    );
}

/// Both replacement entry points collect all matches before the first
/// callback. Later callbacks preserve history written during conversion.
#[test]
fn history_during_callable_replacement() {
    check(
        r#"
        function test(direct) {
            const re = /(.)/g;
            let log = '';
            function replace(match, capture, index) {
                log += RegExp.$1;
                if (index === 0) return {toString() {
                    /(q)/.exec('q');
                    re.lastIndex = 9;
                    return capture;
                }};
                return capture;
            }
            const value = direct ? re[Symbol.replace]('aB', replace) : 'aB'.replace(re, replace);
            return value === 'aB' && log === 'Bq' && RegExp.$1 === 'q' && re.lastIndex === 9;
        }
        test(true) && test(false)
    "#,
    );
}
