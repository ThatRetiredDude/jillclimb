//! `RegExp` symbol methods reached through the public interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

/// Intrinsic hooks select and collect matches, preserve search state and
/// apply substitutions and captured separators through real guest calls.
#[test]
fn symbol_methods() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let script = r#"
            const re = new RegExp("(a)", "ig");
            re.lastIndex = 3;
            const index = re[Symbol.search]("XaAb");
            const restored = re.lastIndex === 3;
            const list = re[Symbol.match]("XaAb");
            const result = re[Symbol.replace]("XaAb", "$1!");
            const parts = re[Symbol.split]("XaAb");
            index === 1 && restored && re.lastIndex === 0 &&
                list[0] === "a" && list[1] === "A" &&
                result === "Xa!A!b" && parts.length === 5 &&
                parts[0] === "X" && parts[1] === "a" &&
                parts[2] === "" && parts[3] === "A" && parts[4] === "b"
        "#;
        let program = run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A replacement of 2^32 code units fails before reserving its output.
/// Native and observable exec both retain their completed match effects.
#[test]
fn unrepresentable_replacement() {
    let policy = Policy::permissive();
    let script = r"
        const text = 'a'.repeat(65536), template = '$&'.repeat(65536);
        const native = /(a+)/g, custom = /(a+)/g;
        custom.exec = function(s) { return RegExp.prototype.exec.call(this, s); };
        function tooLong(search) {
            try { text.replace(search, template); }
            catch (error) { return error instanceof RangeError; }
            return false;
        }
        native.lastIndex = 7;
        tooLong(native) && native.lastIndex === 0 && RegExp.$1 === text &&
            tooLong(custom) && custom.lastIndex === 0 &&
            tooLong(text) && 'a'.replace(/a/, '$&$&') === 'aa'
    ";
    let program = run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Property escapes, identifiers, normalization and casing share Unicode 17.
#[test]
fn unicode_data_version() {
    let policy = Policy::default();
    let script = r"
        let rejected = false;
        try { eval('var \u{2b81e}'); }
        catch (error) { rejected = error instanceof SyntaxError; }
        rejected && /^\p{ID_Start}$/u.test('\u{2b81d}') &&
            !/^\p{ID_Start}$/u.test('\u{2b81e}') &&
            /^\p{Assigned}$/u.test('\u20c1') &&
            /^\p{Unassigned}$/v.test('\u0558') &&
            '\u0558'.normalize('NFKC') === '\u0558' &&
            '\u0277'.toUpperCase() === '\u0277'
    ";
    let program = run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Both surrogate units select the same character for Unicode assertions.
/// Global search advances by that character. Unicode sets fold both
/// property escapes and single-character string alternatives before negation.
#[test]
fn unicode_assertions_and_folded_properties() {
    let script = r#"
        const atStart = /(?!^)/uy;
        atStart.lastIndex = 1;
        const behind = /(?<!^.)/uy;
        behind.lastIndex = 2;
        const scan = /(?<!^.)/ug;
        scan.lastIndex = 1;
        const letters = /^[\p{ASCII}--[z]]+$/iv;
        atStart.exec("🐛") === null && atStart.lastIndex === 0 &&
            behind.exec("a🐛") === null && behind.lastIndex === 0 &&
            scan.exec("a🐛").index === 3 && scan.lastIndex === 3 &&
            /[\q{a}]/iv.test("A") && !/[^\q{a}]/iv.test("A") &&
            /^\p{ASCII}$/iv.test("K") &&
            letters.test("KkK") && !letters.test("KZ")
    "#;
    let program = run(compile(
        &Local,
        script,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A global iterator copies `lastIndex` once, advances by whole Unicode
/// characters after empty matches and remains done on subsequent calls.
#[test]
fn lazy_matches() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let script = r#"
            const re = new RegExp("", "ug");
            re.lastIndex = 1;
            const it = re[Symbol.matchAll]("x🐛");
            re.lastIndex = 7;
            const first = it.next();
            const second = it.next();
            first.done === false && first.value.index === 1 &&
                second.value.index === 3 && it.next().done &&
                it.next().done && re.lastIndex === 7
        "#;
        let program = run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Pattern getters, source and flags conversions and a later compile
/// observe guest code in order. Each creation keeps its own matcher.
#[test]
fn guest_constructor_and_compile() {
    let script = r#"
        let order = "";
        const pattern = {};
        Object.defineProperty(pattern, Symbol.match, {get: function () {
            order += "M"; return true;
        }});
        Object.defineProperty(pattern, "source", {get: function () {
            order += "S"; return {toString: function () { order += "s"; return "x"; }};
        }});
        Object.defineProperty(pattern, "flags", {get: function () {
            order += "F"; return {toString: function () { order += "f"; return "i"; }};
        }});
        const re = new RegExp(pattern);
        const old = re.test("X");
        re.compile({toString: function () { order += "c"; return "y"; }});
        order === "MSFsfc" && old && re.test("y") && !re.test("X")
    "#;
    let program = run(compile(
        &Local,
        script,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A custom exec receives a converted string. A guest exception bypasses
/// remaining operations, and a primitive match result raises a type error.
#[test]
fn guest_exec() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let script = r#"
        let order = "";
        const re = new RegExp("x");
        const input = {toString: function () { order += "i"; return 234; }};
        Object.defineProperty(re, "exec", {get: function () {
            order += "e";
            return function (v) {
                order += "c";
                if (v === "234") return {};
                if (v === "throw") throw 77;
                return false;
            };
        }});
        const hit = re.test(input);
        let thrown = false;
        try { re.test("throw"); } catch (n) { thrown = n === 77; }
        let rejected = false;
        try { re.test(false); } catch (e) { rejected = e instanceof TypeError; }
        hit && thrown && rejected && order === "iececec"
    "#;
    let program = run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// The intrinsic flags getter and stringifier must reflect overrides.
#[test]
fn guest_flag_and_source_getters() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let script = r#"
        const re = new RegExp("a", "g");
        let order = "";
        Object.defineProperty(re, "global", {get: function () { order += "g"; return false; }});
        Object.defineProperty(re, "unicodeSets", {get: function () { order += "v"; return true; }});
        Object.defineProperty(re, "source", {get: function () { order += "s"; return 13; }});
        const flags = re.flags;
        const text = re.toString();
        flags === "v" && text === "/13/v" && order === "gvsgv"
    "#;
    let program = run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Nested guest overrides share the metered frame stack. Exhaustion
/// remains terminal inside guest catch, even from the permissive preset.
#[test]
fn nested_guest_exec() {
    let script = r#"
        const re = new RegExp("7");
        let remaining = 48;
        re.exec = function (s) {
            if (remaining === 0) return RegExp.prototype.exec.call(re, s);
            remaining -= 1;
            if (re.test(s)) return {};
            return null;
        };
        let hit = false;
        try { hit = re.test(7); } catch (e) { hit = false; }
        hit && remaining === 0
    "#;
    let program = run(compile(
        &Local,
        script,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            for mut policy in [Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
                policy.set(Resource::Frames, Limit::Finite(20));
                let realm = Realm::new(&Local, &policy);
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A flags getter may recompile the matcher. Formatting uses the old
/// escaped source and the new flags value, including protected `BigInt` text.
#[test]
fn stringification_preserves_observed_source() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let source = r#"
        const re = new RegExp("x/y");
        BigInt.prototype.toString = function () { throw 123; };
        Object.defineProperty(re, "flags", {get: function () {
            re.compile("z");
            return {toString: function () { return 57n; }};
        }});
        const first = re.toString();
        const second = RegExp.prototype.toString.call({source: 23n, flags: null});
        first === "/x\\/y/57" && second === "/23/null" && re.test("z")
    "#;
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Allocating the derived instance consults its prototype before either
/// string conversion. Replacing the global binding preserves the brand.
#[test]
fn derived_order() {
    let script = r#"
        var Original = RegExp;
        const target = Object.bind(null);
        const proto = Object.create(Original.prototype);
        let trace = "";
        Object.defineProperty(target, "prototype", {get:function(){ trace += "P"; return proto; }});
        const pattern = {
            get [Symbol.match]() { trace += "M"; return true; },
            get source() {
                trace += "S";
                return { toString() { trace += "s"; return "^ab$"; }};
            },
            get flags() {
                trace += "F";
                return { toString() { trace += "f"; return "ig"; }};
            }
        };
        RegExp = null;
        const clone = Reflect.construct(Original, [pattern], target);
        const left = clone.test("AB");
        const right = clone.test("AB");
        let caught;
        const marker = {};
        clone.exec = function() { throw marker; };
        try { clone.test("ab"); } catch (err) { caught = err; }
        trace === "MSFPsf" && caught === marker && left && !right &&
            Object.getPrototypeOf(clone) === proto && clone.flags === "gi" && clone.lastIndex === 0
    "#;
    let program = run(compile(
        &Local,
        script,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}
