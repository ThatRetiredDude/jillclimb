//! Queued Promise jobs, authentic writer checkpoints and guest observations.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;
use std::pin::pin;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, Budget, Checkpoint, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm,
    Resource, SnapshotError, SnapshotOrigin, SnapshotReader, Value, compile,
};
use jillclimb_snapshot_examples::Output;
use jillclimb_snapshot_history::{Encoding, Fixture};

const DATA: &str = "tests/suites/snapshot_history/jobs/data";
const OBSERVE: &str = "let observed, rejected=false; \
    task.then(x=>{observed=x;},x=>{observed=x; rejected=true;});";

struct Case {
    name: &'static str,
    warm: usize,
    ready: usize,
    steps: usize,
    setup: &'static str,
    check: &'static str,
}

impl Case {
    fn all() -> impl Iterator<Item = Self> {
        include_str!("cases.tsv").lines().map(|line| {
            let [name, warm, ready, steps, setup, check] = fields(line);
            Self {
                name,
                warm: warm.parse().unwrap(),
                ready: ready.parse().unwrap(),
                steps: steps.parse().unwrap(),
                setup,
                check,
            }
        })
    }

    fn start(&self, policy: &Policy) -> Realm<'static, Local> {
        let realm = Realm::new(&Local, policy);
        assert!(matches!(
            evaluate(&realm, self.setup, policy),
            Value::Object(_)
        ));
        for _ in 0..self.warm {
            assert!(run(pin!(realm.run_next_job())).unwrap());
        }
        realm
    }

    /// Compare an uninterrupted execution with an independently restored one.
    /// Keep the observer out of the queue until the original reactions drain.
    fn replay(
        &self,
        live: &Realm<'_, Local>,
        saved: &Realm<'_, Local>,
        policy: &Policy,
        mut codec: Encoding,
    ) -> (Checkpoint, Checkpoint) {
        let mut resumed = restart(saved, policy, codec);
        for _ in 0..self.steps {
            assert!(run(pin!(live.run_next_job())).unwrap(), "{}", self.name);
            assert!(run(pin!(resumed.run_next_job())).unwrap(), "{}", self.name);
            codec = alternate(codec);
            resumed = restart(&resumed, policy, codec);
        }
        for realm in [live, &resumed] {
            assert!(!run(pin!(realm.run_next_job())).unwrap(), "{}", self.name);
            evaluate(realm, OBSERVE, policy);
        }
        resumed = restart(&resumed, policy, alternate(codec));
        self.observe(live, policy);
        self.observe(&resumed, policy);
        let before = live.snapshot(&mut Output::new(codec)).unwrap();
        let after = resumed.snapshot(&mut Output::new(codec)).unwrap();
        assert_eq!(before.budget().used(Resource::Jobs), 0);
        assert_eq!(after.budget().used(Resource::Jobs), 0);
        (before, after)
    }

    fn observe(&self, realm: &Realm<'_, Local>, policy: &Policy) {
        assert!(run(pin!(realm.run_next_job())).unwrap(), "{}", self.name);
        assert!(!run(pin!(realm.run_next_job())).unwrap(), "{}", self.name);
        assert_eq!(
            evaluate(realm, self.check, policy),
            Value::Boolean(true),
            "{}",
            self.name
        );
    }
}

struct Counted<R> {
    input: R,
    reads: usize,
}

impl<R: SnapshotReader> SnapshotReader for Counted<R> {
    type Error = R::Error;

    fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
        self.reads += 1;
        self.input.read()
    }
}

fn fields<const N: usize>(line: &'static str) -> [&'static str; N] {
    let mut parts = line.split('\t');
    let row = std::array::from_fn(|_| parts.next().unwrap());
    assert!(parts.next().is_none());
    row
}

fn alternate(codec: Encoding) -> Encoding {
    match codec {
        Encoding::Fixed => Encoding::Varint,
        Encoding::Varint => Encoding::Fixed,
    }
}

fn evaluate(realm: &Realm<'_, Local>, source: &str, policy: &Policy) -> Value {
    let program = run(pin!(compile(
        &Local,
        source,
        CompileOptions::default(),
        policy
    )))
    .unwrap();
    run(pin!(realm.execute(&program))).unwrap()
}

fn check_usage(left: &Budget, right: &Budget) {
    assert_eq!(left.policy(), right.policy());
    for &resource in Resource::ALL {
        assert_eq!(left.used(resource), right.used(resource), "{resource:?}");
    }
}

/// Each real upgrade must fit within the work budget before the decoder
/// touches the first section. Spent fuel and image size bind even earlier.
fn check_admission(fixture: &Fixture<'_>, trusted: &Checkpoint, encoding: Encoding) {
    let fuel = fixture.budget().used(Resource::Fuel);
    let mut ceiling = Policy::permissive();
    ceiling.set(Resource::Fuel, Limit::Finite(fuel));
    ceiling.set(Resource::SnapshotBytes, Limit::Finite(fixture.bytes()));
    let expect = |resource, limit, reads| {
        let mut policy = ceiling.clone();
        policy.set(resource, Limit::Finite(limit));
        let mut reader = Counted {
            input: fixture.input(encoding),
            reads: 0,
        };
        assert!(matches!(
            run(pin!(Realm::restore(&Local, &policy, trusted, &mut reader))),
            Err(SnapshotError::Fault(Fault::Exhausted(actual))) if actual == resource
        ));
        assert_eq!(reader.reads, reads);
    };
    expect(Resource::Fuel, fuel - 1, 0);
    expect(Resource::SnapshotBytes, fixture.bytes() - 1, 0);
    expect(Resource::SnapshotWork, 0, 0);

    let mut from = fixture.origin().version();
    let mut work = 1;
    while let Some(next) = from.next() {
        assert!(from < next);
        expect(Resource::SnapshotWork, work, 1);
        from = next;
        work += 1;
    }
    assert_eq!(from, SnapshotOrigin::CURRENT.version());
    expect(Resource::SnapshotWork, work, 1);
    expect(Resource::SnapshotWork, work + 1, 2);
    check_usage(fixture.budget(), trusted.budget());
}

fn restart(realm: &Realm<'_, Local>, policy: &Policy, encoding: Encoding) -> Realm<'static, Local> {
    let mut data = Output::new(encoding);
    let cp = realm.snapshot(&mut data).unwrap();
    assert_eq!(cp.origin(), SnapshotOrigin::CURRENT);
    assert_eq!(
        data.input().read().unwrap(),
        Some(Atom::U32(cp.origin().version().number()))
    );
    let ready = cp.budget().used(Resource::Jobs);
    if ready > 0 {
        let mut tight = Policy::permissive();
        tight.set(Resource::Jobs, Limit::Finite(ready - 1));
        assert!(matches!(
            run(pin!(Realm::restore(&Local, &tight, &cp, &mut data.input()))),
            Err(SnapshotError::Fault(Fault::Exhausted(Resource::Jobs)))
        ));
        // Exactly spent fuel admits the snapshot but cannot run a queued job.
        tight.set(Resource::Jobs, Limit::Unlimited);
        tight.set(
            Resource::Fuel,
            Limit::Finite(cp.budget().used(Resource::Fuel)),
        );
        let exhausted = run(pin!(Realm::restore(&Local, &tight, &cp, &mut data.input()))).unwrap();
        assert!(matches!(
            run(pin!(exhausted.run_next_job())),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
        ));
    }
    let resumed = run(pin!(Realm::restore(&Local, policy, &cp, &mut data.input()))).unwrap();
    let mut again = Output::new(encoding);
    let saved = resumed.snapshot(&mut again).unwrap();
    check_usage(saved.budget(), cp.budget());
    assert_eq!(again.bytes(), data.bytes());
    resumed
}

/// Interrupt every job boundary, switching codecs as the guest creates new
/// reactions. Compare final aliases, completion order and all policy charges.
#[test]
fn current_jobs_survive_each_cut() {
    for case in Case::all() {
        for policy in [Policy::default(), Policy::permissive()] {
            let live = case.start(&policy);
            let cp = live.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
            assert_eq!(cp.budget().used(Resource::Jobs), case.ready);
            let (before, after) = case.replay(&live, &live, &policy, Encoding::Fixed);
            check_usage(before.budget(), after.budget());
        }
    }
}

/// Historical streams cannot select their own upgrade. Without an explicitly
/// bound historical writer, a current checkpoint must reject each old header.
#[test]
fn jobs_require_historical_provenance() {
    let mut seen = std::collections::BTreeSet::new();
    for line in include_str!("writers.tsv").lines() {
        let [writer, sha, root, _bytecode, names] = fields(line);
        assert_eq!(sha.len(), 40);
        for name in names.split(',') {
            assert!(seen.insert((writer, name)));
            let case = Case::all().find(|case| case.name == name).unwrap();
            let path = format!("{DATA}/{writer}-{name}");
            let fixed = fs::read(format!("{path}.fixed")).unwrap();
            let varint = fs::read(format!("{path}.varint")).unwrap();
            for policy in ["default", "open"] {
                let metadata = fs::read_to_string(format!("{path}.{policy}")).unwrap();
                let fixture = Fixture::new(writer.parse().unwrap(), &metadata, &fixed, &varint);
                assert_eq!(
                    fixture.origin().version().number(),
                    root.parse::<u32>().unwrap()
                );
                assert_eq!(fixture.budget().used(Resource::Jobs), case.ready);
                assert!(fixture.budget().used(Resource::Fuel) > 0);
                let trusted = fixture.checkpoint();
                check_usage(fixture.budget(), trusted.budget());
                let wrong =
                    Checkpoint::from_trusted_parts(&Local, fixture.budget(), fixture.bytes())
                        .unwrap();
                for encoding in [Encoding::Fixed, Encoding::Varint] {
                    check_admission(&fixture, &trusted, encoding);
                    assert!(matches!(
                        run(pin!(Realm::restore(
                            &Local,
                            &Policy::permissive(),
                            &wrong,
                            &mut fixture.input(encoding)
                        ))),
                        Err(SnapshotError::Version)
                    ));
                }
            }
        }
    }
    assert_eq!(seen.len(), 18);
    assert_eq!(fs::read_dir(DATA).unwrap().count(), seen.len() * 4);
}
