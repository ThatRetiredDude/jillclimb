//! Observable numeric conversions through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Pristine, Realm, Resource,
    Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Explicit conversion rounds to nearest binary64, including ties and
/// overflow. Numeric predicates distinguish coercing and static methods.
#[test]
fn constructor_and_predicates() {
    let policy = Policy::default();
    let pristine = run(Pristine::new(&Local, &policy)).unwrap();
    for source in [
        "Number() === 0 && Number.isNaN(Number(undefined))",
        "Number(9007199254740993n) === 9007199254740992",
        "Number(-9007199254740995n) === -9007199254740996",
        "Number(1n << 1024n) === Infinity",
        "var a = {valueOf: function () { return 42n; }}; new Number(a).valueOf() === 42",
        "var a = {valueOf: function () { throw 42; }}; \
         !Number.isFinite(a) && !Number.isNaN(a) && !Number.isInteger(a) && !Number.isSafeInteger(a)",
        "var a = {valueOf: function () { return '0x2a'; }}; isFinite(a) && !isNaN(a)",
        "try { Number({valueOf: function () { throw 12n; }}) } catch (e) { e === 12n }",
    ] {
        let realm = Realm::from_template(&Local, &policy, &pristine);
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|error| panic!("{source} failed to compile: {error}"));
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// A parser obtains the text primitive before converting the radix.
/// A throwing or Symbol-valued text conversion must skip the radix.
#[test]
fn parser_order() {
    let policy = Policy::default();
    let pristine = run(Pristine::new(&Local, &policy)).unwrap();
    for source in [
        "parseInt(123n, 2) === 1 && Number.parseInt(-123n, 16) === -291",
        "parseInt(9007199254740995n) === 9007199254740996",
        "parseFloat({toString: function () { return -9007199254740993n; }}) === -9007199254740992",
        "var log = 0; var a = {toString: function () { log = 1; return 122n; }}; \
         var b = {valueOf: function () { log = log * 10 + 2; return 3; }}; \
         parseInt(a, b) === 17 && log === 12",
        "var log = 0; var b = {valueOf: function () { log = 1; return 10; }}; \
         try { parseInt(Symbol(), b) } catch (e) { log === 0 && e instanceof TypeError }",
        "var log = 0; var a = {toString: function () { throw 23; }}; \
         var b = {valueOf: function () { log = 1; return 16; }}; \
         try { parseInt(a, b) } catch (e) { log === 0 && e === 23 }",
        "var log = ''; var a = {}; a[Symbol.toPrimitive] = function (hint) { log += hint; return 12n; }; \
         var b = {}; b[Symbol.toPrimitive] = function (hint) { log += hint; return 16; }; \
         parseInt(a, b) === 18 && log === 'stringnumber'",
    ] {
        let realm = Realm::from_template(&Local, &policy, &pristine);
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|error| panic!("{source} failed to compile: {error}"));
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// Only explicit Number conversion accepts an integer. Format methods
/// validate the receiver first and keep an object-supplied count present.
#[test]
fn number_errors() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for (source, kind) in [
        ("isFinite(1n)", ErrorKind::Type),
        (
            "isNaN({valueOf: function () { return 1n; }})",
            ErrorKind::Type,
        ),
        ("Number(Symbol())", ErrorKind::Type),
        ("parseInt(123n, 16n)", ErrorKind::Type),
        (
            "(42).toFixed({valueOf: function () { return 1n; }})",
            ErrorKind::Type,
        ),
        (
            "(42).toString({valueOf: function () { return undefined; }})",
            ErrorKind::Range,
        ),
        (
            "(42).toPrecision({valueOf: function () { return undefined; }})",
            ErrorKind::Range,
        ),
        (
            "Number.prototype.toFixed.call(null, {valueOf: function () { throw 23; }})",
            ErrorKind::Type,
        ),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Err(ExecutionError::Exception(reason)) = run(realm.execute(&program)) else {
            panic!("{source} did not throw");
        };
        assert_eq!(realm.error_kind(reason).unwrap(), Some(kind), "{source}");
    }
}

/// Each nested Number call and conversion hook consumes a guest frame.
/// Quota failure bypasses guest handlers on a fixed small native stack.
#[test]
fn nested_conversions() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = "var i = 120; var a = { valueOf: function () { \
                      i -= 1; if (i === 0) return 1n; return Number(a) + 1; } }; \
                      try { Number(a) } catch (e) { 0 }";
            let mut policy = Policy::permissive();
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            policy.set(Resource::Frames, Limit::Finite(241));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(120.0));
            policy.set(Resource::Frames, Limit::Finite(240));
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

/// Promise jobs can suspend through several native families, propagating
/// either a value or the original thrown object to the next reaction.
#[test]
fn nested_method_jobs() {
    for policy in [Policy::default(), Policy::permissive()] {
        let pristine = run(Pristine::new(&Local, &policy)).unwrap();
        let source = "
            var log = ''; var ok = false; var reason = {};
            var inner = {valueOf: function () { log += 'B'; if (fail) throw reason; return 42; }};
            var outer = {valueOf: function () {
                log += 'N';
                return JSON.parse('2', function (k,v) { log += 'J'; return BigInt(inner); });
            }};
            Promise.resolve(0).then(function () { log += 'P'; return Number(outer); })
                .then(function (n) { ok = !fail && n === 42; },
                      function (e) { ok = fail && e === reason; });
            log === ''";
        let options = CompileOptions::default();
        let start = run(compile(&Local, source, options, &policy)).unwrap();
        let check = run(compile(&Local, "ok && log === 'PNJB'", options, &policy)).unwrap();
        for flag in ["var fail = true;", "var fail = false;"] {
            let toggle = run(compile(&Local, flag, options, &policy)).unwrap();
            let realm = Realm::from_template(&Local, &policy, &pristine);
            run(realm.execute(&toggle)).unwrap();
            assert_eq!(run(realm.execute(&start)).unwrap(), Value::Boolean(true));
            assert!(run(realm.run_next_job()).unwrap());
            assert!(run(realm.run_next_job()).unwrap());
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Number converts before reading the prototype, while Boolean skips
/// primitive conversion. Revocation only prevents primitive fallback.
#[test]
fn intercepted_wrapper_prototypes() {
    let source = "
        Reflect.get=null;
        function check(C, useObject) {
            let trace='', value, error;
            let proto={};
            let input={valueOf(){trace+='n'; return 9007199254740993n}};
            let ctor=Proxy.revocable(function(){}, {get(t,k,r){
                if(k!=='prototype' || r!==ctor.proxy) throw 'wrong lookup';
                trace+='p'; ctor.revoke(); return useObject ? proto : null;
            }});
            try {value=Reflect.construct(C,[input],ctor.proxy)} catch(e){error=e}
            if(trace!==(C===Number?'np':'p')) return false;
            if(!useObject) return error instanceof TypeError;
            return Object.getPrototypeOf(value)===proto
                && C.prototype.valueOf.call(value)===(C===Number?9007199254740992:true);
        }
        check(Number,true) && check(Number,false)
            && check(Boolean,true) && check(Boolean,false)
    ";
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for limits in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &limits);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Both encodings preserve Number slots and their aliases for a pending
/// job. Map keys equate signed zeros and NaNs without changing a boxed
/// negative zero or the original bytes of a signaling NaN.
#[test]
fn restored_number_slots() {
    let source = "
        let verified = false;
        {
            const view = new DataView(new ArrayBuffer(8));
            view.setUint32(0, 0x7ff00001);
            view.setUint32(4, 0x13579bdf);
            const zero = new Number(-0);
            const wide = new Number(2 ** 67);
            const keys = new Map([[view.getFloat64(0), zero], [-0, wide]]);
            const format = Number.prototype.toString;
            delete Number.prototype.toString;
            Object.setPrototypeOf(wide, null);
            Promise.resolve(zero).then(alias => {
                verified = keys.get(NaN) === alias && zero === alias
                    && Object.is(zero.valueOf(), -0) && keys.get(0) === wide
                    && format.call(wide, 27) === '19b5f5f5fpid000'
                    && view.getUint32(0) === 0x7ff00001
                    && view.getUint32(4) === 0x13579bdf;
            });
        }
        verified";
    let options = CompileOptions::default();
    let policy = Policy::default();
    let start = run(compile(&Local, source, options, &policy)).unwrap();
    let check = run(compile(&Local, "verified", options, &policy)).unwrap();
    for limits in [policy, Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &limits);
            assert_eq!(run(realm.execute(&start)).unwrap(), Value::Boolean(false));
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            let restored = run(Realm::restore(
                &Local,
                &limits,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            for instance in [&realm, &restored] {
                assert!(run(instance.run_next_job()).unwrap());
                assert!(!run(instance.run_next_job()).unwrap());
                assert_eq!(run(instance.execute(&check)).unwrap(), Value::Boolean(true));
            }
        }
    }
}
