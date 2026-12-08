//! Tagged template snapshots in the two example encodings.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, CompileOptions, Policy, Realm, Resource, SnapshotError, SnapshotReader,
    SnapshotRecordError, SnapshotWriter, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Restored calls reuse the original template arrays and preserve aliases,
/// lone surrogates and invalid escapes under both encodings.
#[test]
fn tagged_sites() {
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let setup = run(compile(
            &Local,
            r"let id = s => s; let read = () => id`\uD800${42}\xZ`; let a = read(); let raw = a.raw;",
            CompileOptions::default(), &policy,
        )).unwrap();
        let original = Realm::new(&Local, &policy);
        run(original.execute(&setup)).unwrap();
        drop(setup);
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        let check = run(compile(
            &Local,
            r"read() === a && read().raw === raw && a[0] === '\uD800' && a[1] === undefined && raw[1] === '\\xZ' && Object.isFrozen(raw) && (id`\uD800${42}\xZ` !== a)",
            CompileOptions::default(), &policy,
        )).unwrap();
        for realm in [&original, &restored] {
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
        }
        let mut before = Output::new(encoding);
        let mut after = Output::new(encoding);
        let a = original.snapshot(&mut before).unwrap();
        let b = restored.snapshot(&mut after).unwrap();
        assert_eq!(before.bytes(), after.bytes());
        for &resource in Resource::ALL {
            assert_eq!(a.budget().used(resource), b.budget().used(resource));
        }
    }
}

/// Reject forged site coordinates, duplicate arrays, altered text and
/// mutable or cyclic raw properties even when all quotas are disabled.
#[test]
fn invalid_template_records() {
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    let code = run(compile(
        &Local,
        r"let id = s => s; id`\uD800\uD801`; id`second`",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    run(realm.execute(&code)).unwrap();
    let mut output = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut output).unwrap();
    let mut input = output.input();
    let mut atoms = Vec::new();
    while let Some(atom) = input.read().unwrap() {
        atoms.push(atom);
    }
    let records: Vec<_> = atoms
        .windows(4)
        .enumerate()
        .filter_map(|(at, row)| {
            matches!(row, [Atom::U8(8), Atom::U32(0), Atom::U32(_), Atom::U32(_)]).then_some(at)
        })
        .collect();
    let [a, b] = records[..] else {
        panic!("expected two template records")
    };
    let text = atoms
        .windows(2)
        .rposition(|p| p == [Atom::U16(0xd800), Atom::U16(0xd801)])
        .unwrap();
    let raw = atoms
        .windows(11)
        .position(|p| p[0] == Atom::U8(5) && p[1] == atoms[a + 3] && p[9] == Atom::U8(6))
        .unwrap();
    for (at, forged) in [
        (a + 1, Atom::U32(u32::MAX)),
        (a + 2, Atom::U32(0)),
        (a + 3, Atom::U32(u32::MAX)),
        (b + 2, atoms[a + 2]),
        (b + 3, atoms[a + 3]),
        (text, Atom::U16(0xd802)),
        (raw + 5, Atom::U8(1)),
        (raw + 6, Atom::U8(1)),
        (raw + 8, Atom::U8(1)),
        (raw + 10, atoms[a + 3]),
    ] {
        let mut changed = Output::new(Encoding::Varint);
        for (i, &atom) in atoms.iter().enumerate() {
            changed.write(if i == at { forged } else { atom }).unwrap();
        }
        let result = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut changed.input(),
        ));
        if at == a + 1 {
            assert!(matches!(
                result,
                Err(SnapshotError::Record(SnapshotRecordError::Reference))
            ));
        } else {
            assert!(
                matches!(result, Err(SnapshotError::Invalid)),
                "changed atom {at}"
            );
        }
    }
    run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut output.input(),
    ))
    .unwrap();
}
