//! Explicit single-agent schedules through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::{Future, pending};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb::{
    Capability, CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Limit, Policy, Program,
    Realm, Resource, SnapshotError, Timeout, Value, compile,
};
use jillclimb_host::{Local, implement_storage, run};
use jillclimb_snapshot_examples::{Encoding, Output};

const EDGE: i64 = 8_640_000_000_000_000;

#[derive(Default)]
struct Clock {
    timer: Timer,
    cancelled: AtomicBool,
}

impl Host for Clock {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl jillclimb::ClockHost<TryReserveError> for Clock {
    type Clock = Timer;

    fn clock(&self) -> &Self::Clock {
        &self.timer
    }
}

#[derive(Default)]
struct Timer {
    now: AtomicI64,
    reads: AtomicUsize,
    blocked: AtomicBool,
}

impl jillclimb::Clock for Timer {
    type Error = TryReserveError;

    async fn utc_millis(&self) -> Result<Option<i64>, Self::Error> {
        self.reads.fetch_add(1, Relaxed);
        if self.blocked.load(Relaxed) {
            pending::<()>().await;
        }
        Ok(Some(self.now.load(Relaxed)))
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

/// Notify wins until the host actually polls. A positive subnormal delay
/// still queues a job. Equal deadlines expire in registration order.
#[test]
fn deadlines_and_notifications() {
    let setup = script(include_str!("timer_cases/deadlines_and_notifications.js"));
    let notify = script(include_str!("timer_cases/deadlines_and_notifications_2.js"));
    let result = script(include_str!("timer_cases/deadlines_and_notifications_3.js"));
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Jobs, Limit::Finite(3));
        let host = Clock::default();
        let realm = Realm::new(&host, &policy);
        let start = EDGE - 100;
        host.timer.now.store(start, Relaxed);
        assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::Idle);
        assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Boolean(true));
        assert_eq!(host.timer.reads.load(Relaxed), 3);
        for now in [start, start, start - 1] {
            host.timer.now.store(now, Relaxed);
            assert_eq!(
                run(realm.poll_timeout()).unwrap(),
                Timeout::PendingAt(start + 1)
            );
            assert!(!run(realm.run_next_job()).unwrap());
        }
        host.timer.now.store(start + 1, Relaxed);
        assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::Fired);
        assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::Fired);
        assert_eq!(
            run(realm.poll_timeout()).unwrap(),
            Timeout::PendingAt(start + 6)
        );
        let reads = host.timer.reads.load(Relaxed);
        host.timer.now.store(EDGE, Relaxed);
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(run(realm.execute(&notify)).unwrap(), Value::Boolean(true));
        assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::Idle);
        for _ in 0..3 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(run(realm.execute(&result)).unwrap(), Value::Boolean(true));
        assert_eq!(host.timer.reads.load(Relaxed), reads);
    }
}

/// Restore preserves absolute deadlines and the live job charge. It
/// cannot grant a clock, move a deadline, or increase a tighter quota.
#[test]
fn round_trip_and_rebind() {
    let setup = script(include_str!("timer_cases/round_trip_and_rebind.js"));
    let notify = script(include_str!("timer_cases/round_trip_and_rebind_2.js"));
    let ok = script(include_str!("timer_cases/round_trip_and_rebind_3.js"));
    let expired = script(include_str!("timer_cases/round_trip_and_rebind_4.js"));
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Jobs, Limit::Finite(1));
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let host = Clock::default();
            host.timer.now.store(-5, Relaxed);
            let live = Realm::new(&host, &policy);
            run(live.execute(&setup)).unwrap();
            let mut stream = Output::new(encoding);
            let checkpoint = live.snapshot(&mut stream).unwrap();
            assert_eq!(checkpoint.budget().used(Resource::Jobs), 1);

            let mut tighter = policy.clone();
            tighter.set(Resource::Jobs, Limit::Finite(0));
            assert!(matches!(
                run(Realm::restore(
                    &Local,
                    &tighter,
                    &checkpoint,
                    &mut stream.input()
                )),
                Err(SnapshotError::Fault(Fault::Exhausted(Resource::Jobs)))
            ));
            let denied = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut stream.input(),
            ))
            .unwrap();
            assert!(matches!(
                run(denied.poll_timeout()),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::Clock
                )))
            ));
            assert_eq!(run(denied.execute(&notify)).unwrap(), Value::Boolean(true));
            assert!(run(denied.run_next_job()).unwrap());
            assert_eq!(run(denied.execute(&ok)).unwrap(), Value::Boolean(true));

            let second = Clock::default();
            let restored = run(Realm::restore(
                &second,
                &policy,
                &checkpoint,
                &mut stream.input(),
            ))
            .unwrap();
            assert_eq!(second.timer.reads.load(Relaxed), 0);
            for (realm, clock) in [(&live, &host), (&restored, &second)] {
                clock.timer.now.store(-3, Relaxed);
                assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::PendingAt(-2));
                clock.timer.now.store(-2, Relaxed);
                assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::Fired);
                assert!(run(realm.run_next_job()).unwrap());
                assert!(!run(realm.run_next_job()).unwrap());
                assert_eq!(run(realm.execute(&expired)).unwrap(), Value::Boolean(true));
            }
            let mut original = Output::new(encoding);
            let mut resumed = Output::new(encoding);
            let left = live.snapshot(&mut original).unwrap();
            let right = restored.snapshot(&mut resumed).unwrap();
            assert_eq!(original.bytes(), resumed.bytes());
            assert_eq!(left.budget().used(Resource::Jobs), 0);
            for &resource in Resource::ALL {
                assert_eq!(left.budget().used(resource), right.budget().used(resource));
            }
        }
    }
}

/// Overflow never causes an early wake. Even an unreachable finite timer
/// is a job until notification, and job exhaustion bypasses guest catch.
#[test]
fn outside_clock_range() {
    let setup = script(include_str!("timer_cases/outside_clock_range.js"));
    let notify = script(include_str!("timer_cases/outside_clock_range_2.js"));
    for mut policy in [Policy::default(), Policy::permissive()] {
        let host = Clock::default();
        policy.set(Resource::Jobs, Limit::Finite(0));
        assert!(matches!(
            run(Realm::new(&host, &policy).execute(&setup)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
        ));
        assert_eq!(host.timer.reads.load(Relaxed), 0);
        policy.set(Resource::Jobs, Limit::Finite(1));
        for start in [-EDGE, EDGE] {
            host.timer.now.store(start, Relaxed);
            let realm = Realm::new(&host, &policy);
            assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Boolean(true));
            host.timer.now.store(EDGE, Relaxed);
            assert_eq!(
                run(realm.poll_timeout()).unwrap(),
                Timeout::PendingAt(i64::MAX)
            );
            assert_eq!(run(realm.execute(&notify)).unwrap(), Value::Number(1.0));
            assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::Idle);
            assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Dropping a clean clock poll preserves the timer. Cancellation stops the realm.
#[test]
fn suspended_clock_poll() {
    let setup = script(include_str!("timer_cases/suspended_clock_poll.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        let mut cx = Context::from_waker(Waker::noop());
        for cancel in [false, true] {
            let host = Clock::default();
            let realm = Realm::new(&host, &policy);
            run(realm.execute(&setup)).unwrap();
            host.timer.now.store(1, Relaxed);
            host.timer.blocked.store(true, Relaxed);
            let mut stream = Output::new(Encoding::Varint);
            {
                let mut sample = pin!(realm.poll_timeout());
                assert!(sample.as_mut().poll(&mut cx).is_pending());
                assert!(matches!(
                    run(realm.poll_timeout()),
                    Err(ExecutionError::Busy)
                ));
                assert!(matches!(
                    realm.snapshot(&mut stream),
                    Err(SnapshotError::Busy)
                ));
                if cancel {
                    host.cancelled.store(true, Relaxed);
                    assert!(matches!(
                        sample.as_mut().poll(&mut cx),
                        Poll::Ready(Err(ExecutionError::Fault(Fault::Cancelled)))
                    ));
                }
            }
            host.timer.blocked.store(false, Relaxed);
            if cancel {
                host.cancelled.store(false, Relaxed);
                assert!(matches!(
                    run(realm.poll_timeout()),
                    Err(ExecutionError::Fault(Fault::Cancelled))
                ));
            } else {
                let saved = realm.snapshot(&mut stream).unwrap();
                assert_eq!(saved.budget().used(Resource::Jobs), 1);
                assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::Fired);
                assert!(run(realm.run_next_job()).unwrap());
                assert_eq!(
                    run(realm.execute(&script(include_str!(
                        "timer_cases/suspended_clock_poll_2.js"
                    ))))
                    .unwrap(),
                    Value::Boolean(true)
                );
            }
        }
    }
}

/// After restore, deadlines on either side of the Unix epoch still
/// fire in chronological order. A late handler joins the ready queue.
#[test]
fn timers_cross_the_epoch() {
    let setup = script(include_str!("timer_cases/timers_cross_the_epoch.js"));
    let attach = script(include_str!("timer_cases/timers_cross_the_epoch_2.js"));
    let check = script(include_str!("timer_cases/timers_cross_the_epoch_3.js"));
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Jobs, Limit::Finite(3));
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let host = Clock::default();
            host.timer.now.store(-2, Relaxed);
            let live = Realm::new(&host, &policy);
            run(live.execute(&setup)).unwrap();
            let mut stream = Output::new(encoding);
            let checkpoint = live.snapshot(&mut stream).unwrap();
            let restored = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut stream.input(),
            ))
            .unwrap();
            for realm in [&live, &restored] {
                host.timer.now.store(-2, Relaxed);
                for at in [-1, 0, 1] {
                    assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::PendingAt(at));
                    host.timer.now.store(at, Relaxed);
                    assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::Fired);
                    if at == 0 {
                        run(realm.execute(&attach)).unwrap();
                    }
                }
                for _ in 0..3 {
                    assert!(run(realm.run_next_job()).unwrap());
                }
                assert!(!run(realm.run_next_job()).unwrap());
                assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
            }
        }
    }
}
