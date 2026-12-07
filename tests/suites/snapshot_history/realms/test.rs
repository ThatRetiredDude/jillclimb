//! Public replay and framing of real historical idle realms.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, SnapshotError,
    SnapshotMigrationError, SnapshotOrigin, SnapshotReader, SnapshotVersion, SnapshotWriter, Value,
    compile,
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
            Self::check_admission(&history, codec);
            // TODO(anp) Also replay initialized heaps when historical intrinsic
            // identities and retained functions can be upgraded.
            if self.stem == "spent" {
                self.check_spent_limits(&history, codec);
                self.upgrade(&history, codec);
            }
        }
        self.finish(&fresh);
    }

    fn upgrade(&self, history: &Fixture<'_>, codec: Encoding) {
        let policy = Policy::permissive();
        let upgraded = run(Realm::restore(
            &Local,
            &policy,
            &history.checkpoint(),
            &mut history.input(codec),
        ))
        .unwrap();
        let mut current = Output::new(codec);
        let saved = upgraded.snapshot(&mut current).unwrap();
        assert_eq!(saved.origin(), SnapshotOrigin::CURRENT);
        assert_eq!(saved.budget().policy(), history.budget().policy());
        for &resource in Resource::ALL {
            if resource != Resource::MemoryBytes || history.budget().used(resource) == 0 {
                assert_eq!(
                    saved.budget().used(resource),
                    history.budget().used(resource)
                );
            }
        }
        let resumed = run(Realm::restore(
            &Local,
            &policy,
            &saved,
            &mut current.input(),
        ))
        .unwrap();
        self.finish(&upgraded);
        self.finish(&resumed);
        let mut first = Output::new(codec);
        let before = upgraded.snapshot(&mut first).unwrap();
        let mut second = Output::new(codec);
        let after = resumed.snapshot(&mut second).unwrap();
        assert_eq!(first.bytes(), second.bytes());
        for &resource in Resource::ALL {
            assert_eq!(
                before.budget().used(resource),
                after.budget().used(resource)
            );
        }
    }

    fn check_admission(history: &Fixture<'_>, codec: Encoding) {
        let checkpoint = history.checkpoint();
        let spent = history.budget().used(Resource::Fuel);
        let version = history.origin().version();
        let steps = std::iter::successors(version.next(), |v| v.next()).count();
        for (resource, ceiling) in [
            (Resource::Fuel, spent - 1),
            (Resource::SnapshotBytes, history.bytes() - 1),
            (Resource::SnapshotWork, steps),
        ] {
            let mut policy = Policy::permissive();
            policy.set(resource, Limit::Finite(ceiling));
            let mut input = history.input(codec);
            let result = run(Realm::restore(&Local, &policy, &checkpoint, &mut input));
            assert!(
                matches!(result, Err(SnapshotError::Fault(Fault::Exhausted(r))) if r == resource)
            );
            if resource != Resource::SnapshotWork {
                assert_eq!(input.read().unwrap(), Some(Atom::U32(version.number())));
            }
        }
        // No skipped, future or current schema can substitute for this producer.
        for forged in [
            6,
            7,
            10,
            u32::MAX,
            SnapshotOrigin::CURRENT.version().number(),
        ] {
            let mut image = Output::new(codec);
            image.write(Atom::U32(forged)).unwrap();
            let result = run(Realm::restore(
                &Local,
                &Policy::permissive(),
                &checkpoint,
                &mut image.input(),
            ));
            assert!(matches!(
                result,
                Err(SnapshotError::Migration(SnapshotMigrationError::HeaderMismatch { expected }))
                    if expected == version
            ));
        }
    }

    fn check_spent_limits(&self, history: &Fixture<'_>, codec: Encoding) {
        let checkpoint = history.checkpoint();
        let spent = history.budget().used(Resource::Fuel);
        assert_eq!(history.budget().used(Resource::MemoryBytes), 0);
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(spent));
        let exhausted = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut history.input(codec),
        ))
        .unwrap();
        // The new checkpoint must carry the *stricter* ceiling even when
        // the next host changes codec and asks for unlimited execution.
        let other = match codec {
            Encoding::Fixed => Encoding::Varint,
            Encoding::Varint => Encoding::Fixed,
        };
        let mut out = Output::new(other);
        let restricted = exhausted.snapshot(&mut out).unwrap();
        assert_eq!(restricted.budget().used(Resource::Fuel), spent);
        assert_eq!(
            restricted.budget().policy().limit(Resource::Fuel),
            Limit::Finite(spent)
        );
        let resumed = run(Realm::restore(
            &Local,
            &Policy::permissive(),
            &restricted,
            &mut out.input(),
        ))
        .unwrap();
        let script = run(compile(
            &Local,
            self.check,
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        for instance in [&exhausted, &resumed] {
            assert!(matches!(
                run(instance.execute(&script)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
            ));
        }

        // The historical size fits exactly but the additional current
        // fields do not. A failed export must leave the idle realm usable.
        assert!(restricted.bytes() > history.bytes());
        let mut policy = Policy::permissive();
        policy.set(Resource::SnapshotBytes, Limit::Finite(history.bytes()));
        let bounded = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut history.input(codec),
        ))
        .unwrap();
        assert!(matches!(
            bounded.snapshot(&mut Output::new(other)),
            Err(SnapshotError::Fault(Fault::Exhausted(
                Resource::SnapshotBytes
            )))
        ));
        self.finish(&bounded);
    }
}

/// The ledger covers every adjacent declared edge, in order. Additional
/// writers within a schema must agree on its introduction and have images.
#[test]
fn every_origin_has_an_image() {
    let mut versions = include_str!("versions.tsv").lines();
    assert_eq!(
        versions.next().unwrap(),
        "version\tintroduced\twriter\tcommit\tbytecode\toverlay"
    );
    let mut expected = SnapshotVersion::V1;
    let mut previous = None;
    let mut origins = Vec::new();
    for line in versions {
        let fields: Vec<_> = line.split('\t').collect();
        let [number, introduced, writer, sha, bytecode, overlay] = *fields.as_slice() else {
            panic!("invalid writer ledger")
        };
        let writer = writer.parse::<u16>().unwrap();
        let version = SnapshotOrigin::historical(writer).unwrap().version();
        assert_eq!(number.parse::<u32>().unwrap(), version.number());
        if previous != Some((version, introduced)) {
            assert_eq!(version, expected);
            expected = version.next().unwrap();
            previous = Some((version, introduced));
        }
        for hash in [introduced, sha] {
            assert_eq!(hash.len(), 40);
            assert!(hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
        }
        assert!(bytecode.parse::<u32>().unwrap() > 0);
        assert_eq!(overlay, if writer == 796 { "format" } else { "none" });
        origins.push(writer);
    }
    assert!(origins.windows(2).all(|pair| pair[0] < pair[1]));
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

/// Every receipt preserves old counters and rejects a forged header or
/// insufficient budget. No-heap realms must also upgrade and execute.
#[test]
fn historical_scenarios() {
    for entry in include_str!("cases.tsv").lines() {
        let case = Scenario::parse(entry);
        for writer in case.writers.split(',') {
            case.replay(writer.parse().unwrap());
        }
    }
}
