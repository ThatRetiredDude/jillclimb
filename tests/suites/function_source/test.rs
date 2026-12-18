#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

/// A closure keeps its exact function source after both input and program
/// are dropped. Multibyte scalars straddling a chunk boundary stay intact.
#[test]
fn retained_source() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let expected = format!(
        include_str!("cases/retained_source.js.in"),
        "a".repeat(1004)
    );
    let script = format!(
        include_str!("cases/retained_source_2.js.in"),
        expected = expected
    );
    let first = run(compile(&Local, &script, CompileOptions::default(), &policy)).unwrap();
    drop(script);
    run(realm.execute(&first)).unwrap();
    drop(first);
    let second = run(compile(
        &Local,
        include_str!("cases/retained_source.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let Value::String(id) = run(realm.execute(&second)).unwrap() else {
        panic!("expected string");
    };
    realm
        .with_string(id, |units| {
            assert!(units.iter().copied().eq(expected.encode_utf16()))
        })
        .unwrap();
}

/// Native function text uses the original name even after changing the
/// global binding.
#[test]
fn native_source() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let script = run(compile(
        &Local,
        include_str!("cases/native_source.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let Value::String(id) = run(realm.execute(&script)).unwrap() else {
        panic!("expected string");
    };
    realm
        .with_string(id, |units| {
            assert!(
                units
                    .iter()
                    .copied()
                    .eq("function Object() { [native code] }".encode_utf16())
            )
        })
        .unwrap();
}
