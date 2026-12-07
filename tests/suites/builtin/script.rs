//! Observable callback effects through public script execution.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

/// Nested native conversions retain the original arguments. Both realms
/// look up the same registry key and evaluate the search offset last.
#[test]
fn nested_calls() {
    let policy = Policy::default();
    let source = r#"
        let trace = "";
        const key = {
            toString() {
                trace += "s";
                return encodeURIComponent({ toString() { trace += "u"; return "a b"; } });
            }
        };
        const array = new Array(Symbol.for("a%20b"), 9);
        const offset = { valueOf() { trace += "i"; return 0; } };
        const position = array.indexOf(Symbol.for(key), offset);
        position === 0 && trace === "sui" && Array.isArray(array)
    "#;
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A guest throw leaves the outer callback once and preserves identity
/// across array iteration, string conversion and native exception unwinding.
#[test]
fn nested_throw() {
    let policy = Policy::default();
    let source = r#"
        const reason = {};
        const source = { toString() { throw reason; } };
        let count = 0, caught;
        function visit(entry) {
            count += 1;
            return decodeURI(entry);
        }
        try { Array.of(source, "next").forEach(visit); }
        catch (e) { caught = e; }
        caught === reason && count === 1
    "#;
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// The original `Symbol.hasInstance` method skips the bound receiver's
/// override and delegates to its target after evaluating forwarded arguments.
#[test]
fn forwarded_instance() {
    let policy = Policy::default();
    let source = r#"
        let trace = "";
        const reason = {};
        const method = Function.prototype[Symbol.hasInstance];
        function target(){}
        const bound = target.bind(null);
        Object.defineProperty(bound, Symbol.hasInstance, { get() { throw 99; } });
        Object.defineProperty(target, Symbol.hasInstance, {
            get() {
                trace += "g";
                return function(value) {
                    if (this !== target) throw 98;
                    trace += value;
                    if (value === 2) throw reason;
                    return value;
                };
            }
        });
        const one = method.call(bound, 1);
        const zero = method.apply(bound, {
            get length() { trace += "l"; return 1; },
            get 0() { trace += "i"; return 0; }
        });
        let caught;
        try { method.call(bound, 2); } catch(e) { caught = e; }
        one && !zero && caught === reason && trace === "g1lig0g2"
    "#;
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Bound comparators and format functions retain their brands across
/// nested calls with unrelated receivers.
#[test]
fn mixed_intl_callbacks() {
    let policy = Policy::default();
    let source = r#"
        const date = Intl.DateTimeFormat("en", { timeZone: "UTC", year: "numeric" });
        const number = Intl.NumberFormat("en", { useGrouping: false });
        const compare = Intl.Collator("en", { numeric: true }).compare;
        let trace = "";
        const a = {
            toString() {
                trace += "a";
                return date.format.call(number, { valueOf() { trace += "d"; return 0; } });
            }
        };
        const b = {
            toString() {
                trace += "b";
                return number.format.call(date, { valueOf() { trace += "n"; return 20; } });
            }
        };
        compare.call(number, a, b) > 0 && trace === "adbn"
    "#;
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Alternating cached and ordinary Intl calls keep separate continuations
/// on the guest stack and cannot catch a frame quota.
#[test]
fn nested_names() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = r#"
                const names = new Intl.DisplayNames("en", { type: "region" });
                const compare = new Intl.Collator("en").compare;
                let calls = 0;
                function name(n) {
                    return names.of({ toString() {
                        calls += 1;
                        if (n > 0 && compare({ toString() { return name(n - 1); } }, "Canada"))
                            throw 1;
                        return "CA";
                    } });
                }
                try { name(40) === "Canada" && calls === 41; } catch (e) { false; }
            "#;
            let policy = Policy::default();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            for policy in [policy, Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            }
            let mut limited = Policy::permissive();
            limited.set(Resource::Frames, Limit::Finite(24));
            let realm = Realm::new(&Local, &limited);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Fresh regular expression instances preserve captures, update the
/// global match position and reset it after an unsuccessful match.
#[test]
fn regexp_state() {
    let policy = Policy::default();
    let source = r#"
        const re = new RegExp("(ab)", "g");
        const hit = re.exec("xabab");
        hit[0] === "ab" && hit[1] === "ab" && hit.index === 1 &&
          re.lastIndex === 3 && re.test("xabab") && re.lastIndex === 5 &&
          !re.test("xabab") && re.lastIndex === 0
    "#;
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Locale option getters and Boolean prototype access both run guest
/// code with the original receiver and resume the correct native frame.
#[test]
fn constructor_getters() {
    let policy = Policy::default();
    let source = r#"
        let log = "";
        const locale = new Intl.Locale("de-DE", {
            get hourCycle() { log += "l"; return "h12"; }
        });
        function Target() {}
        const C = Target.bind(null);
        const prototype = {};
        Object.defineProperty(C, "prototype", {
            get: function() { if (this === C) log += "b"; return prototype; }
        });
        const wrapper = Reflect.construct(Boolean, [1], C);
        log === "lb" && Reflect.get(locale, "language") === "de"
          && Reflect.get(locale, "hourCycle") === "h12"
          && locale.language === "de" && locale.hourCycle === "h12"
          && Object.getPrototypeOf(wrapper) === prototype
          && Boolean.prototype.valueOf.call(wrapper)
    "#;
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// A derived Segmenter reads its prototype before locales, options,
/// input and index. An index inside a surrogate pair names the whole segment.
#[test]
fn segmenter_callbacks() {
    let policy = Policy::default();
    let source = r#"
        let effects = "";
        const target = Object.bind(null);
        const proto = Object.create(Intl.Segmenter.prototype);
        Object.defineProperty(target, "prototype", {
            get() { effects += "P"; return proto; }
        });
        const locales = {
            get length() { effects += "L"; return 1; },
            get 0() { effects += "T"; return { toString() { effects += "t"; return "en"; } }; }
        };
        const opts = {
            get localeMatcher() { effects += "M"; return "lookup"; },
            get granularity() { return { toString() { effects += "G"; return "grapheme"; } }; }
        };
        const instance = Reflect.construct(Intl.Segmenter, [locales, opts], target);
        const segments = instance.segment({ toString() { effects += "S"; return "a🌷"; } });
        const hit = segments.containing({ valueOf() { effects += "I"; return 2; } });
        const reason = {};
        let caught;
        try { segments.containing({ valueOf() { throw reason; } }); }
        catch (e) { caught = e; }
        effects === "PLTtMGSI" && caught === reason && Object.getPrototypeOf(instance) === proto &&
            hit.segment === "🌷" && hit.input === "a🌷" && hit.index === 1 &&
            segments.containing(0).segment === "a"
    "#;
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Nested index conversions consume metered guest frames. A guest catch
/// cannot turn exhaustion into a normal result.
#[test]
fn nested_indices() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = r#"
                const ranges = new Intl.Segmenter().segment("ab");
                function index(n) {
                    if (!n) return 1;
                    return ranges.containing({ valueOf() { return index(n - 1); } }).index;
                }
                try { index(64) === 1; } catch (e) { false; }
            "#;
            let policy = Policy::default();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            for policy in [policy, Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            }
            let mut limited = Policy::permissive();
            limited.set(Resource::Frames, Limit::Finite(24));
            let realm = Realm::new(&Local, &limited);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// setUTCMonth captures the previous time before converting the month.
/// The generic toJSON then gets and calls toISOString on its receiver.
#[test]
fn date_callbacks() {
    let policy = Policy::default();
    let source = r#"
        let log = "";
        const d = new Date(0);
        const month = { valueOf() {
            d.setTime(86400000);
            log += "m";
            return 1;
        }};
        const stored = d.setUTCMonth(month);
        const o = {
            valueOf() { log += "v"; return 1; },
            get toISOString() {
                log += "g";
                return function() { if (this === o) log += "i"; return d; };
            }
        };
        const value = Date.prototype.toJSON.call(o);
        value === d && stored === 2678400000 && d.getUTCDate() === 1 && log === "mvgi"
    "#;
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}
