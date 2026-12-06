//! Public replay and framing of real historical idle realms.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, Policy, Realm, Resource, SnapshotOrigin, SnapshotVersion, Value, compile,
};
use jillclimb_snapshot_examples::Output;
use jillclimb_snapshot_history::{Encoding, Fixture};

const DIRECTORY: &str = "tests/suites/snapshot_history/realms";

struct Scenario<'a> {
    writers: &'a str,
    stem: &'a str,
    jobs: usize,
    setup: &'a str,
    check: &'a str,
}

impl<'a> Scenario<'a> {
    fn parse(line: &'a str) -> Self {
        let mut fields = line.split('\t');
        let writers = fields.next().unwrap();
        let stem = fields.next().unwrap();
        let jobs = fields.next().unwrap().parse().unwrap();
        let setup = fields.next().unwrap();
        let check = fields.next().unwrap();
        assert!(fields.next().is_none());
        Self {
            writers,
            stem,
            jobs,
            setup,
            check,
        }
    }

    fn finish(&self, instance: &Realm<'_, Local>) {
        for _ in 0..self.jobs {
            assert!(run(instance.run_next_job()).unwrap());
        }
        assert!(!run(instance.run_next_job()).unwrap());
        let check = run(compile(
            &Local,
            self.check,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap();
        assert_eq!(
            run(instance.execute(&check)).unwrap(),
            Value::Boolean(true),
            "{}",
            self.stem
        );
    }

    fn replay(&self, writer: u16) {
        let path = Path::new(DIRECTORY)
            .join(writer.to_string())
            .join(self.stem);
        let metadata = fs::read_to_string(path.with_extension("checkpoint")).unwrap();
        let fixed = fs::read(path.with_extension("fixed")).unwrap();
        let varint = fs::read(path.with_extension("varint")).unwrap();
        let history = Fixture::new(writer, &metadata, &fixed, &varint);
        let saved = history.checkpoint();
        let budget = history.budget();
        assert_eq!(history.origin(), saved.origin());
        assert_eq!(history.bytes(), saved.bytes());
        assert_eq!(budget.policy(), saved.budget().policy());
        for &resource in Resource::ALL {
            assert_eq!(budget.used(resource), saved.budget().used(resource));
        }
        assert!(budget.used(Resource::Fuel) > 0);
        assert_eq!(budget.used(Resource::Jobs), usize::from(self.jobs != 0));
        let setup = run(compile(
            &Local,
            self.setup,
            CompileOptions::default(),
            budget.policy(),
        ))
        .unwrap();
        let fresh = Realm::new(&Local, budget.policy());
        run(fresh.execute(&setup)).unwrap();
        for codec in [Encoding::Fixed, Encoding::Varint] {
            let mut out = Output::new(codec);
            let modern = fresh.snapshot(&mut out).unwrap();
            let restored = run(Realm::restore(
                &Local,
                budget.policy(),
                &modern,
                &mut out.input(),
            ))
            .unwrap();
            self.finish(&restored);
        }
        self.finish(&fresh);
    }
}

/// The ledger covers every adjacent declared edge, in order. Each origin
/// must have an authentic image, including the format-only build of V5.
#[test]
fn every_origin_has_an_image() {
    let mut versions = include_str!("versions.tsv").lines();
    assert_eq!(
        versions.next().unwrap(),
        "version\tintroduced\twriter\tcommit\tbytecode\toverlay"
    );
    let mut expected = SnapshotVersion::V1;
    let mut origins = Vec::new();
    for line in versions {
        let fields: Vec<_> = line.split('\t').collect();
        let [number, introduced, writer, sha, bytecode, overlay] = *fields.as_slice() else {
            panic!("invalid writer ledger")
        };
        let writer = writer.parse().unwrap();
        assert_eq!(number.parse::<u32>().unwrap(), expected.number());
        assert_eq!(
            SnapshotOrigin::historical(writer).unwrap().version(),
            expected
        );
        for hash in [introduced, sha] {
            assert_eq!(hash.len(), 40);
            assert!(hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
        }
        assert!(bytecode.parse::<u32>().unwrap() > 0);
        assert_eq!(overlay, if writer == 796 { "format" } else { "none" });
        origins.push(writer);
        expected = expected.next().unwrap();
    }
    assert_eq!(expected, SnapshotOrigin::CURRENT.version());
    let mut covered = Vec::new();
    for entry in include_str!("cases.tsv").lines() {
        let case = Scenario::parse(entry);
        for writer in case.writers.split(',') {
            let writer = writer.parse::<u16>().unwrap();
            assert!(origins.contains(&writer));
            if case.stem == "spent" {
                covered.push(writer);
            }
        }
    }
    assert_eq!(origins, covered);
}

/// Original typed data agree across codecs. The same guest steps still
/// produce the historical results live and after a current-format restore.
#[test]
fn historical_scenarios() {
    for entry in include_str!("cases.tsv").lines() {
        let case = Scenario::parse(entry);
        for writer in case.writers.split(',') {
            case.replay(writer.parse().unwrap());
        }
    }
}
