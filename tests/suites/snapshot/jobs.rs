//! Preserve queued promise reactions and guest usage across repeated restores.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::pin::pin;

use jillclimb::{
    Budget, CapturedCheckpoint, CompileOptions, Fault, Limit, Policy, Realm, Resource,
    SnapshotError, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

const OBSERVE: &str = include_str!("jobs_cases/observe.js");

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
        include_str!("jobs.tsv").lines().map(|line| {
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

    /// Compact both realms on the same schedule so their metered scans
    /// visit the same slots. Only the second realm goes through restore.
    fn replay(
        &self,
        live: &Realm<'_, Local>,
        policy: &Policy,
        mut codec: Encoding,
    ) -> (CapturedCheckpoint, CapturedCheckpoint) {
        let mut resumed = restart(live, policy, codec);
        for _ in 0..self.steps {
            assert!(run(pin!(live.run_next_job())).unwrap(), "{}", self.name);
            assert!(run(pin!(resumed.run_next_job())).unwrap(), "{}", self.name);
            codec = alternate(codec);
            live.snapshot(&mut Output::new(codec)).unwrap();
            resumed = restart(&resumed, policy, codec);
        }
        for realm in [live, &resumed] {
            assert!(!run(pin!(realm.run_next_job())).unwrap(), "{}", self.name);
            evaluate(realm, OBSERVE, policy);
        }
        live.snapshot(&mut Output::new(alternate(codec))).unwrap();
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
        // Exactly spent fuel admits the snapshot but cannot run a queued job.
        tight.set(Resource::Jobs, Limit::Unlimited);
        tight.set(
            Resource::Fuel,
            Limit::Finite(cp.budget().used(Resource::Fuel)),
        );
        let exhausted = run(pin!(Realm::restore(&Local, &tight, &cp, &mut data.input()))).unwrap();
        assert!(jillclimb_host::poll(exhausted.run_next_job()).is_pending());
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
            let (before, after) = case.replay(&live, &policy, Encoding::Fixed);
            check_usage(before.budget(), after.budget());
        }
    }
}
