//! Observable atomic operations in isolated agents and across idle snapshots.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::Barrier;
use std::sync::atomic::{AtomicI64, Ordering};
use std::thread;

use jillclimb_host::{Local, implement_storage, run};
use jillclimb_interpreter::{
    CompileOptions, ExtensionHost, Host, Policy, Program, Realm, Resource, Timeout, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

#[derive(Default)]
struct Clock {
    timer: Timer,
}

impl Host for Clock {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl jillclimb_interpreter::ClockHost<TryReserveError> for Clock {
    type Clock = Timer;

    fn clock(&self) -> &Self::Clock {
        &self.timer
    }
}

#[derive(Default)]
struct Timer(AtomicI64);

impl jillclimb_interpreter::Clock for Timer {
    type Error = TryReserveError;

    async fn utc_millis(&self) -> Result<Option<i64>, Self::Error> {
        Ok(Some(self.0.load(Ordering::Relaxed)))
    }
}

impl ExtensionHost for Clock {}
implement_storage!(Clock; clock);

fn script(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap()
}

/// `NotifyWaiter` resolves promises owned by the notifying agent immediately.
/// Their reactions run in enqueue order, including after an idle restore.
#[test]
fn same_agent_notification_orders_reactions() {
    let setup = script(
        "let storage = new SharedArrayBuffer(16);
         let thin = new Int32Array(storage, 4), wide = new BigInt64Array(storage);
         let trace = [];
         let first = Atomics.waitAsync(wide, 1, 0n).value;
         let second = Atomics.waitAsync(thin, 1, 0).value;
         let e1 = first.then(v => trace.push('one-' + v));
         let e2 = second.then(v => trace.push('two-' + v));
         Promise.resolve().then(() => trace.push('before'));
         let n1 = Atomics.notify(thin, 1, 1);
         Promise.resolve().then(() => trace.push('between'));
         let n2 = Atomics.notify(wide, 1, 1);
         Promise.resolve().then(() => trace.push('after'));
         n1 === 1 && n2 === 1 && trace.length === 0",
    );
    let trace = script("trace.join(',')");
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&Local, &policy);
            assert_eq!(run(live.execute(&setup)).unwrap(), Value::Boolean(true));
            let mut stream = Output::new(encoding);
            let checkpoint = live.snapshot(&mut stream).unwrap();
            assert_eq!(checkpoint.budget().used(Resource::Jobs), 5);
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut stream.input(),
            ))
            .unwrap();
            for realm in [&live, &restored] {
                assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::Idle);
                for _ in 0..5 {
                    assert!(run(realm.run_next_job()).unwrap());
                }
                assert!(!run(realm.run_next_job()).unwrap());
                let Value::String(id) = run(realm.execute(&trace)).unwrap() else {
                    panic!("expected the ordered job trace");
                };
                let observed = realm
                    .with_string(id, |s| String::from_utf16(s).unwrap())
                    .unwrap();
                assert_eq!(observed, "before,one-ok,between,two-ok,after");
            }
        }
    }
}

/// Two threads can run one immutable program with the same host. Without
/// a grant, their guest buffers and atomic sequences remain independent.
#[test]
fn sharing_code_does_not_share_storage() {
    let program = script(
        "let a = new Int32Array(new SharedArrayBuffer(4));
         for (let i = 0; i < 127; ++i) {
             if (Atomics.add(a, 0, 1) !== i) throw i;
         }
         Atomics.load(a, 0)",
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let start = Barrier::new(2);
        let agent = || {
            let realm = Realm::new(&Local, &policy);
            start.wait();
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(127.0));
            thread::current().id()
        };
        thread::scope(|scope| {
            let left = scope.spawn(agent);
            let right = scope.spawn(agent);
            assert_ne!(left.join().unwrap(), right.join().unwrap());
        });
    }
}

/// A notification removes the oldest waiter at that address. Expiry
/// selects the earliest remaining deadline. Each winner queues one reaction,
/// including when the snapshot already contains both ready and pending work.
#[test]
fn interleaved_notifications_and_expiry() {
    let notify = [
        script("Atomics.notify(thin,1,1)"),
        script("Atomics.notify(wide,2,1)"),
    ];
    let trace = script("trace");
    // 14 expires a tie. 70 notifies after the deadline but before expiry is polled.
    for seed in (0..12).chain([14, 70]) {
        let mut state = 0x5eed_cafe_u32 ^ seed;
        let mut draw = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state >> 30
        };
        let [first, second, third, fourth] = std::array::from_fn(|_| i64::from(draw()) + 1);
        let actions: [u32; 8] = std::array::from_fn(|_| draw());
        // IDs 1 and 3 wait at byte 8, IDs 2 and 4 at byte 16.
        let setup = script(&format!(
            "let memory = new SharedArrayBuffer(24), trace = 0;
             let thin = new Int32Array(memory,4), wide = new BigInt64Array(memory);
             function track(wait, id) {{
                 if (!wait.async) throw id;
                 wait.value.then(v => {{
                     trace = 10*trace + id + (v === 'ok' ? 0 : v === 'timed-out' ? 4 : 10000);
                 }});
             }}
             track(Atomics.waitAsync(wide,1,0n,{first}),1);
             track(Atomics.waitAsync(thin,3,0,{second}),2);
             track(Atomics.waitAsync(thin,1,0,{third}),3);
             track(Atomics.waitAsync(wide,2,0n,{fourth}),4);
             Atomics.notify(thin,1,1)"
        ));
        for policy in [Policy::default(), Policy::permissive()] {
            for encoding in [Encoding::Fixed, Encoding::Varint] {
                let clock = Clock::default();
                let live = Realm::new(&clock, &policy);
                assert_eq!(run(live.execute(&setup)).unwrap(), Value::Number(1.0));
                let mut stream = Output::new(encoding);
                let checkpoint = live.snapshot(&mut stream).unwrap();
                assert_eq!(checkpoint.budget().used(Resource::Jobs), 4);
                let saved = run(Realm::restore(
                    &clock,
                    &policy,
                    &checkpoint,
                    &mut stream.input(),
                ))
                .unwrap();
                let realms = [&live, &saved];
                let mut waits = vec![(2, second), (3, third), (4, fourth)];
                let mut expected = 1;
                for (step, action) in (0..).zip(actions.into_iter().chain([2; 4])) {
                    let now = step / 2;
                    clock.timer.0.store(now, Ordering::Relaxed);
                    if action < 2 {
                        let count = if let Some(i) =
                            waits.iter().position(|&(id, _)| (id - 1) % 2 == action)
                        {
                            expected = 10 * expected + waits.remove(i).0;
                            1.0
                        } else {
                            0.0
                        };
                        for realm in realms {
                            let result = run(realm.execute(&notify[action as usize])).unwrap();
                            assert_eq!(result, Value::Number(count), "seed {seed} step {step}");
                        }
                    } else {
                        let next = waits.iter().enumerate().min_by_key(|(_, wait)| wait.1);
                        let outcome = match next {
                            None => Timeout::Idle,
                            Some((_, &(_, at))) if at > now => Timeout::PendingAt(at),
                            Some((i, _)) => {
                                expected = 10 * expected + waits.remove(i).0 + 4;
                                Timeout::Fired
                            }
                        };
                        for realm in realms {
                            assert_eq!(
                                run(realm.poll_timeout()).unwrap(),
                                outcome,
                                "seed {seed} step {step}"
                            );
                        }
                    }
                }
                assert!(waits.is_empty());
                for realm in realms {
                    assert_eq!(run(realm.execute(&trace)).unwrap(), Value::Number(0.0));
                    for _ in 0..4 {
                        assert!(run(realm.run_next_job()).unwrap());
                    }
                    assert!(!run(realm.run_next_job()).unwrap());
                    assert_eq!(
                        run(realm.execute(&trace)).unwrap(),
                        Value::Number(f64::from(expected)),
                        "seed {seed}"
                    );
                }
            }
        }
    }
}
