//! Retained field keys and initializer closures in idle realm snapshots.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{
    Atom, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, SnapshotError,
    SnapshotReader, SnapshotWriter, Value, compile,
};
use snapshot_examples::{Encoding, Output};

/// Two classes sharing code keep distinct keys and lexical captures after
/// restore. Aliases, field order and metered costs agree with uninterrupted execution.
#[test]
fn retained_definitions() {
    let policy = Policy::default();
    let check = run(compile(
        &Local,
        r"let a = new A, b = new B;
          before === alias && before[k]() === before && before.index === 1 &&
          a[k]() === a && a[k].name === '[key]' && a['\uD800'] === k &&
          b.b() === b && b['\uD800'] === 'b' && a.index === 2 && b.index === 3",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        let source = String::from(
            r"let k = Symbol('key'), n = 0;
              let make = key => class { [key] = () => this; ['\uD800'] = key; index = ++n }
              let A = make(k), B = make('b');
              let before = new A, alias = before;",
        );
        let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
        drop(source);
        run(original.execute(&program)).unwrap();
        drop(program);
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for realm in [&original, &restored] {
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
        }
        let mut a = Output::new(encoding);
        let mut b = Output::new(encoding);
        let left = original.snapshot(&mut a).unwrap();
        let right = restored.snapshot(&mut b).unwrap();
        assert_eq!(a.bytes(), b.bytes());
        for &resource in Resource::ALL {
            assert_eq!(left.budget().used(resource), right.budget().used(resource));
        }
        let mut tighter = Policy::permissive();
        tighter.set(
            Resource::Fuel,
            Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
        );
        let restricted = run(Realm::restore(
            &Local,
            &tighter,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert!(matches!(
            run(restricted.execute(&check)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
        ));
    }
}

/// An abrupt computed key can leave a partial field list from an
/// unpublished class. Its earlier observable effects survive restore.
#[test]
fn incomplete_definition() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        "let n=0; try { class C { [++n] = 0; [missing] = 1 } } catch (e) { n += 2 }",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    run(realm.execute(&program)).unwrap();
    let mut out = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let restored = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let program = run(compile(&Local, "n", CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(restored.execute(&program)).unwrap(), Value::Number(3.0));
}

/// Reject invalid links, non-keys, another scope, reused initializers,
/// wrong function roles and a constructor without the required ordinal.
#[test]
fn malformed_fields() {
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    let id = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Value::Object(id) = run(realm.execute(&program)).unwrap() else {
            panic!("expected object")
        };
        id.index()
    };
    let unrelated = id("let unrelated=class { x }; unrelated");
    let owner = id(
        "let other, arrow=()=>0, empty=class {}, scoped=class S { x };
         let C=class { [(other=()=>1,'a')]=1; b=2 }; C",
    );
    let other = id("other");
    let arrow = id("arrow");
    let empty = id("empty");
    let scoped = id("scoped");
    let mut out = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let mut input = out.input();
    let mut atoms = Vec::new();
    while let Some(atom) = input.read().unwrap() {
        atoms.push(atom);
    }
    let mut fields = Vec::new();
    for (i, group) in atoms.windows(5).enumerate() {
        if let [
            Atom::U8(12),
            Atom::U32(class),
            Atom::U8(5),
            Atom::U32(_),
            Atom::U32(initializer),
        ] = group
            && *class == owner
        {
            fields.push((i, *initializer));
        }
    }
    let [(first, init), (second, _)] = fields.as_slice() else {
        panic!("expected two field records")
    };
    for (index, replacement) in [
        (first + 1, Atom::U32(unrelated)),
        (first + 1, Atom::U32(arrow)),
        (first + 1, Atom::U32(empty)),
        (first + 1, Atom::U32(scoped)),
        (first + 2, Atom::U8(6)),
        (first + 3, Atom::U32(owner)),
        (first + 4, Atom::U32(other)),
        (first + 4, Atom::U32(u32::MAX)),
        (second + 4, Atom::U32(*init)),
    ] {
        let mut bad = Output::new(Encoding::Varint);
        for (i, atom) in atoms.iter().enumerate() {
            bad.write(if i == index { replacement } else { *atom })
                .unwrap();
        }
        assert!(
            matches!(
                run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut bad.input()
                )),
                Err(SnapshotError::Invalid)
            ),
            "record atom {index} replaced with {replacement:?}"
        );
    }
    let restored = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let check = run(compile(
        &Local,
        "(new C).b",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(restored.execute(&check)).unwrap(), Value::Number(2.0));
}
