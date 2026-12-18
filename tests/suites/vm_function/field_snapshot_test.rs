//! Retained field keys and initializer closures in idle realm snapshots.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    Atom, CompileOptions, Limit, Policy, Realm, Resource, SnapshotError, SnapshotReader,
    SnapshotWriter, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Two classes sharing code keep distinct keys and lexical captures after
/// restore. Aliases, field order and metered costs agree with uninterrupted execution.
#[test]
fn retained_definitions() {
    let policy = Policy::default();
    let check = run(compile(
        &Local,
        include_str!("field_snapshot_cases/retained_definitions.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        let source = String::from(include_str!(
            "field_snapshot_cases/retained_definitions_2.js"
        ));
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
        assert!(jillclimb_host::poll(restricted.execute(&check)).is_pending());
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
        include_str!("field_snapshot_cases/incomplete_definition.js"),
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
    let program = run(compile(
        &Local,
        include_str!("field_snapshot_cases/read_n.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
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
    let unrelated = id(include_str!("field_snapshot_cases/malformed_fields.js"));
    let owner = id(include_str!("field_snapshot_cases/malformed_fields_2.js"));
    let other = id(include_str!("field_snapshot_cases/malformed_fields_3.js"));
    let arrow = id(include_str!("field_snapshot_cases/malformed_fields_4.js"));
    let empty = id(include_str!("field_snapshot_cases/malformed_fields_5.js"));
    let scoped = id(include_str!("field_snapshot_cases/malformed_fields_6.js"));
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
        include_str!("field_snapshot_cases/malformed_fields_7.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(restored.execute(&check)).unwrap(), Value::Number(2.0));
}

/// A computed key can create a nested class between two outer fields.
/// Their interleaved definitions retain distinct ordinal sequences and
/// share exact arbitrary-precision values after either snapshot encoding.
#[test]
fn interleaved_classes_with_integer_capture() {
    let limits = Policy::default();
    let compile_script =
        |text: &str| run(compile(&Local, text, CompileOptions::default(), &limits)).unwrap();
    let init = compile_script(include_str!(
        "field_snapshot_cases/interleaved_classes_with_integer_capture.js"
    ));
    let verify = compile_script(include_str!(
        "field_snapshot_cases/interleaved_classes_with_integer_capture_2.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            run(realm.execute(&init)).unwrap();
            let mut data = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut data).unwrap();
            let clone = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut data.input(),
            ))
            .unwrap();
            for r in [&realm, &clone] {
                assert_eq!(run(r.execute(&verify)).unwrap(), Value::Boolean(true));
            }
            let mut left = Output::new(encoding);
            let mut right = Output::new(encoding);
            let a = realm.snapshot(&mut left).unwrap();
            let b = clone.snapshot(&mut right).unwrap();
            for &resource in Resource::ALL {
                assert_eq!(a.budget().used(resource), b.budget().used(resource));
            }
            assert_eq!(left.bytes(), right.bytes());
        }
    }
}

/// An escaped arrow can still bind an uninitialized derived receiver.
/// Both encodings preserve the original new.target and subsequent alias.
#[test]
fn retained_derived_receiver() {
    let policy = Policy::default();
    let plan = [
        include_str!("field_snapshot_cases/retained_derived_receiver.js"),
        include_str!("field_snapshot_cases/retained_derived_receiver_2.js"),
        include_str!("field_snapshot_cases/retained_derived_receiver_3.js"),
    ]
    .map(|source| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap());
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        for policy in [Policy::default(), Policy::permissive()] {
            let original = Realm::new(&Local, &policy);
            run(original.execute(&plan[0])).unwrap();
            for program in &plan[1..] {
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
                    assert_eq!(run(realm.execute(program)).unwrap(), Value::Boolean(true));
                }
                let mut left = Output::new(encoding);
                let mut right = Output::new(encoding);
                let a = original.snapshot(&mut left).unwrap();
                let b = restored.snapshot(&mut right).unwrap();
                assert_eq!(left.bytes(), right.bytes());
                for &resource in Resource::ALL {
                    assert_eq!(a.budget().used(resource), b.budget().used(resource));
                }
            }
        }
    }
}

/// An extracted field arrow keeps the initializer's receiver and home when
/// its source buffer has been dropped and the realm is restored.
#[test]
fn retained_field_super() {
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        let source = String::from(include_str!("field_snapshot_cases/retained_field_super.js"));
        let init = run(compile(&Local, &source, options, &Policy::default())).unwrap();
        drop(source);
        let checks = [
            include_str!("field_snapshot_cases/retained_field_super_2.js"),
            include_str!("field_snapshot_cases/retained_field_super_3.js"),
        ]
        .map(|text| run(compile(&Local, text, options, &Policy::default())).unwrap());
        for policy in [Policy::default(), Policy::permissive()] {
            for encoding in [Encoding::Fixed, Encoding::Varint] {
                let original = Realm::new(&Local, &policy);
                run(original.execute(&init)).unwrap();
                let mut data = Output::new(encoding);
                let checkpoint = original.snapshot(&mut data).unwrap();
                let restored = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut data.input(),
                ))
                .unwrap();
                for realm in [&original, &restored] {
                    for (role, code) in ["instance", "static"].into_iter().zip(&checks) {
                        let result =
                            run(realm.execute(code)).unwrap_or_else(|e| panic!("{role}: {e}"));
                        assert_eq!(result, Value::Boolean(true));
                    }
                }
            }
        }
    }
}
