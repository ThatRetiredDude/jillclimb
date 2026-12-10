//! Public Temporal clock access with an explicit, suspendable time source.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Policy, Realm, Value, compile,
};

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

impl jillclimb_interpreter::ClockHost<TryReserveError> for Clock {
    type Clock = Timer;

    fn clock(&self) -> &Self::Clock {
        &self.timer
    }
}

#[derive(Default)]
struct Timer {
    millis: i64,
    calls: AtomicUsize,
    waiting: AtomicBool,
}

impl jillclimb_interpreter::Clock for Timer {
    type Error = TryReserveError;

    async fn utc_millis(&self) -> Result<Option<i64>, Self::Error> {
        self.calls.fetch_add(1, Relaxed);
        poll_fn(|_| {
            if self.waiting.load(Relaxed) {
                Poll::Pending
            } else {
                Poll::Ready(Ok(Some(self.millis)))
            }
        })
        .await
    }
}

impl ExtensionHost for Clock {}

jillclimb_host::implement_storage!(Clock; clock);

/// Each Now method reads only its running host. Zone validation and
/// timeZoneId require no clock, even on a host that offers one.
#[test]
fn explicit_clock() {
    let policy = Policy::default();
    let source = r"
        let invalid = false;
        try { Temporal.Now.plainTimeISO('+24:00') }
        catch(e) { invalid = e instanceof RangeError }
        const zone = 'America/New_York';
        const instant = Temporal.Now.instant();
        const zoned = Temporal.Now.zonedDateTimeISO(zone);
        invalid && Temporal.Now.timeZoneId() === 'UTC' &&
            instant.epochNanoseconds === BigInt(instant.epochMilliseconds) * 1000000n &&
            zoned.toInstant().equals(instant) &&
            Temporal.Now.plainDateISO(zone).equals(zoned.toPlainDate()) &&
            Temporal.Now.plainTimeISO(zone).equals(zoned.toPlainTime()) &&
            Temporal.Now.plainDateTimeISO(zone).equals(zoned.toPlainDateTime()) &&
            instant.epochMilliseconds
    ";
    let script = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for (millis, expected) in [(-1, -1.), (1_710_054_000_123, 1_710_054_000_123.)] {
        let clock = Clock {
            timer: Timer {
                millis,
                ..Timer::default()
            },
            ..Clock::default()
        };
        let realm = Realm::new(&clock, &policy);
        assert_eq!(
            run(realm.execute(&script)).unwrap(),
            Value::Number(expected)
        );
        assert_eq!(clock.timer.calls.load(Relaxed), 5);
    }
}

/// A suspended read prevents re-entry. Cancellation and impossible
/// timestamps escape guest handlers under either policy preset.
#[test]
fn clock_interruptions() {
    let source = "try { Temporal.Now.instant().epochMilliseconds } catch(e) { 7 }";
    let script = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let invalid = Clock {
            timer: Timer {
                millis: i64::MAX,
                ..Timer::default()
            },
            ..Clock::default()
        };
        assert!(matches!(
            run(Realm::new(&invalid, &policy).execute(&script)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        for cancelled in [false, true] {
            let clock = Clock::default();
            clock.timer.waiting.store(true, Relaxed);
            let realm = Realm::new(&clock, &policy);
            let mut pending = pin!(realm.execute(&script));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(pending.as_mut().poll(&mut cx).is_pending());
            assert!(matches!(
                run(realm.execute(&script)),
                Err(ExecutionError::Busy)
            ));
            clock.cancelled.store(cancelled, Relaxed);
            if !cancelled {
                clock.timer.waiting.store(false, Relaxed);
            }
            let result = pending.as_mut().poll(&mut cx);
            if cancelled {
                assert!(matches!(
                    result,
                    Poll::Ready(Err(ExecutionError::Fault(Fault::Cancelled)))
                ));
            } else {
                assert!(matches!(result, Poll::Ready(Ok(Value::Number(0.)))));
            }
            assert_eq!(clock.timer.calls.load(Relaxed), 1);
        }
    }
}
