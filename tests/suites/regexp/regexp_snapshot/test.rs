//! Storage, syntax and cancellation checks for restored regular expressions.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::future::pending;
use std::io::{Error, ErrorKind};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_regexp_host::{PatternHost, PatternSlot};
use jillclimb_regexp_snapshot::check;
use jillclimb_snapshot::{Atom, Checkpoint, Decoder, Reader, SnapshotError};

#[derive(Default)]
struct Provider {
    mode: Mutex<Request>,
    live: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    calls: AtomicUsize,
}

impl Host for Provider {
    type Error = Error;

    fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
}

impl PatternHost for Provider {
    type PatternBuffer = Scratch;

    async fn regexp_pattern(&self, slots: usize) -> Result<Scratch, Error> {
        self.calls.fetch_add(1, Relaxed);
        let request = *self.mode.lock().unwrap();
        let count = match request {
            Request::Refuse => return Err(ErrorKind::OutOfMemory.into()),
            Request::Short => slots - 1,
            Request::Long => slots + 1,
            Request::Ready | Request::Pending | Request::CancelOnDrop => slots,
        };
        let data = vec![PatternSlot::default(); count];
        assert!(!self.live.swap(true, Relaxed));
        let result = Scratch {
            data,
            live: Arc::clone(&self.live),
            cancel: Arc::clone(&self.cancel),
            cancel_on_drop: matches!(request, Request::CancelOnDrop),
        };
        if matches!(request, Request::Pending) {
            pending::<()>().await;
        }
        Ok(result)
    }
}

#[derive(Clone, Copy, Default)]
enum Request {
    #[default]
    Ready,
    Pending,
    Refuse,
    Short,
    Long,
    CancelOnDrop,
}

struct Scratch {
    data: Vec<PatternSlot>,
    live: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    cancel_on_drop: bool,
}

impl AsRef<[PatternSlot]> for Scratch {
    fn as_ref(&self) -> &[PatternSlot] {
        &self.data
    }
}

impl AsMut<[PatternSlot]> for Scratch {
    fn as_mut(&mut self) -> &mut [PatternSlot] {
        &mut self.data
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        assert!(self.live.swap(false, Relaxed));
        if self.cancel_on_drop {
            self.cancel.store(true, Relaxed);
        }
    }
}

struct Header(Option<Atom>);

impl Reader for Header {
    type Error = Infallible;

    fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
        Ok(self.0.take())
    }
}

fn verify(
    host: &Provider,
    policy: &Policy,
    text: &str,
    flags: &str,
) -> Result<(), SnapshotError<Error, Infallible>> {
    let mut header = Header(Some(Atom::U32(1)));
    let checkpoint = Checkpoint::from_trusted_parts(host, &Budget::new(policy), 4)?;
    let (mut input, mut budget) = Decoder::new(host, &mut header, &checkpoint, policy, 1)?;
    let text: Vec<_> = text.encode_utf16().collect();
    let flags: Vec<_> = flags.encode_utf16().collect();
    let result = {
        let mut operation = pin!(check(host, &mut budget, &mut input, &text, &flags));
        let mut cx = Context::from_waker(Waker::noop());
        let Poll::Ready(result) = operation.as_mut().poll(&mut cx) else {
            panic!("unexpected suspension")
        };
        result
    };
    assert!(!host.live.load(Relaxed));
    assert_eq!(budget.used(Resource::Fuel), 0);
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert_eq!(budget.used(Resource::HostOperations), 0);
    result?;
    input.finish()
}

/// A pattern is parsed under its original flags. Invalid syntax or flags
/// cannot bypass validation in permissive mode.
#[test]
fn validate_patterns() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        for (text, flags) in [("", ""), ("(?:x|y)+", "ig"), ("[a-z]", "uy"), ("a", "v")] {
            verify(&host, &policy, text, flags).unwrap();
        }
        for (text, flags) in [
            ("(", "u"),
            ("[", ""),
            ("a{5,3}", "u"),
            (r"(?i:a)\1", "u"),
            (r"\k<missing>(?<x>a)", "v"),
            ("a", "ii"),
            ("", "uv"),
            ("x", "q"),
        ] {
            assert!(matches!(
                verify(&host, &policy, text, flags),
                Err(SnapshotError::Invalid)
            ));
        }
    }
}

/// Recheck scratch requests are metered separately from guest fuel and
/// release all storage even on refusal, invalid capacity or cancellation.
#[test]
fn scratch_is_fallible() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        for (resource, limit) in [
            (Resource::SnapshotWork, 1),
            (Resource::MemoryBytes, 0),
            (Resource::HostOperations, 0),
        ] {
            let mut strict = policy.clone();
            strict.set(resource, Limit::Finite(limit));
            assert!(
                matches!(verify(&host,&strict,"x",""),Err(SnapshotError::Fault(Fault::Exhausted(r))) if r==resource)
            );
        }
        assert_eq!(host.calls.load(Relaxed), 0);
        for mode in [Request::Short, Request::Long] {
            *host.mode.lock().unwrap() = mode;
            assert!(matches!(
                verify(&host, &policy, "x", ""),
                Err(SnapshotError::Fault(Fault::Capacity))
            ));
        }
        *host.mode.lock().unwrap() = Request::Refuse;
        assert!(
            matches!(verify(&host,&policy,"x",""),Err(SnapshotError::Fault(Fault::Host(e))) if e.kind()==ErrorKind::OutOfMemory)
        );
        *host.mode.lock().unwrap() = Request::CancelOnDrop;
        for text in ["x", "(", r"\k<missing>(?<x>a)"] {
            host.cancel.store(false, Relaxed);
            assert!(matches!(
                verify(&host, &policy, text, ""),
                Err(SnapshotError::Fault(Fault::Cancelled))
            ));
        }
        *host.mode.lock().unwrap() = Request::Ready;
        host.cancel.store(false, Relaxed);
        verify(&host, &policy, "x", "").unwrap();
    }
}

/// Cancelling or dropping a suspended request releases the host buffer
/// and both reservations without mutating the checkpoint.
#[test]
fn suspended_requests() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let checkpoint = Checkpoint::from_trusted_parts(&host, &Budget::new(&policy), 4).unwrap();
        *host.mode.lock().unwrap() = Request::Pending;
        for cancel in [false, true] {
            let mut header = Header(Some(Atom::U32(1)));
            let (mut input, mut budget) =
                Decoder::new(&host, &mut header, &checkpoint, &policy, 1).unwrap();
            {
                let mut op = pin!(check(&host, &mut budget, &mut input, &[0xdfff], &[117]));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(op.as_mut().poll(&mut cx).is_pending());
                assert!(host.live.load(Relaxed));
                if cancel {
                    host.cancel.store(true, Relaxed);
                    assert!(matches!(
                        op.as_mut().poll(&mut cx),
                        Poll::Ready(Err(SnapshotError::Fault(Fault::Cancelled)))
                    ));
                }
            }
            assert!(!host.live.load(Relaxed));
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            assert_eq!(budget.used(Resource::HostOperations), 0);
        }
        *host.mode.lock().unwrap() = Request::Ready;
        host.cancel.store(false, Relaxed);
        verify(&host, &policy, "(?:ok)", "u").unwrap();
    }
}
