//! Observable regular expression protocols through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: String) {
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

/// Native split preserves the receiver and creates own captures.
/// A zero limit still validates the flags of the sticky clone.
#[test]
fn intrinsic_split() {
    check(String::from(
        r#"
        const re = new RegExp("(:)|(x)", "u");
        re.lastIndex = 17;
        const out = "🐛:b".split(re);
        const empty = re[Symbol.split]("c",0);
        out.length === 4 && out[0] === "🐛" && out[1] === ":" &&
            out[2] === undefined && out[3] === "b" &&
            empty.length === 0 && re.lastIndex === 17
    "#,
    ));
}

/// Hooks run on the sticky clone and can observe or change later getters.
/// Reaching the limit prevents reading any subsequent capture.
#[test]
fn guest_exec_split() {
    check(String::from(
        r#"
        const re = new RegExp("x","v");
        let trace = "", cap = {};
        RegExp.prototype.exec = function(s) {
            trace += this.lastIndex;
            if (this.lastIndex === 0) return null;
            this.lastIndex = s.length;
            return {
                get length() { trace += "L"; return 3; },
                get 1() { trace += "C"; return cap; },
                get 2() { throw "too late"; }
            };
        };
        const limit = { valueOf() { trace += "N"; return 2; } };
        const out = re[Symbol.split]("🐛x",limit);
        trace === "N02LC" && out.length === 2 &&
            out[0] === "🐛" && out[1] === cap && re.lastIndex === 0
    "#,
    ));
}

/// A getter can nest replace, flattening and another split while captures are
/// pending. Their sign of zero and object identity survive without coercion.
#[test]
fn nested_raw_captures() {
    check(String::from(
        r#"
        let log = "";
        const raw = { toString() { log += "!"; return "converted" } };
        const row = [0];
        Object.defineProperty(row, 0, {
            get() { log += "F"; return "a:b".split(/:/)[1] }
        });
        const captures = {
            length: 4,
            1: -0,
            get 2() {
                log += "G";
                return "z".replace(/z/, () => [row].flat()[0]);
            },
            3: raw
        };
        const rx = /x/;
        rx.constructor = {
            [Symbol.species]: function () {
                return { exec() { this.lastIndex = 1; return captures } };
            }
        };
        const out = "x".split(rx, 4);
        log === "GF" && out.length === 4 && out[0] === "" &&
            Object.is(out[1], -0) && out[2] === "b" && out[3] === raw
    "#,
    ));
}

/// Nested guest splitters preserve each suspended capture window on a
/// small native stack. A stricter frame limit cannot be caught by JS.
#[test]
fn nested_split() {
    use jillclimb_interpreter::{ExecutionError, Fault, Limit, Resource};
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::permissive();
            let source = r#"
            const re = new RegExp("x");
            let depth = 0, okay = true;
            RegExp.prototype.exec = function(s) {
                if (this.lastIndex === 0) {
                    this.lastIndex = 1;
                    return { length:2, 1:depth };
                }
                if (depth < 32) {
                    depth++;
                    const inner = re[Symbol.split](s);
                    okay = okay && inner[1] === depth && inner[2] === "b";
                    depth--;
                }
                return null;
            };
            let out;
            try { out = re[Symbol.split]("ab"); }
            catch (e) { okay = false; }
            okay && out[0] === "" && out[1] === 0 && depth === 0
        "#;
            let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            assert_eq!(
                run(Realm::new(&Local, &policy).execute(&code)).unwrap(),
                Value::Boolean(true)
            );
            policy.set(Resource::Frames, Limit::Finite(20));
            assert!(matches!(
                run(Realm::new(&Local, &policy).execute(&code)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A guest species and limit conversion can lead directly into native
/// matching. The scan must observe the conversion and fit on a small stack.
#[test]
fn split_with_branded_species() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(String::from(
                r#"
                const original = /x/u;
                const sticky = /(y+|x)/uy;
                let trace = "";
                original.constructor = {
                    [Symbol.species]: function(pattern, flags) {
                        if (pattern !== original || flags !== "uy") throw 1;
                        trace += "C";
                        return sticky;
                    }
                };
                const limit = {
                    valueOf() {
                        trace += "L";
                        sticky.exec = null;
                        sticky.lastIndex = 99;
                        return 2;
                    }
                };
                const parts = "🐛yyx".split(original, limit);
                trace === "CL" && parts.length === 2 && parts[0] === "🐛" &&
                    parts[1] === "yy" && sticky.lastIndex === 4
            "#,
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A guest or bound proper constructor receives the original receiver and
/// exact sticky spelling. An arrow must fail before reading flags.
#[test]
fn split_checks_constructor_kind() {
    check(String::from(
        r#"
        let log = "", calls = 0;
        function create(original, flags) {
            if (original === re) log += flags;
            return { exec(s) { calls++; return null; } };
        }
        const re = { constructor: {}, get flags() { log += "f"; return "?u?"; } };
        const split = RegExp.prototype[Symbol.split];
        re.constructor[Symbol.species] = create.bind(null);
        const out = split.call(re,"a🐛b");
        let caught = false;
        re.constructor[Symbol.species] = () => {};
        try { split.call(re,"x",0); }
        catch (e) { caught = e instanceof TypeError; }
        log === "f?u?y" && calls === 3 && caught && out.length === 1 && out[0] === "a🐛b"
    "#,
    ));
}

/// Inherited proxies see the original receiver. Internal property access
/// keeps working after the guest replaces the public Reflect methods.
#[test]
fn split_through_proxies() {
    check(String::from(
        r#"
        let log = "", index = -1;
        const captures = new Proxy({}, {
            get(t, key, r) {
                if (r !== captures) throw 1;
                log += key;
                if (key === "length") return 3;
                if (key === "1") return "cap";
                throw 2;
            }
        });
        const matcher = Object.create(new Proxy({}, {
            set(t, key, value, r) {
                if (r !== matcher || key !== "lastIndex") throw 3;
                log += value;
                index = value;
                return true;
            },
            get(t, key, r) {
                if (r !== matcher) throw 4;
                if (key === "exec") { log += "X"; return exec; }
                if (key === "lastIndex") { log += "E"; return index; }
                throw 5;
            }
        }));
        function exec(s) {
            if (this !== matcher || s !== "🐛x") throw 6;
            if (index === 0) return null;
            index = 3;
            return captures;
        }
        function make(pattern, flags) {
            if (pattern !== re) throw 7;
            log += flags;
            return matcher;
        }
        const ctor = new Proxy({}, {
            get(t, key, r) {
                if (r !== ctor || key !== Symbol.species) throw 8;
                log += "S";
                return make;
            }
        });
        const re = new Proxy({}, {
            get(t, key, r) {
                if (r !== re) throw 9;
                if (key === "constructor") { log += "C"; return ctor; }
                if (key === "flags") { log += "F"; return "u"; }
                throw 10;
            }
        });
        const limit = { valueOf() { log += "L"; return 2; } };
        Reflect.get = Reflect.set = function() { throw 11; };
        const out = RegExp.prototype[Symbol.split].call(re, "🐛x", limit);
        log === "CSFuyL0X2XElength1" &&
            out.length === 2 && out[0] === "🐛" && out[1] === "cap"
    "#,
    ));
}

/// A failed index write stops before exec. A revoked splitter is usable
/// only when the limit precludes all further observations.
#[test]
fn split_with_rejected_writes_and_revocation() {
    check(String::from(
        r#"
        let log = "";
        const pair = Proxy.revocable({}, {
            get() { throw 1; },
            set() { log += "S"; return false; }
        });
        const re = {flags: "", constructor: {
            [Symbol.species]: function() { log += "C"; return pair.proxy; }
        }};
        const split = RegExp.prototype[Symbol.split];
        try { split.call(re, "s"); }
        catch (e) { if (e instanceof TypeError) log += "T"; }
        const limit = { valueOf() { log += "L"; pair.revoke(); return 0; } };
        const empty = split.call(re, "s", limit);
        try { split.call(re, ""); }
        catch (e) { if (e instanceof TypeError) log += "R"; }
        empty.length === 0 && log === "CSTCLCR"
    "#,
    ));
}

/// An aliased match result stays live throughout collection. Overlapping
/// matches still perform the ordered reads and repeated named conversions.
#[test]
fn replace_with_guest_exec() {
    check(String::from(
        r#"
        let log = "", calls = 0, named = 0;
        const groups = { get x() { log += "x"; return ++named; } };
        const m = {
            get length() { log += "L"; return 2; },
            get 0() { log += "M"; return calls === 1 ? "" : "y"; },
            get index() { log += "I"; return 2; },
            get 1() { log += "A"; return { toString() { log += "T"; return "a"; } }; },
            get groups() { log += "G"; return groups; }
        };
        const re = {
            flags: "gv",
            exec() { log += "X" + this.lastIndex; return ++calls > 2 ? null : m; }
        };
        const out = RegExp.prototype[Symbol.replace].call(re,"🐛y","$1:$<x>/$<x>");
        log === "X0MX2MX2LMIATGxxLMIATGxx" && out === "🐛a:1/2"
    "#,
    ));
}

/// A custom exec cannot bypass work storage limits by declaring an
/// enormous capture list. Exhaustion bypasses the guest catch.
#[test]
fn replacement_storage_limit() {
    use jillclimb_interpreter::{ExecutionError, Fault, Limit, Resource};
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(8 * 1024 * 1024));
    let source = r#"
        const re = { flags: "", exec() { return {length:10000000, 0:"a"}; } };
        try { RegExp.prototype[Symbol.replace].call(re,"a","b"); }
        catch (e) { 42; }
    "#;
    let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let result = run(Realm::new(&Local, &policy).execute(&code));
    assert!(
        matches!(
            result,
            Err(ExecutionError::Fault(Fault::Exhausted(
                Resource::MemoryBytes
            )))
        ),
        "{result:?}"
    );
}

/// An iterator copies lastIndex after species construction. Empty results
/// advance across both UTF-16 units under v, with no eager exec.
#[test]
fn guest_match_all() {
    check(String::from(
        r#"
        const all = RegExp.prototype[Symbol.matchAll];
        let trace = "", pos, initial = 5;
        const hit = { get 0() { trace += "Z"; return ""; } };
        const matcher = {
            get lastIndex() { trace += "R"; return pos; },
            set lastIndex(n) { trace += "S" + n; pos = n; },
            exec(text) { trace += "X"; return pos < text.length ? hit : null; }
        };
        function create(re, flags) {
            initial = 0;
            trace += flags;
            return matcher;
        }
        const re = {
            constructor: { [Symbol.species]:create.bind(null) },
            get flags() { trace += "F"; return "gv"; },
            get lastIndex() { trace += "P"; return initial; }
        };
        const it = all.call(re, "🐛");
        const lazy = trace === "FgvPS0";
        const first = it.next();
        lazy && first.value === hit && !first.done && it.next().done &&
            it.next().done && trace === "FgvPS0XZRS2X"
    "#,
    ));
}

/// Native search restores the original index by identity. A global match
/// publishes its last capture, which survives misses and a refused write.
#[test]
fn native_match_history() {
    check(String::from(
        r#"
        const re = /(a|b)/gu;
        const index = {valueOf() { throw "unexpected index coercion"; }};
        re.lastIndex = index;
        const pos = "🐛ba".search(re);
        if (pos !== 2 || re.lastIndex !== index || RegExp.$1 !== "b") throw 1;
        const hits = "🐛ba".match(re);
        if (hits.length !== 2 || hits[0] !== "b" || hits[1] !== "a" ||
            !Object.is(re.lastIndex, 0) || RegExp.$1 !== "a") throw 2;
        re.lastIndex = -0;
        if ("z".search(re) !== -1 || !Object.is(re.lastIndex, -0)) throw 3;
        if ("z".match(re) !== null || !Object.is(re.lastIndex, 0)) throw 4;
        Object.defineProperty(re, "lastIndex", {writable: false});
        let refused = false;
        try { "z".search(re); } catch (e) { refused = e instanceof TypeError; }
        refused && Object.is(re.lastIndex, 0) && RegExp.$1 === "a"
    "#,
    ));
}

/// Repeated named reads use the same wrapper for primitive groups. The
/// frame retains it across the intervening value conversion and growth.
#[test]
fn primitive_groups_receiver() {
    check(String::from(
        r#"
        let previous, count = 0;
        Object.defineProperty(Number.prototype, "item", {
            get() {
                if (previous && this !== previous) throw 1;
                previous = this;
                return { toString() { return ++count; } };
            }
        });
        const re = { flags: "", exec() { return {0: "a", groups: 17}; } };
        const s = RegExp.prototype[Symbol.replace].call(re, "abc", "$<item>/$<item>");
        count === 2 && previous.valueOf() === 17 && s === "1/2bc"
    "#,
    ));
}

/// A named substitution on an exec override reads the literal key even
/// if that key is an array index and there are no numbered captures.
#[test]
fn numeric_named_substitution() {
    check(String::from(
        r#"
        let hits = 0;
        const groups = { get 0() { ++hits; return "X"; } };
        const re = { flags: "", exec() { return { 0:"a", groups }; } };
        RegExp.prototype[Symbol.replace].call(re, "a", "$<0>") === "X" && hits === 1
    "#,
    ));
}

/// A split can resume after a nested replacement. The saved counts and
/// offsets reflect guest coercions of Infinity, a fraction and negative zero.
#[test]
fn split_and_replace_positions() {
    check(String::from(
        r#"
        const inner = {
            flags: "",
            exec() { return { length: 2.5, index: -0, 0: "x", 1: "ok" }; }
        };
        RegExp.prototype.exec = function() {
            this.lastIndex = Infinity;
            return {
                length: Infinity,
                get 1() { return RegExp.prototype[Symbol.replace].call(inner, "xy", "$1"); },
                get 2() { throw "past limit"; }
            };
        };
        const parts = /x/[Symbol.split]("x", 2);
        parts.length === 2 && parts[0] === "" && parts[1] === "oky"
    "#,
    ));
}

/// Primitive groups expose one wrapper to inherited proxy traps.
/// The template supplies an unstored name containing a lone surrogate.
#[test]
fn intercepted_primitive_groups() {
    check(String::from(
        r#"
        let wrapper, reads = 0;
        Object.setPrototypeOf(Number.prototype, new Proxy(Object.prototype, {
            get(target, key, receiver) {
                if (key.length !== 3 || key.charCodeAt(1) !== 0xd800) throw 1;
                if (wrapper && receiver !== wrapper) throw 2;
                wrapper = receiver;
                return { toString() {
                    Object.defineProperty(wrapper, 'later', { value: 'Y' });
                    return ++reads;
                }};
            }
        }));
        Reflect.get = function() { throw 3; };
        const re = { flags: '', exec() { return {0: 'x', groups: 42}; } };
        const text = RegExp.prototype[Symbol.replace].call(re, 'x', '$<a\ud800b>-$<later>-$<a\ud800b>');
        text === '1-Y-2' && reads === 2 && wrapper.valueOf() === 42
        "#,
    ));
}

/// Each named substitution performs a fresh protected read. A revoked
/// proxy fails on the next reference, and typed indices follow exotic Get.
#[test]
fn exotic_named_groups() {
    check(String::from(
        r#"
        let groups, reads = 0;
        const pair = Proxy.revocable({}, { get(target, key, receiver) {
            if (receiver !== groups || key !== 'v') throw 1;
            reads++;
            pair.revoke();
            return 'a';
        }});
        const rx = { flags: '', exec() { return {0: 'x', groups}; } };
        const replace = RegExp.prototype[Symbol.replace];
        groups = Object.create(pair.proxy);
        try { replace.call(rx, 'x', '$<v>$<v>'); throw 2; }
        catch(e) { if (!(e instanceof TypeError)) throw e; }
        groups = new Uint8Array([73]);
        const direct = replace.call(rx, 'x', '$<0>/$<-0>/$<01>');
        let keys = '';
        groups = new Proxy(groups, { get(target, key, receiver) {
            keys += key + ',';
            return Reflect.get(target, key, receiver);
        }});
        reads === 1 && direct === '73//' &&
            replace.call(rx, 'x', '$<0>/$<1>') === '73/' && keys === '0,1,'
        "#,
    ));
}
