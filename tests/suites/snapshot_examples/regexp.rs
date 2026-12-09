//! Preserve `RegExp`, capture and closure identity through both snapshot encodings.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, CompileOptions, Fault, Limit, Policy, Realm, Resource, SnapshotError, SnapshotReader,
    SnapshotWriter, Value, compile,
};

use jillclimb_snapshot_examples::{Encoding, Output};

fn corrupt(source: &Output, encoding: Encoding, name: &str) -> Output {
    let mut atoms = Vec::new();
    let mut input = source.input();
    while let Some(atom) = input.read().unwrap() {
        atoms.push(atom);
    }
    let target: Vec<_> = name.encode_utf16().map(Atom::U16).collect();
    let mut matches = 0;
    for i in 0..atoms.len() {
        if atoms[i..].starts_with(&target) {
            atoms[i] = Atom::U16(u16::from(b'['));
            matches += 1;
        }
    }
    assert_eq!(matches, 1);
    let mut dest = Output::new(encoding);
    for atom in atoms {
        dest.write(atom).unwrap();
    }
    dest
}

/// Recheck original `RegExp` slots after restore and preserve nested aliases.
/// Strict snapshot limits and malformed grammar/flags must reject publication.
#[test]
fn public_roundtrip() {
    let policy = Policy::default();
    let start = run(compile(
        &Local,
        r#"
        const re = new RegExp("(?<bug>🐛+)","yudg");
        const alias = re;
        function matchNext(input) { return alias.exec(input); }
        const m = matchNext("🐛🐛!");
        re.lastIndex === 4 && m.indices.groups.bug === m.indices[1]
    "#,
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let next = run(compile(
        &Local,
        r#"
        const n = matchNext("🐛🐛🐛!");
        re === alias && re.toString() === "/(?<bug>🐛+)/dguy" &&
          m.indices.groups.bug === m.indices[1] && n.groups.bug === "🐛" &&
          n.indices[0][0] === 4 && re.lastIndex === 6 &&
          !re.test("🐛🐛🐛!") && alias.lastIndex === 0
    "#,
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for policy in [policy, Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&start)).unwrap(), Value::Boolean(true));
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            let uninterrupted = run(realm.execute(&next)).unwrap();
            assert_eq!(uninterrupted, Value::Boolean(true));
            for name in ["(?<bug>🐛+)", "yudg"] {
                let bad = corrupt(&output, encoding, name);
                assert!(matches!(
                    run(Realm::restore(
                        &Local,
                        &policy,
                        &checkpoint,
                        &mut bad.input()
                    )),
                    Err(SnapshotError::Invalid)
                ));
            }
            let mut limited = policy.clone();
            limited.set(Resource::SnapshotBytes, Limit::Finite(0));
            assert!(matches!(
                run(Realm::restore(
                    &Local,
                    &limited,
                    &checkpoint,
                    &mut output.input()
                )),
                Err(SnapshotError::Fault(Fault::Exhausted(
                    Resource::SnapshotBytes
                )))
            ));
            for _ in 0..2 {
                let copy = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut output.input(),
                ))
                .unwrap();
                assert_eq!(run(copy.execute(&next)).unwrap(), uninterrupted);
            }
        }
    }
}
