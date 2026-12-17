//! Observable regular expression hooks through the public interpreter.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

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

/// Annex B.2.4.1 requires the matcher slot regardless of the constructor.
/// A Proxy has no such slot and must fail before converting the pattern.
#[test]
fn recompile_checks_internal_slot() {
    check(
        r#"
        function Custom() {}
        Custom.prototype = Object.create(RegExp.prototype);
        const rx = Reflect.construct(RegExp, ["a", "i"], Custom);
        rx.lastIndex = 7;
        const same = RegExp.prototype.compile.call(rx, "z", "y") === rx;
        const changed = rx.lastIndex === 0 && rx.sticky && !rx.ignoreCase;
        let caught = false;
        try {
            RegExp.prototype.compile.call(new Proxy(rx, {}), { toString() { throw 1; } });
        } catch (e) { caught = e instanceof TypeError; }
        same && changed && caught && rx.test("z") && rx.lastIndex === 1
    "#,
    );
}

/// Search restores -0 after custom exec but before reading a raw
/// object-valued position. An abrupt exec bypasses the restoration.
#[test]
fn search_effects() {
    check(
        r#"
        let log = "", index = -0, fail = false;
        const token = {};
        const input = { toString() { log += "I"; return "ab"; } };
        const rx = {
            get lastIndex() { log += "R"; return index; },
            set lastIndex(n) { log += 1/n < 0 ? "-" : "+"; index = n; },
            get exec() {
                log += "G";
                return function(s) {
                    if (this !== rx || s !== "ab") throw 42;
                    log += "E"; index = 3;
                    if (fail) throw token;
                    return { get index() { log += "P"; return token; } };
                };
            }
        };
        const search = RegExp.prototype[Symbol.search];
        const result = search.call(rx,input);
        const first = result === token && 1/index < 0 && log === "IR+GER-P";
        log = ""; fail = true;
        let caught = false;
        try { search.call(rx,input); } catch (e) { caught = e === token; }
        first && caught && index === 3 && log === "IR+GE"
    "#,
    );
}

/// String.prototype.matchAll forwards the failed clone's diagnostic even
/// for a named escape that was a literal in the original matcher.
#[test]
fn string_match_all_clone_syntax_error() {
    check(
        r#"
        const rx = /\k<missing>/g;
        Object.defineProperty(rx, "flags", { value: "gu" });
        let error;
        try { "".matchAll(rx); } catch (e) { error = e; }
        error !== {} && error instanceof SyntaxError && error.message === "invalid backreference"
        "#,
    );
}

/// Nested matchAll copies a changed index after subject conversion. The
/// outer search resumes conversion only once, even when valueOf throws.
#[test]
fn nested_subject_conversion() {
    check(
        r#"
        const re = /x/g;
        const marker = {};
        let log = "", fail = false;
        const subject = {
            toString() {
                log += "T";
                const inner = re[Symbol.matchAll]({ toString() {
                    log += "N";
                    re.lastIndex = 1;
                    return "xx";
                }});
                if (inner.next().value.index !== 1 || !inner.next().done) throw 1;
                return {};
            },
            valueOf() {
                log += "V";
                if (fail) throw marker;
                re.lastIndex = -0;
                return "xy";
            }
        };
        Object.defineProperty(re, "exec", { get() {
            log += "E";
            return RegExp.prototype.exec;
        }});
        const found = re[Symbol.search](subject);
        if (found !== 0 || !Object.is(re.lastIndex, -0)) throw 2;
        fail = true;
        let caught = false;
        try { re[Symbol.search](subject); } catch (e) { caught = e === marker; }
        caught && re.lastIndex === 1 && log === "TNVETNV"
    "#,
    );
}

/// Changing flags and exec from an empty result getter preserves the
/// originally observed v advancement and takes the new exec on the next pass.
#[test]
fn live_global_matches() {
    check(
        r#"
        let log = "", count = 0;
        const rx = {
            get flags() { log += "F"; return { toString() { log += "T"; return "?vg"; } }; },
            lastIndex: 9,
            exec(s) {
                if (s !== "🐛" || this.lastIndex !== 0) throw 1;
                log += "A";
                return { get 0() {
                    log += "W";
                    Object.defineProperty(rx,"flags",{ value: "" });
                    rx.exec = second;
                    rx.lastIndex = { valueOf() { log += "N"; return 0.8; } };
                    return "";
                } };
            }
        };
        function second(s) {
            if (s !== "🐛" || this.lastIndex !== 2) throw 2;
            log += "B";
            count++;
            if (count === 1) return {0: 1755};
            return null;
        }
        const a = RegExp.prototype[Symbol.match].call(rx, "🐛");
        a.length === 2 && a[0] === "" && a[1] === "1755" && log === "FTAWNBB"
    "#,
    );
}

/// A bound species changes the source index before the iterator copies
/// it. Finishing an inner step never revives the iterator on outer return.
#[test]
fn reentrant_iterator() {
    check(
        r#"
        let log = "", count = 0, it;
        const custom = {
            exec(s) {
                if (s !== "🐛") throw 1;
                count++; log += "E";
                if (count > 1) return null;
                return hit;
            }
        };
        const hit = {
            get 0() {
                log += "W";
                if (!it.next().done) throw 2;
                custom.lastIndex = 0;
                return "";
            }
        };
        const re = { constructor: {}, get flags() { log += "F"; return "vg"; } };
        function make(src, flags) {
            if (src !== re || flags !== "vg") throw 3;
            log += "C";
            re.lastIndex = { valueOf() { log += "L"; return 4.5; } };
            return custom;
        }
        const all = RegExp.prototype[Symbol.matchAll];
        re.constructor[Symbol.species] = make.bind(null);
        it = all.call(re, "🐛");
        const copied = custom.lastIndex === 4;
        const first = it.next();
        re.constructor[Symbol.species] = () => {};
        let caught = false;
        try { all.call(re, ""); } catch(e) { caught = e instanceof TypeError; }
        copied && !first.done && first.value === hit && it.next().done &&
          caught && custom.lastIndex === 2 && count === 2 && log === "FCLEWE"
    "#,
    );
}

/// Each nested guest call keeps its own converted prefix. Frame
/// exhaustion remains terminal with every other optional limit disabled.
#[test]
fn nested_match_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = r#"
            const match = RegExp.prototype[Symbol.match];
            function nested(level) {
                let n = 0;
                const re = { flags: "g", exec(s) {
                    n++;
                    if (n === 1) return {0: level};
                    if (n === 2) {
                        if (level > 0 && !nested(level - 1)) throw 1;
                        return {0: s};
                    }
                    return null;
                }};
                const a = match.call(re,"!");
                return a.length === 2 && a[0] === "" + level && a[1] === "!";
            }
            let ok = false;
            try { ok = nested(30); } catch (e) {}
            ok
        "#;
            let mut policy = Policy::permissive();
            let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            assert_eq!(
                run(Realm::new(&Local, &policy).execute(&code)).unwrap(),
                Value::Boolean(true)
            );
            policy.set(Resource::Frames, Limit::Finite(15));
            assert!(matches!(
                run(Realm::new(&Local, &policy).execute(&code)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// An override can return an object whose "0" getter must never run for a
/// non-global matcher. A symbol in a flags conversion must stop before exec.
#[test]
fn non_global_result() {
    check(
        r#"
        const result = { get 0() { throw 1; } };
        let flags, n = 0, log = "";
        function make(src, f) {
            if (src !== rx || f !== "71") throw 2;
            log += "C";
            return rx;
        }
        const rx = {
            constructor: { [Symbol.species]: make },
            get flags() {
                log += "F";
                return { toString() { log += "T"; return flags; } };
            },
            exec(s) {
                if (this !== rx || s !== "undefined") throw 3;
                n++;
                return result;
            }
        };
        flags = 71;
        const match = RegExp.prototype[Symbol.match];
        const a = match.call(rx);
        const it = RegExp.prototype[Symbol.matchAll].call(rx);
        const b = it.next();
        flags = Symbol.iterator;
        let caught = false;
        try { match.call(rx); } catch(e) { caught = e instanceof TypeError; }
        n === 2 && a === result && !b.done && b.value === result &&
            it.next().done && caught && log === "FTFTCFT"
    "#,
    );
}

/// Inherited traps see the original receiver. Search restores the
/// position before reading a proxied result even if Reflect is shadowed.
#[test]
fn intercepted_search() {
    check(
        r#"
        const token = {};
        let log = "", index = -0, reject = false;
        const parent = new Proxy({}, {
            get(t, key, receiver) {
                if (key !== "lastIndex" || receiver !== rx) throw 1;
                log += "R";
                return index;
            },
            set(t, key, value, receiver) {
                if (key !== "lastIndex" || receiver !== rx) throw 2;
                log += 1 / value < 0 ? "-" : "+";
                if (reject) return false;
                index = value;
                return true;
            }
        });
        const hit = new Proxy({}, { get(t, key, receiver) {
            if (receiver !== hit || key !== "index") throw 3;
            log += "I";
            return token;
        }});
        const rx = { __proto__: parent, exec(s) {
            log += "E";
            index = 1;
            return hit;
        }};
        Reflect.get = Reflect.set = function () { throw 4; };
        const search = RegExp.prototype[Symbol.search];
        const first = search.call(rx,"ab");
        reject = true;
        let caught = false;
        try { search.call(rx,"ab"); } catch(e) { caught = e instanceof TypeError; }
        first === token && 1/index < 0 && caught && log === "R+ER-IR+"
    "#,
    );
}

/// Interrupted replacement and a lazy iterator retain the original
/// pattern even when the receiver is recompiled by the first callback.
#[test]
fn original_pattern_survives_recompilation() {
    check(
        r#"
        const re = /(q)/ig;
        Object.defineProperty(re, 'source', { get() { throw 1; } });
        const it = 'Qq'.matchAll(re);
        let failed = false;
        try { re.compile('[', 'i'); } catch(e) { failed = e instanceof SyntaxError; }
        if (!failed || 'xQ'.search(re) !== 1) throw 2;
        const out = 'Qq'.replace(re, (match, capture, pos) => {
            if (pos === 0) re.compile('z', 'y');
            return pos + capture;
        });
        out === '0Q1q' && re.exec('z')[0] === 'z' &&
            it.next().value[1] === 'Q' && it.next().value[1] === 'q' && it.next().done
    "#,
    );
}

/// Proxied species selection precedes flags. Iterator publication waits
/// for a successful lastIndex assignment and never repeats the write.
#[test]
fn intercepted_iteration() {
    check(
        r#"
        let log = "", index = 99, reject = false;
        const hit = new Proxy({}, { get(t, k) {
            if (k !== "0") throw 1;
            log += "W"; return "";
        }});
        const matcher = {
            __proto__: new Proxy({}, {
                get(t, k, r) {
                    if (r !== matcher || k !== "lastIndex") throw 2;
                    log += "L"; return index;
                },
                set(t, k, v, r) {
                    if (r !== matcher || k !== "lastIndex") throw 3;
                    log += "S" + v;
                    if (reject) return false;
                    index = v;
                    return true;
                }
            }),
            exec(s) { log += "E"; return hit; }
        };
        function make(obj, flags) {
            if (obj !== rx || flags !== "vg") throw 4;
            log += "M";
            return matcher;
        }
        const ctor = new Proxy({}, { get(t, key, r) {
            if (key !== Symbol.species || r !== ctor) throw 5;
            log += "P"; return make;
        }});
        const rx = {
            __proto__: new Proxy({}, { get(t, key, r) {
                if (key !== "constructor" || r !== rx) throw 6;
                log += "C"; return ctor;
            }}),
            lastIndex: 0,
            get flags() { log += "F"; return "vg"; }
        };
        Reflect.get = Reflect.set = function () { throw 7; };
        const all = RegExp.prototype[Symbol.matchAll];
        const iter = all.call(rx, "🐛");
        const result = iter.next();
        reject = true;
        let caught = false;
        try { all.call(rx, "🐛"); } catch(e) { caught = e instanceof TypeError; }
        !result.done && result.value === hit && caught && index === 2 &&
            log === "CPFMS0EWLS2CPFMS0"
    "#,
    );
}

/// A branded matcher must classify a proxied constructor before reading
/// flags, including after revocation.
#[test]
fn proxy_constructor_selection() {
    check(
        r#"
        const rx = /a/;
        let log = "";
        const candidate = Proxy.revocable(function () {}, {
            construct() { log += "M"; return { exec() { return null; } }; }
        });
        rx.constructor = { [Symbol.species]: candidate.proxy };
        Object.defineProperty(rx, "flags", { get() { log += "F"; return ""; } });
        const all = RegExp.prototype[Symbol.matchAll];
        const ended = all.call(rx,"a").next().done;
        candidate.revoke();
        let first = false, second = false;
        try { all.call(rx,"a"); } catch(e) { first = e instanceof TypeError; }
        rx.constructor[Symbol.species] = new Proxy(() => {}, {});
        try { all.call(rx,"a"); } catch(e) { second = e instanceof TypeError; }
        ended && first && second && log === "FMF"
    "#,
    );
}

/// A zero-width match updates legacy history even without a split.
/// On nonempty input the splitter never tries the terminal position.
#[test]
fn last_split_attempt() {
    check(
        r#"
        const split = RegExp.prototype[Symbol.split];
        const pieces = split.call(/^()|()$/v, "ab");
        const first = RegExp.input === "ab" && RegExp.lastMatch === "" &&
            RegExp.leftContext === "" && RegExp.rightContext === "ab";
        const tail = split.call(/$/, "xy");
        pieces.length === 1 && pieces[0] === "ab" && first &&
            tail.length === 1 && tail[0] === "xy" && RegExp.input === "ab"
        "#,
    );
}

/// Rejected exec writes precede match history. A rejected iterator
/// advance after non-global exec must preserve that successful match.
#[test]
fn readonly_iterator_advance() {
    check(
        r#"
        function step(matcher, guest) {
            const rx = /x/g;
            rx.constructor = { [Symbol.species]: function() { return matcher; } };
            const it = rx[Symbol.matchAll]("q");
            if (guest) matcher.exec = function(text) {
                return RegExp.prototype.exec.call(this, text);
            };
            Object.defineProperty(matcher, "lastIndex", { writable: false });
            if (!/(old)/.test("old")) throw 1;
            for (let i = 0; i < 2; ++i) {
                let caught = false;
                try { it.next(); } catch(e) { caught = e instanceof TypeError; }
                if (!caught || matcher.lastIndex !== 0) throw 2;
            }
            return RegExp.$1;
        }
        step(/(?=(q))/g, false) === "old" && step(/(?=(q))/g, true) === "old" &&
            step(/(?=(q))/, false) === "q" && step(/(?=(q))/, true) === "q"
    "#,
    );
}

/// A failing lastIndex write precedes the legacy history update.
/// Earlier successful matches, including one from coercion, stay visible.
#[test]
fn rejected_index_write_keeps_history() {
    check(
        r#"
        const sticky = /(x)/y;
        const replace = sticky[Symbol.replace];
        if (replace.call(sticky, "x", "y") !== "y") throw 1;
        sticky.lastIndex = 0;
        Object.defineProperty(sticky, "lastIndex", { writable: false });
        if (!/(old)/.test("old")) throw 2;
        let rejected = 0;
        try { sticky.test("x"); } catch(e) { if (e instanceof TypeError) ++rejected; }
        const kept = RegExp.$1 === "old";
        try { replace.call(sticky, "x", "y"); }
        catch(e) { if (e instanceof TypeError) ++rejected; }
        const same = RegExp.$1 === "old";
        const global = /(x)/g;
        global.lastIndex = { valueOf() {
            if (/(inner)/.exec("!inner?")[1] !== "inner") throw 3;
            return 0;
        }};
        Object.defineProperty(global, "lastIndex", { writable: false });
        try { global.exec("x"); } catch(e) { if (e instanceof TypeError) ++rejected; }
        kept && same && rejected === 3 && RegExp.$1 === "inner" &&
            RegExp.input === "!inner?" && RegExp.leftContext === "!"
        "#,
    );
}
