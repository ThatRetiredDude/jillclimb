//! String operations through the public compilation and execution interface.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{CompileOptions, ExecutionError, Fault, Policy, Realm, Resource, Value, compile};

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
