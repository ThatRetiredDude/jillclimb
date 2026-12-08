//! Public executions and the original idle images of buffer and view graphs.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, CompileOptions, Fault, Limit, Policy, Program, Realm, Resource, SnapshotError,
    SnapshotMigrationError, SnapshotMigrationIssue, SnapshotOrigin, SnapshotReader,
    SnapshotSection, Value, compile,
};
use jillclimb_sha256::Sha256;
use jillclimb_snapshot_examples::Output;
use jillclimb_snapshot_history::{Encoding, Fixture, alternate};

const DIRECTORY: &str = "tests/suites/snapshot_history/buffer_fixtures";
const ENCODINGS: [Encoding; 2] = [Encoding::Fixed, Encoding::Varint];

struct Case {
    writers: Vec<u16>,
    name: &'static str,
    jobs: usize,
    setup: Program<Vec<u8>>,
    continuation: Program<Vec<u8>>,
}

impl Case {
    fn load() -> Vec<Self> {
        let script = |source: &str| {
            run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap()
        };
        let mut cases = Vec::new();
        for row in include_str!("cases.tsv").lines() {
            let fields: Vec<_> = row.split('\t').collect();
            let [writers, name, jobs, setup, check] = *fields.as_slice() else {
                panic!("invalid test case")
            };
            let mut selected = Vec::new();
            for writer in writers.split(',') {
                selected.push(writer.parse().unwrap());
            }
            cases.push(Self {
                writers: selected,
                name,
                jobs: jobs.parse().unwrap(),
                setup: script(setup),
                continuation: script(check),
            });
        }
        cases
    }

    fn advance(&self, realm: &Realm<'_, Local>) {
        for _ in 0..self.jobs {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            run(realm.execute(&self.continuation)).unwrap(),
            Value::Boolean(true),
            "{}",
            self.name
        );
    }

    fn historical(&self, fixture: &Fixture<'_>, writer: u16, codec: Encoding) {
        let saved = fixture.checkpoint();
        assert_eq!(saved.budget().used(Resource::Jobs), self.jobs);
        let mut ceiling = Policy::permissive();
        let spent = saved.budget().used(Resource::Fuel);
        assert!(spent > 0);
        ceiling.set(Resource::Fuel, Limit::Finite(spent - 1));
        let mut input = fixture.input(codec);
        let stopped = run(Realm::restore(&Local, &ceiling, &saved, &mut input));
        assert!(matches!(
            stopped,
            Err(SnapshotError::Fault(Fault::Exhausted(Resource::Fuel)))
        ));
        assert_eq!(
            input.read().unwrap(),
            Some(Atom::U32(saved.origin().version().number()))
        );

        // TODO(anp) Require a successful upgrade for each writer once its
        // retained programs and initialized heap can be migrated together.
        let upgrade = fixture.upgrade(codec, |realm| self.advance(realm));
        // The first original V11 primary reaches the heap decoder. Its
        // historical buffer objects still lack an admitted conversion.
        let expected = if writer == 1306 {
            SnapshotSection::Heap
        } else {
            SnapshotSection::Realm
        };
        assert!(
            matches!(upgrade, Err(SnapshotError::Migration(SnapshotMigrationError::Record {
                section, at, issue: SnapshotMigrationIssue::Schema,
            })) if section == expected && at == writer),
            "writer {writer} {} returned {upgrade:?}",
            self.name
        );
    }
}

/// A queued job must regrow the original aliased backing. Fixed, tracking,
/// detached, shared and immutable views retain their individual semantics.
#[test]
fn resumed_views_match_live_execution() {
    for case in Case::load() {
        for policy in [Policy::default(), Policy::permissive()] {
            for codec in ENCODINGS {
                let live = Realm::new(&Local, &policy);
                run(live.execute(&case.setup)).unwrap();
                let mut stream = Output::new(codec);
                let saved = live.snapshot(&mut stream).unwrap();
                assert_eq!(saved.budget().used(Resource::Jobs), case.jobs);
                let resumed =
                    run(Realm::restore(&Local, &policy, &saved, &mut stream.input())).unwrap();
                case.advance(&live);
                case.advance(&resumed);
                let mut expected = Output::new(alternate(codec));
                let mut actual = Output::new(alternate(codec));
                let before = live.snapshot(&mut expected).unwrap();
                let after = resumed.snapshot(&mut actual).unwrap();
                assert!(actual.bytes() == expected.bytes(), "{}", case.name);
                assert_eq!(before.bytes(), after.bytes());
                assert_eq!(after.budget().policy(), &policy);
                for &r in Resource::ALL {
                    assert_eq!(before.budget().used(r), after.budget().used(r));
                }
            }
        }
    }
}

/// Verify both original codecs and authenticated accounting for each writer.
/// Recognizing a backing layout alone cannot authorize a populated restore.
#[test]
fn authentic_realm_inventory_and_admission() {
    let cases = Case::load();
    let mut selected = BTreeSet::new();
    for c in &cases {
        for &writer in &c.writers {
            assert!(selected.insert((writer, c.name)));
        }
    }
    assert_eq!(selected.len(), 8);
    for row in include_str!("versions.tsv").lines().skip(1) {
        let fields: Vec<_> = row.split('\t').collect();
        let [schema, _, ordinal, _, _, _] = *fields.as_slice() else {
            panic!("invalid producer row")
        };
        let writer = ordinal.parse::<u16>().unwrap();
        let origin = SnapshotOrigin::historical(writer).unwrap();
        assert_eq!(schema.parse::<u32>().unwrap(), origin.version().number());
        let dir = Path::new(DIRECTORY).join(ordinal);
        let sums = fs::read_to_string(dir.join("SHA256SUMS")).unwrap();
        let mut remaining = BTreeSet::new();
        for line in sums.lines() {
            assert!(remaining.insert(line));
        }
        assert!(!remaining.is_empty());
        for case in &cases {
            if !case.writers.contains(&writer) {
                continue;
            }
            assert!(selected.remove(&(writer, case.name)));
            let mut read = |suffix: &str| {
                let filename = format!("{}.{suffix}", case.name);
                let bytes = fs::read(dir.join(&filename)).unwrap();
                let mut digest = Sha256::new();
                digest.update(&bytes);
                assert!(remaining.remove(format!("{}  {filename}", digest.finish()).as_str()));
                bytes
            };
            let metadata = String::from_utf8(read("checkpoint")).unwrap();
            let fixed = read("fixed");
            let varint = read("varint");
            let fixture = Fixture::new(writer, &metadata, &fixed, &varint);
            for codec in ENCODINGS {
                case.historical(&fixture, writer, codec);
            }
        }
        assert!(remaining.is_empty());
    }
    assert!(selected.is_empty());
}
