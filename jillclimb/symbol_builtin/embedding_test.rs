//! Boolean and Symbol operations through public compilation and execution.
#![cfg(test)]
#![forbid(unsafe_code)]

use host::{Local, run};
use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Pristine, Realm, Value, compile,
};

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
