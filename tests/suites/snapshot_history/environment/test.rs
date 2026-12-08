//! Original snapshots of escaped lexical, function and class environments.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, CompileOptions, Fault, Limit, Policy, Realm, Resource, SnapshotError, SnapshotOrigin,
    SnapshotReader, Value, compile,
};
use jillclimb_snapshot_examples::Output;
use jillclimb_snapshot_history::{Encoding, Fixture};

const DIR: &str = "tests/suites/snapshot_history/environment";

fn check_ceiling(fixture: &Fixture<'_>, encoding: Encoding) {
    let saved = fixture.checkpoint();
    for (resource, limit) in [
        (Resource::SnapshotBytes, saved.bytes() - 1),
        (Resource::Fuel, saved.budget().used(Resource::Fuel) - 1),
        (Resource::SnapshotWork, 0),
    ] {
        let mut ceiling = Policy::permissive();
        ceiling.set(resource, Limit::Finite(limit));
        let mut input = fixture.input(encoding);
        assert!(matches!(
            run(Realm::restore(&Local, &ceiling, &saved, &mut input)),
            Err(SnapshotError::Fault(Fault::Exhausted(r))) if r == resource
        ));
        assert_eq!(
            input.read().unwrap(),
            Some(Atom::U32(saved.origin().version().number()))
        );
    }
}

fn check_current(fixture: &Fixture<'_>, setup: &str, check: &str) {
    let policy = fixture.budget().policy();
    let compile_script =
        |source: &str| run(compile(&Local, source, CompileOptions::default(), policy)).unwrap();
    let start = compile_script(setup);
    let advance = compile_script(check);
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        check_ceiling(fixture, encoding);
        let live = Realm::new(&Local, policy);
        assert_eq!(run(live.execute(&start)).unwrap(), Value::Boolean(true));
        let mut image = Output::new(encoding);
        let saved = live.snapshot(&mut image).unwrap();
        let restored = run(Realm::restore(&Local, policy, &saved, &mut image.input())).unwrap();
        for instance in [&live, &restored] {
            assert_eq!(
                run(instance.execute(&advance)).unwrap(),
                Value::Boolean(true)
            );
        }
        let mut uninterrupted = Output::new(encoding);
        let expected = live.snapshot(&mut uninterrupted).unwrap();
        let mut after = Output::new(encoding);
        let actual = restored.snapshot(&mut after).unwrap();
        assert_eq!(actual.origin(), SnapshotOrigin::CURRENT);
        assert_eq!(actual.bytes(), expected.bytes());
        assert_eq!(after.bytes(), uninterrupted.bytes());
        for &resource in Resource::ALL {
            assert_eq!(
                actual.budget().used(resource),
                expected.budget().used(resource)
            );
        }
    }
}

/// Both original codecs must agree. A stricter host policy rejects the
/// historical image before reading it. Live and resumed current executions
/// preserve the same aliases, receivers, private identities and counters.
#[test]
fn escaped_environments() {
    let mut writers = BTreeSet::new();
    for line in include_str!("versions.tsv").lines().skip(1) {
        let row: Vec<_> = line.split('\t').collect();
        let [version, _, writer, _, _, "none"] = *row.as_slice() else {
            panic!("invalid writer record");
        };
        let id = writer.parse().unwrap();
        let origin = SnapshotOrigin::historical(id).unwrap();
        assert_eq!(version.parse::<u32>().unwrap(), origin.version().number());
        assert!(writers.insert(id));
    }
    let mut covered = BTreeSet::new();
    let mut cases = BTreeSet::new();
    for line in include_str!("cases.tsv").lines() {
        let row: Vec<_> = line.split('\t').collect();
        let [ordinals, name, "0", setup, check] = *row.as_slice() else {
            panic!("invalid case record");
        };
        for writer in ordinals.split(',') {
            let id = writer.parse::<u16>().unwrap();
            assert!(writers.contains(&id));
            assert!(cases.insert((id, name)));
            covered.insert(id);
            let path = Path::new(DIR).join(writer).join(name);
            let fixed = fs::read(path.with_extension("fixed")).unwrap();
            let varint = fs::read(path.with_extension("varint")).unwrap();
            let metadata = fs::read_to_string(path.with_extension("checkpoint")).unwrap();
            let fixture = Fixture::new(id, &metadata, &fixed, &varint);
            assert!(fixture.budget().used(Resource::Fuel) > 0);
            assert_eq!(fixture.budget().used(Resource::Jobs), 0);
            check_current(&fixture, setup, check);
        }
    }
    assert_eq!(covered, writers);
    assert_eq!(cases.len(), 7);
}
