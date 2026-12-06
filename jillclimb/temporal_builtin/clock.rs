//! Public Temporal clock access with an explicit, suspendable time source.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::collections::TryReserveError;
use std::future::poll_fn;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Limit, Policy, Realm, Resource,
    Value, compile,
};

#[derive(Default)]
struct Clock {
    millis: i64,
    calls: Cell<usize>,
    waiting: Cell<bool>,
    cancelled: Cell<bool>,
}

impl Host for Clock {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }

    async fn utc_millis(&self) -> Result<Option<i64>, Self::Error> {
        self.calls.set(self.calls.get() + 1);
        poll_fn(|_| {
            if self.waiting.get() {
                Poll::Pending
            } else {
                Poll::Ready(Ok(Some(self.millis)))
            }
        })
        .await
    }
}

impl ExtensionHost for Clock {}

host::implement_storage!(Clock);

/// Each Now method reads only its running host. Zone validation and
/// timeZoneId require no clock, even on a host that offers one.
#[test]
fn explicit_clock() {
    let mut policy = Policy::default();
    policy.set(Resource::HostOperations, Limit::Finite(1));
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
            millis,
            ..Clock::default()
        };
        let realm = Realm::new(&clock, &policy);
        assert_eq!(
            run(realm.execute(&script)).unwrap(),
            Value::Number(expected)
        );
        assert_eq!(clock.calls.get(), 5);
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
            millis: i64::MAX,
            ..Clock::default()
        };
        assert!(matches!(
            run(Realm::new(&invalid, &policy).execute(&script)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        for cancelled in [false, true] {
            let clock = Clock::default();
            clock.waiting.set(true);
            let realm = Realm::new(&clock, &policy);
            let mut pending = pin!(realm.execute(&script));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(pending.as_mut().poll(&mut cx).is_pending());
            assert!(matches!(
                run(realm.execute(&script)),
                Err(ExecutionError::Busy)
            ));
            clock.cancelled.set(cancelled);
            if !cancelled {
                clock.waiting.set(false);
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
            assert_eq!(clock.calls.get(), 1);
        }
    }
}
