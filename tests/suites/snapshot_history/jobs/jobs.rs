//! Queued Promise jobs, authentic writer checkpoints and guest observations.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;
use std::pin::pin;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Budget, Checkpoint, CompileOptions, Fault, Limit, Policy, Realm, Resource, SnapshotError,
    Value, compile,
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

    fn observe(&self, realm: &Realm<'_, Local>, policy: &Policy) {
        assert!(!run(pin!(realm.run_next_job())).unwrap(), "{}", self.name);
        evaluate(realm, OBSERVE, policy);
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

fn fields<const N: usize>(line: &'static str) -> [&'static str; N] {
    let mut parts = line.split('\t');
    let row = std::array::from_fn(|_| parts.next().unwrap());
    assert!(parts.next().is_none());
    row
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

fn restart(realm: &Realm<'_, Local>, policy: &Policy, encoding: Encoding) -> Realm<'static, Local> {
    let mut data = Output::new(encoding);
    let cp = realm.snapshot(&mut data).unwrap();
    let ready = cp.budget().used(Resource::Jobs);
    if ready > 0 {
        let mut tight = Policy::permissive();
        tight.set(Resource::Jobs, Limit::Finite(ready - 1));
        assert!(matches!(
            run(pin!(Realm::restore(&Local, &tight, &cp, &mut data.input()))),
            Err(SnapshotError::Fault(Fault::Exhausted(Resource::Jobs)))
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
            let mut resumed = restart(&live, &policy, Encoding::Fixed);
            for step in 0..case.steps {
                assert!(run(pin!(live.run_next_job())).unwrap());
                assert!(run(pin!(resumed.run_next_job())).unwrap());
                let encoding = if step % 2 == 0 {
                    Encoding::Varint
                } else {
                    Encoding::Fixed
                };
                resumed = restart(&resumed, &policy, encoding);
            }
            case.observe(&live, &policy);
            case.observe(&resumed, &policy);
            let before = live.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
            let after = resumed.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
            check_usage(before.budget(), after.budget());
            assert_eq!(after.budget().used(Resource::Jobs), 0);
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
