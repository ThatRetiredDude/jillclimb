//! Observe the realm-local static `RegExp` accessors through the public API.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn check(source: &str) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Every accessor is configurable and non-enumerable. Deleting exposed
/// aliases and replacing the global binding leave retained getters usable.
#[test]
fn initial_descriptors() {
    check(
        r#"
        const C = RegExp;
        const names = ["input","$_","lastMatch","$&","lastParen","$+",
            "leftContext","$`","rightContext","$'","$1","$2","$3","$4","$5","$6","$7","$8","$9"];
        const input = Object.getOwnPropertyDescriptor(C,"input");
        const alias = Object.getOwnPropertyDescriptor(C,"$_");
        for (let i=0; i<names.length; ++i) {
            const key = names[i];
            const d = Object.getOwnPropertyDescriptor(C,key);
            if (!d || !d.configurable || d.enumerable || "writable" in d || "value" in d) throw 1;
            if (typeof d.get !== "function" || d.get.length !== 0 || d.get.name !== "get "+key) throw 2;
            if (i<2) {
                if (typeof d.set !== "function" || d.set.length !== 1 || d.set.name !== "set "+key) throw 3;
            } else if (d.set !== undefined) { throw 4; }
            if (C[key] !== "" || !(delete C[key])) throw 5;
        }
        RegExp = null;
        const done = input.set.call(C, "\uD834");
        done === undefined && input.get.call(C) === "\uD834" &&
          alias.get.call(C) === "\uD834" && !("input" in C) && !("$_" in C)
    "#,
    );
}

/// Only the original constructor may read or write the private state.
/// Receiver checks precede conversion, including on inherited setters.
#[test]
fn original_constructor_required() {
    check(
        r#"
        const input = Object.getOwnPropertyDescriptor(RegExp, "input");
        const match = Object.getOwnPropertyDescriptor(RegExp, "lastMatch");
        if (!input || !match || typeof input.set !== "function" ||
            typeof input.get !== "function" || typeof match.get !== "function") throw 1;
        class Derived extends RegExp {}
        const proxy = new Proxy(RegExp,{});
        const impostors = [null, undefined, {}, Derived, proxy, /z/, RegExp.prototype, 13];
        let caught = 0, converted = 0;
        const value = {toString(){ converted++; return "bad"; }};
        for (let i=0; i<impostors.length; ++i) {
            const target = impostors[i];
            try { input.get.call(target); } catch(e) { if (e instanceof TypeError) ++caught; }
            try { match.get.call(target); } catch(e) { if (e instanceof TypeError) ++caught; }
            try { input.set.call(target,value); } catch(e) { if (e instanceof TypeError) ++caught; }
        }
        try { Derived.$1; } catch(e) { if (e instanceof TypeError) ++caught; }
        try { Derived.$_ = value; } catch(e) { if (e instanceof TypeError) ++caught; }
        RegExp.input === "" && converted === 0 && caught === 3*impostors.length + 2
    "#,
    );
}

/// Setter conversion may suspend, re-enter or throw. A failed outer
/// conversion retains the effects of the successful inner assignment.
#[test]
fn nested_input_conversion() {
    check(
        r#"
        let log = "";
        const marker = {};
        const value = new Proxy({}, {get(t,k,r) {
            if (r !== value || k !== Symbol.toPrimitive) throw 1;
            log += "G";
            return function(h) {
                if (this !== value) throw 2;
                log += h;
                RegExp.$_ = 41;
                throw marker;
            }
        }});
        try { RegExp.input = value; } catch(e) { if (e === marker) log += "T"; }
        try { RegExp.$_ = Symbol(); } catch(e) { if (e instanceof TypeError) log += "S"; }
        const saved = RegExp.input;
        RegExp.$_ = { toString(){ RegExp.input = false; return 42; } };
        saved === "41" && RegExp.input === "42" && RegExp.$_ === "42" && log === "GstringTS"
    "#,
    );
}

/// Recursive guest conversions use explicit frames. Exhaustion stays
/// outside guest catch even when every other quota is disabled.
#[test]
fn recursive_input_conversion() {
    let source = r#"
        let depth = 0;
        const input = { toString() {
            const n = ++depth;
            if (n < 48) RegExp.$_ = input;
            return n;
        }};
        try { RegExp.input = input; } catch(e) {}
        RegExp.input === "1" && depth === 48
    "#;
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            for mut policy in [Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
                policy.set(Resource::Frames, Limit::Finite(16));
                let realm = Realm::new(&Local, &policy);
                assert!(matches!(
                    run(realm.execute(&code)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// All aliases project the original subject in UTF-16 code units. The
/// last group can fall past the ninth capture or outside the whole match.
#[test]
fn aliases_and_capture_spans() {
    check(
        r#"
        const C = RegExp, subject = "\uD800abcdefghi🐛\uDC00";
        if (!/(a)(b)(c)(d)(e)(f)(g)(h)(i)(🐛)/u.test(subject)) throw 1;
        if (C.input !== subject || C.$_ !== subject ||
            C.lastMatch !== "abcdefghi🐛" || C["$&"] !== C.lastMatch ||
            C.lastParen !== "🐛" || C["$+"] !== C.lastParen ||
            C.leftContext !== "\uD800" || C["$\x60"] !== C.leftContext ||
            C.rightContext !== "\uDC00" || C["$'"] !== C.rightContext) throw 2;
        for (let i=1; i<=9; ++i) {
            if (C["$"+i] !== subject[i]) throw 3;
        }
        C.$_ = null;
        const saved = !/x/.test(subject) && C.input === "null" &&
            C.lastParen === "🐛" && C.$9 === "i" && C.leftContext === "\uD800";
        const result = /(?<=(🐛))(b)(?=(🐜))/u.exec("🐛b🐜");
        saved && result.index === 2 && C.input === "🐛b🐜" && C.lastMatch === "b" &&
            C.$1 === "🐛" && C.$2 === "b" && C.$3 === "🐜" && C.$4 === "" &&
            C.lastParen === "🐜" && C.leftContext === "🐛" && C.rightContext === "🐜"
    "#,
    );
}

/// A successful subclass match invalidates the private slots. Mutation,
/// recompilation and input assignment cannot turn the feature back on.
#[test]
fn disabled_history() {
    check(
        r#"
        class Derived extends RegExp {}
        const rx = new Derived("x");
        rx.constructor = RegExp;
        Object.setPrototypeOf(rx, RegExp.prototype);
        if (rx.compile("(y)") !== rx) throw 1;
        if (!/(a)/.test("a") || rx.test("z") || RegExp.$1 !== "a") throw 2;
        if (rx.exec("y")[1] !== "y") throw 3;
        const names = ["input", "$_", "lastMatch", "lastParen", "leftContext",
            "rightContext", "$1", "$9", "$&", "$+", "$\x60", "$'"];
        let caught = 0;
        for (let i=0; i<names.length; ++i) {
            try { RegExp[names[i]]; } catch(e) { if (e instanceof TypeError) ++caught; }
        }
        RegExp.$_ = "replacement";
        if (RegExp.input !== "replacement" || caught !== names.length) throw 4;
        try { RegExp.$1; } catch(e) { if (e instanceof TypeError) ++caught; }
        const ordinary = /12(3)/;
        ordinary.constructor = Derived;
        ordinary.test(123) && caught === names.length + 1 &&
            RegExp.input === "123" && RegExp.$1 === "3" && RegExp.$9 === ""
    "#,
    );
}

/// A conversion can update the match before returning or throwing. A
/// successful outer setter replaces only the input.
#[test]
fn input_assignment_keeps_nested_match() {
    check(
        r#"
        let read = 0;
        const marker = {};
        const v = {toString() {
            ++read;
            if (!/(a)/.test("Xab")) throw 1;
            return 42;
        }};
        RegExp.input = v;
        if (read !== 1 || RegExp.$_ !== "42" || RegExp.$1 !== "a" ||
            RegExp.leftContext !== "X" || RegExp.rightContext !== "b") throw 2;
        let caught = false;
        try {
            RegExp.$_ = {toString() {
                if (!/b(x)?/.test("abc")) throw 3;
                throw marker;
            }};
        } catch(e) { caught = e === marker; }
        caught && RegExp.input === "abc" && RegExp.$1 === "" &&
            RegExp.lastParen === "" && RegExp.lastMatch === "b" &&
            RegExp.leftContext === "a" && RegExp.rightContext === "c"
    "#,
    );
}
