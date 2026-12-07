//! Historical `RegExp` fields, metering and observable match state.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Realm, Resource,
    SnapshotError, SnapshotOrigin, SnapshotReader, Value, compile,
};
use jillclimb_snapshot_examples::Output;
use jillclimb_snapshot_history::{Encoding, Fixture};

const DIRECTORY: &str = "tests/suites/snapshot_history/regexp";
const ENCODINGS: [Encoding; 2] = [Encoding::Fixed, Encoding::Varint];

struct Scenario {
    writers: Vec<u16>,
    name: &'static str,
    setup: &'static str,
    check: &'static str,
}

impl Scenario {
    fn all() -> Vec<Self> {
        let mut scenarios = Vec::new();
        for row in include_str!("cases.tsv").lines() {
            let fields: Vec<_> = row.split('\t').collect();
            let [selected, name, "0", setup, check] = *fields.as_slice() else {
                panic!("unexpected scenario")
            };
            let mut writers = Vec::new();
            for writer in selected.split(',') {
                writers.push(writer.parse().unwrap());
            }
            scenarios.push(Self {
                writers,
                name,
                setup,
                check,
            });
        }
        scenarios
    }

    fn advance(&self, realm: &Realm<'_, Local>) {
        assert!(!run(realm.run_next_job()).unwrap());
        let script = run(compile(
            &Local,
            self.check,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap();
        assert_eq!(
            run(realm.execute(&script)).unwrap(),
            Value::Boolean(true),
            "{}",
            self.name
        );
    }
}

#[derive(Debug, Eq, PartialEq)]
struct Image {
    metadata: String,
    fixed: Vec<u8>,
    varint: Vec<u8>,
}

impl Image {
    fn read(writer: u16, name: &str) -> Self {
        let path = Path::new(DIRECTORY).join(writer.to_string()).join(name);
        Self {
            metadata: fs::read_to_string(path.with_extension("checkpoint")).unwrap(),
            fixed: fs::read(path.with_extension("fixed")).unwrap(),
            varint: fs::read(path.with_extension("varint")).unwrap(),
        }
    }

    fn fixture(&self, writer: u16) -> Fixture<'_> {
        Fixture::new(writer, &self.metadata, &self.fixed, &self.varint)
    }
}

/// The full original images collide before the constructor origin was
/// stored. The very next writer differs only in two swapped object tags.
#[test]
fn constructor_origin_was_lost() {
    let old = Image::read(1297, "canonical");
    assert_eq!(old, Image::read(1297, "alternate"));
    let left = Image::read(1298, "canonical");
    let right = Image::read(1298, "alternate");
    assert_eq!(old.metadata, left.metadata);
    assert_eq!(old.metadata, right.metadata);
    let old = old.fixture(1297);
    let left = left.fixture(1298);
    let right = right.fixture(1298);
    for codec in ENCODINGS {
        let mut saved = old.input(codec);
        let mut canonical = left.input(codec);
        let mut alternate = right.input(codec);
        let mut differences = Vec::new();
        while let Some(before) = saved.read().unwrap() {
            let a = canonical.read().unwrap().unwrap();
            let b = alternate.read().unwrap().unwrap();
            if before != a || before != b {
                differences.push((before, a, b));
            }
        }
        assert!(canonical.read().unwrap().is_none());
        assert!(alternate.read().unwrap().is_none());
        let original = Atom::U8(17);
        let derived = Atom::U8(104);
        assert_eq!(
            differences,
            [(original, original, derived), (original, derived, original)]
        );
    }
}

/// Original observations hold after a live and a current-format replay.
/// Exchanging the construction targets changes the observable legacy state.
#[test]
fn current_executes_every_scenario() {
    let policy = Policy::default();
    let probe = run(compile(
        &Local,
        "RegExp.lastMatch === 'x'",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for scenario in Scenario::all() {
        let setup = run(compile(
            &Local,
            scenario.setup,
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        for encoding in ENCODINGS {
            let live = Realm::new(&Local, &policy);
            run(live.execute(&setup)).unwrap();
            let mut out = Output::new(encoding);
            let saved = live.snapshot(&mut out).unwrap();
            let resumed = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
            for state in [&live, &resumed] {
                scenario.advance(state);
                if scenario.name == "canonical" {
                    let Err(ExecutionError::Exception(thrown)) = run(state.execute(&probe)) else {
                        panic!("derived match must invalidate the legacy getter");
                    };
                    assert_eq!(state.error_kind(thrown).unwrap(), Some(ErrorKind::Type));
                } else if scenario.name == "alternate" {
                    assert_eq!(run(state.execute(&probe)).unwrap(), Value::Boolean(true));
                }
            }
            let mut original = Output::new(encoding);
            let mut replayed = Output::new(encoding);
            let before = live.snapshot(&mut original).unwrap();
            let after = resumed.snapshot(&mut replayed).unwrap();
            assert!(original.bytes() == replayed.bytes(), "{}", scenario.name);
            for &resource in Resource::ALL {
                assert_eq!(
                    before.budget().used(resource),
                    after.budget().used(resource)
                );
            }
        }
    }
}

/// Both encodings, the protected checkpoints and schema ledger agree.
/// A stricter fuel, snapshot byte or work ceiling aborts before the header.
#[test]
fn historical_images_respect_limits() {
    let mut expected = BTreeSet::new();
    for row in include_str!("versions.tsv").lines().skip(1) {
        let fields: Vec<_> = row.split('\t').collect();
        let [number, _, writer, _, _, _] = *fields.as_slice() else {
            panic!("unexpected ledger row")
        };
        let writer = writer.parse().unwrap();
        let origin = SnapshotOrigin::historical(writer).unwrap();
        assert_eq!(origin.version().number(), number.parse::<u32>().unwrap());
        assert!(expected.insert(writer));
    }
    let mut covered = BTreeSet::new();
    for scenario in Scenario::all() {
        for writer in scenario.writers {
            covered.insert(writer);
            let image = Image::read(writer, scenario.name);
            let fixture = image.fixture(writer);
            let checkpoint = fixture.checkpoint();
            let spent = checkpoint.budget().used(Resource::Fuel);
            assert!(spent > 0 && checkpoint.budget().used(Resource::MemoryBytes) > 0);
            for encoding in ENCODINGS {
                for (resource, limit) in [
                    (Resource::Fuel, spent - 1),
                    (Resource::SnapshotBytes, fixture.bytes() - 1),
                    (Resource::SnapshotWork, 0),
                ] {
                    let mut ceiling = Policy::permissive();
                    ceiling.set(resource, Limit::Finite(limit));
                    let mut input = fixture.input(encoding);
                    let result = run(Realm::restore(&Local, &ceiling, &checkpoint, &mut input));
                    assert!(
                        matches!(result, Err(SnapshotError::Fault(Fault::Exhausted(r))) if r == resource)
                    );
                    assert_eq!(
                        input.read().unwrap(),
                        Some(Atom::U32(fixture.origin().version().number()))
                    );
                }
            }
        }
    }
    assert_eq!(covered, expected);
}
