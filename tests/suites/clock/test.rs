//! Clock admission and valid time values without a compiler or runtime.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error;
use std::fmt;
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_clock::{Clock, ClockHost, now};
use jillclimb_policy::{Budget, Cancellation, Capability, Fault, Limit, Policy, Resource};

const EDGE: i64 = 8_640_000_000_000_000;

struct Client {
    device: Device,
    cancelled: bool,
    selections: AtomicUsize,
}

impl Client {
    fn new(value: Result<Option<i64>, Refusal>) -> Self {
        Self {
            device: Device(value),
            cancelled: false,
            selections: AtomicUsize::new(0),
        }
    }
}

impl Cancellation for Client {
    fn is_cancelled(&self) -> bool {
        self.cancelled
    }
}

impl ClockHost<io::Error> for Client {
    type Clock = Device;

    fn clock(&self) -> &Device {
        self.selections.fetch_add(1, Relaxed);
        &self.device
    }
}

struct Device(Result<Option<i64>, Refusal>);

impl Clock for Device {
    type Error = Refusal;

    async fn utc_millis(&self) -> Result<Option<i64>, Refusal> {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Refusal([u64; 3]);

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("clock refused")
    }
}

impl Error for Refusal {}

impl From<Refusal> for io::Error {
    fn from(cause: Refusal) -> Self {
        Self::other(cause)
    }
}

fn request<H, E>(host: &H, budget: &mut Budget) -> Result<i64, Fault<E>>
where
    H: Cancellation + ClockHost<E>,
    E: Error + Send + 'static,
{
    fn movable(_: &impl Send) {}
    let mut future = pin!(now(host, budget));
    movable(&future);
    let Poll::Ready(time) = future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    else {
        panic!("unexpected suspension");
    };
    Ok(time?.as_millis())
}

/// Signed millisecond edges round-trip. Outside the ECMAScript range the
/// clock never returns a time or leaves an operation charged.
#[test]
fn time_domain() {
    for policy in [Policy::default(), Policy::permissive()] {
        for value in [
            i64::MIN,
            -EDGE - 1,
            -EDGE,
            -1,
            0,
            1,
            EDGE,
            EDGE + 1,
            i64::MAX,
        ] {
            let host = Client::new(Ok(Some(value)));
            let mut budget = Budget::new(&policy);
            let sample = request(&host, &mut budget);
            if (-EDGE..=EDGE).contains(&value) {
                assert_eq!(sample.unwrap(), value);
            } else {
                assert!(matches!(sample, Err(Fault::InvalidState)));
            }
            assert_eq!(host.selections.load(Relaxed), 1);
        }
    }
}

/// A denied or failed read releases the last operation. A distinct local
/// error survives conversion with its full payload.
#[test]
fn denied_and_refused() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(0));
        let mut budget = Budget::new(&policy);
        let denied = Client::new(Ok(None));
        assert!(matches!(
            request(&denied, &mut budget),
            Err(Fault::MissingCapability(Capability::Clock))
        ));

        let refusal = Refusal([7, 8, 9]);
        let rejected = Client::new(Err(refusal));
        let Err(Fault::Host(error)) = request(&rejected, &mut budget) else {
            panic!("missing typed clock error");
        };
        assert_eq!(
            error.get_ref().unwrap().downcast_ref::<Refusal>(),
            Some(&refusal)
        );
    }
}

/// Neither cancellation nor a latched fuel stop consults the provider.
#[test]
fn admission_precedes_selection() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut host = Client::new(Ok(Some(17)));
        let mut budget = Budget::new(&policy);
        host.cancelled = true;
        assert!(matches!(request(&host, &mut budget), Err(Fault::Cancelled)));
        host.cancelled = false;
        assert!(matches!(request(&host, &mut budget), Err(Fault::Cancelled)));

        policy.set(Resource::Fuel, Limit::Finite(0));
        let mut limited = Budget::new(&policy);
        limited.spend(&host, Resource::Fuel, 1).unwrap_err();
        assert!(matches!(
            request(&host, &mut limited),
            Err(Fault::Exhausted(Resource::Fuel))
        ));

        assert_eq!(host.selections.load(Relaxed), 0);
    }
}
