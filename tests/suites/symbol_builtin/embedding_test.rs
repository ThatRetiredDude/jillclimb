//! Boolean and Symbol operations through public compilation and execution.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Pristine, Realm, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source}: {error}"))
}

/// Registered keys persist across evaluations. Compiled code and a pristine
/// template can be shared without sharing mutable guest properties.
#[test]
fn symbol_keys_in_isolated_realms() {
    let policy = Policy::default();
    let template = run(Pristine::new(&Local, &policy)).unwrap();
    let left = Realm::from_template(&Local, &policy, &template);
    let right = Realm::from_template(&Local, &policy, &template);
    let program = {
        let source = String::from("let bag={}; bag[Symbol.for('s')] = 1; bag");
        run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap()
    };
    for realm in [&left, &right] {
        assert!(matches!(
            run(realm.execute(&program)).unwrap(),
            Value::Object(_)
        ));
    }
    drop(program);
    assert_eq!(eval(&left, "bag[Symbol.for('s')] = 2"), Value::Number(2.0));
    assert_eq!(eval(&left, "bag[Symbol('s')]"), Value::Undefined);
    assert_eq!(eval(&left, "bag[Symbol.for('s')]"), Value::Number(2.0));
    assert_eq!(eval(&right, "bag[Symbol.for('s')]"), Value::Number(1.0));
}

/// Prototype methods retain wrapper branding. Primitive descriptions and
/// registered keys preserve their exact UTF-16 code units.
#[test]
fn primitive_operations() {
    let realm = Realm::new(&Local, &Policy::default());
    for source in [
        "Boolean(new Boolean(false))",
        "Boolean(Symbol())",
        "(new Boolean(1)).toString() === 'true'",
        "Boolean.prototype.valueOf() === false",
        "Symbol.for() === Symbol.for('undefined')",
        "Symbol.keyFor(Symbol.iterator) === undefined",
        "Symbol.keyFor(Symbol.for('\\ud800')) === '\\ud800'",
        "Symbol('x') !== Symbol('x')",
    ] {
        assert_eq!(eval(&realm, source), Value::Boolean(true), "{source}");
    }
    let Value::String(id) = eval(&realm, "Symbol('\\ud800').toString()") else {
        panic!("expected text")
    };
    realm
        .with_string(id, |text| {
            assert_eq!(text, [83, 121, 109, 98, 111, 108, 40, 0xd800, 41])
        })
        .unwrap();
}

/// A primitive `BigInt` keeps every digit despite guest edits to its prototype.
/// Registry lookup must see symbols installed during key conversion.
#[test]
fn bigint_descriptions_and_registry_reentry() {
    let policy = Policy::default();
    let template = run(Pristine::new(&Local, &policy)).unwrap();
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        let source = "
            let n=-9007199254740993n;
            let key='-9007199254740993';
            let nested;
            let count=0;
            BigInt.prototype.toString=function(){throw 7};
            let symbol=Symbol.for({toString(){
                count+=1;
                nested=Symbol.for(key);
                return n
            }});
            symbol===nested && count===1 && Symbol.keyFor(symbol)===key
                && Symbol(n).description===key && Symbol.for(0n)===Symbol.for('0')";
        let realm = Realm::from_template(&Local, &policy, &template);
        let program = run(compile(&Local, source, options, &policy)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Invalid inputs report intrinsic guest exceptions, and the realm remains
/// usable after each throw.
#[test]
fn invalid_symbol_operations() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for source in [
        "new Symbol()",
        "Symbol.keyFor(1)",
        "Symbol.for(Symbol.iterator)",
        "Symbol.prototype.toString()",
        "let detached=Boolean.prototype.valueOf; detached()",
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Err(ExecutionError::Exception(thrown)) = run(realm.execute(&program)) else {
            panic!("expected a thrown value for {source}");
        };
        assert_eq!(realm.error_kind(thrown).unwrap(), Some(ErrorKind::Type));
    }
    assert_eq!(eval(&realm, "Boolean(false)"), Value::Boolean(false));
}

/// A queued reaction, a boxed key and a closure keep the same unique symbol
/// across restore. The registry key with the same description stays distinct.
#[test]
fn restored_symbol_keys() {
    let source = r"
        let check = (() => {
            const name = '\uDC00';
            const local = Symbol(name);
            const global = Symbol.for(name);
            const box = Object(local);
            const record = { [global]: box, [Symbol.toStringTag]: name };
            Promise.resolve(local).then(key => { record[key] = Symbol.for(name); });
            return changed => {
                const keys = Object.getOwnPropertySymbols(record);
                return Symbol.keyFor(local) === undefined && local.description === name
                    && keys[0] === Symbol.for(name) && Symbol.keyFor(global) === name
                    && keys[1] === Symbol.toStringTag && record[keys[1]] === name
                    && record[global].valueOf() === local && global !== local
                    && (changed
                        ? keys.length === 3 && keys[2] === local && record[box] === global
                        : keys.length === 2 && !(box in record));
            };
        })();
        check(false)";
    let policy = Policy::default();
    let original = Realm::new(&Local, &policy);
    assert_eq!(eval(&original, source), Value::Boolean(true));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut encoded = Output::new(encoding);
        let checkpoint = original.snapshot(&mut encoded).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut encoded.input(),
        ))
        .unwrap();
        assert_eq!(eval(&restored, "check(false)"), Value::Boolean(true));
        assert!(run(restored.run_next_job()).unwrap());
        assert_eq!(eval(&restored, "check(true)"), Value::Boolean(true));
        assert!(!run(restored.run_next_job()).unwrap());
        assert_eq!(eval(&original, "check(false)"), Value::Boolean(true));
    }
    assert!(run(original.run_next_job()).unwrap());
    assert_eq!(eval(&original, "check(true)"), Value::Boolean(true));
}

/// Discarding the result of `Symbol.for` still runs `ToString` on its key.
/// Returning a symbol from that hook throws after the observable effect.
#[test]
fn discarded_registry_lookup() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = "
        let trace = '';
        const key = {
            [Symbol.toPrimitive](hint) {
                trace += hint;
                return Symbol.iterator;
            }
        };
        try { Symbol.for(key); }
        catch (error) { if (error instanceof TypeError) trace += '!'; }
        trace === 'string!'";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// A symbol's description does not determine its registry membership or
/// eligibility as a weak key, even when it names a well-known symbol.
#[test]
fn restored_registry_membership() {
    let policy = Policy::default();
    let original = Realm::new(&Local, &policy);
    eval(
        &original,
        "
        const absent = Symbol(), empty = Symbol(''), blank = Symbol.for('');
        const known = Symbol.iterator, local = Symbol(known.description);
        const registered = Symbol.for(known.description);
        const weak = new WeakMap([[known, absent], [local, empty]]);
        ",
    );
    let check = "
        let rejected = false;
        try { weak.set(registered, blank); }
        catch (e) { rejected = e instanceof TypeError; }
        rejected && !weak.has(registered) && known === Symbol.iterator
            && local.description === known.description
            && Symbol.keyFor(known) === undefined && Symbol.keyFor(local) === undefined
            && Symbol.keyFor(registered) === known.description
            && registered === Symbol.for(local.description)
            && weak.get(known) === absent && absent.description === undefined
            && weak.get(local) === empty && empty.description === ''
            && Symbol.keyFor(empty) === undefined && Symbol.keyFor(blank) === ''
            && blank === Symbol.for(empty.description)
    ";
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut out = Output::new(encoding);
        let checkpoint = original.snapshot(&mut out).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut out.input(),
        ))
        .unwrap();
        assert_eq!(eval(&restored, check), Value::Boolean(true));
    }
    assert_eq!(eval(&original, check), Value::Boolean(true));
}

/// Registering fresh property names fits the default fuel budget even
/// when many unrelated heap entries predate each name.
#[test]
fn many_registered_names() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = r"
        const prefix = '\uDC00' + 'label/', data = Object.create(null);
        for (let n = 0; n < 1024; ++n) data[Symbol.for(prefix + n)] = n;
        const keys = Object.getOwnPropertySymbols(new Proxy(data, {}));
        keys.length === 1024 && keys[0] === Symbol.for(prefix + 0)
            && data[keys[512]] === 512 && keys[1023] === Symbol.for(prefix + 1023)
            && Symbol.keyFor(keys[512]) === prefix + 512
    ";
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}
