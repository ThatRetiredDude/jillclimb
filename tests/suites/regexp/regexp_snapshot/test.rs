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
use jillclimb_regexp::{Flags, PendingSyntax, ValidatedSyntax};
use jillclimb_regexp_host::{PatternExtent, PatternHost, PatternSlot};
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
    type Error = <Self as Host>::Error;
    type PatternBuffer = Scratch;

    async fn regexp_pattern(&self, slots: usize) -> Result<Scratch, Error> {
        self.calls.fetch_add(1, Relaxed);
        let request = *self.mode.lock().unwrap();
        let count = match request {
            Request::Refuse => return Err(ErrorKind::OutOfMemory.into()),
            Request::Short => slots - 1,
            Request::Long => slots + 1,
            Request::Ready | Request::Pending | Request::CancelOnDrop | Request::Change { .. } => {
                slots
            }
        };
        let data = vec![PatternSlot::default(); count];
        assert!(!self.live.swap(true, Relaxed));
        let result = Scratch {
            data,
            live: Arc::clone(&self.live),
            cancel: Arc::clone(&self.cancel),
            request,
            writes: 0,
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
    Change {
        delta: isize,
        cancel: bool,
    },
}

struct Scratch {
    data: Vec<PatternSlot>,
    live: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    request: Request,
    writes: usize,
}

impl AsRef<[PatternSlot]> for Scratch {
    fn as_ref(&self) -> &[PatternSlot] {
        &self.data
    }
}

impl AsMut<[PatternSlot]> for Scratch {
    fn as_mut(&mut self) -> &mut [PatternSlot] {
        self.writes += 1;
        if self.writes == 2
            && let Request::Change { delta, cancel } = self.request
        {
            let count = self.data.len().checked_add_signed(delta).unwrap();
            self.data.resize(count, PatternSlot::default());
            self.cancel.store(cancel, Relaxed);
        }
        &mut self.data
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        assert!(self.live.swap(false, Relaxed));
        if matches!(self.request, Request::CancelOnDrop) {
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
    let checkpoint =
        Checkpoint::from_trusted_parts(host, &Budget::new(policy), 4).map_err(Fault::widen)?;
    let (mut input, mut budget) = Decoder::new(host, &mut header, &checkpoint, policy, 1)?;
    let text: Vec<_> = text.encode_utf16().collect();
    let flags: Vec<_> = flags.encode_utf16().collect();
    let result = {
        let flags = Flags::parse(&flags).ok_or(SnapshotError::Invalid)?;
        let mut cache = ValidatedSyntax::default();
        let result = {
            let request = cache.missing(&text, flags).unwrap();
            let mut operation = pin!(check(request, host, &mut budget, &mut input));
            let mut cx = Context::from_waker(Waker::noop());
            let Poll::Ready(result) = operation.as_mut().poll(&mut cx) else {
                panic!("unexpected suspension")
            };
            result
        };
        assert_eq!(cache.missing(&text, flags).is_none(), result.is_ok());
        result
    };
    assert!(!host.live.load(Relaxed));
    assert_eq!(budget.used(Resource::Fuel), 0);
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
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
        let mut strict = policy.clone();
        strict.set(Resource::MemoryBytes, Limit::Finite(0));
        assert!(matches!(
            verify(&host, &strict, "x", ""),
            Err(SnapshotError::Fault(Fault::Exhausted(
                Resource::MemoryBytes
            )))
        ));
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
/// and its memory reservation without mutating the checkpoint.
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
            let flags = Flags::parse(&[117]).unwrap();
            let mut cache = ValidatedSyntax::default();
            {
                let request = if cancel {
                    PendingSyntax::uncached(&[0xdfff], flags)
                } else {
                    cache.missing(&[0xdfff], flags).unwrap()
                };
                let mut op = pin!(check(request, &host, &mut budget, &mut input));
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
            assert!(cache.missing(&[0xdfff], flags).is_some());
            assert!(!host.live.load(Relaxed));
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
        *host.mode.lock().unwrap() = Request::Ready;
        host.cancel.store(false, Relaxed);
        verify(&host, &policy, "(?:ok)", "u").unwrap();
    }
}

/// Empty patterns need a slot. Reject either arithmetic overflow before
/// requesting storage, while keeping a program's optional extent one word.
#[test]
fn scratch_extent_boundaries() {
    let last = (usize::MAX - 1) / 3;
    let empty = PatternExtent::for_units(0).unwrap();
    assert_eq!(empty.slots(), 1);
    assert_eq!(
        PatternExtent::for_units(last).unwrap().slots(),
        last * 3 + 1
    );
    for count in [last + 1, usize::MAX] {
        assert_eq!(PatternExtent::for_units(count), Err(Fault::Overflow));
    }
    assert_eq!(size_of::<Option<PatternExtent>>(), size_of::<usize>());
}

/// Restore cannot rely on the first provider view. A later resize aborts
/// the restore, and cancellation at that borrow takes precedence.
#[test]
fn restore_rechecks_the_mutable_view() {
    for policy in [Policy::default(), Policy::permissive()] {
        for text in ["", "🚀", "("] {
            for delta in [-1, 1] {
                for cancel in [false, true] {
                    let host = Provider::default();
                    *host.mode.lock().unwrap() = Request::Change { delta, cancel };
                    let result = verify(&host, &policy, text, "u");
                    if cancel {
                        assert!(matches!(
                            result,
                            Err(SnapshotError::Fault(Fault::Cancelled))
                        ));
                    } else {
                        assert!(matches!(result, Err(SnapshotError::Fault(Fault::Capacity))));
                    }
                    assert_eq!(host.calls.load(Relaxed), 1);
                    host.cancel.store(false, Relaxed);
                    *host.mode.lock().unwrap() = Request::Ready;
                    verify(&host, &policy, "🚀", "u").unwrap();
                }
            }
        }
    }
}

/// Only execution flags and their ordering may share a checked pattern.
/// Every grammar/modifier combination needs its own successful parse.
#[test]
fn cache_by_syntax_flags() {
    let host = Provider::default();
    let policy = Policy::permissive();
    let checkpoint = Checkpoint::from_trusted_parts(&host, &Budget::new(&policy), 4).unwrap();
    let mut header = Header(Some(Atom::U32(1)));
    let (mut input, mut budget) =
        Decoder::new(&host, &mut header, &checkpoint, &policy, 1).unwrap();
    let mut cached = ValidatedSyntax::default();
    let mut cx = Context::from_waker(Waker::noop());
    for mode in ["", "u", "v"] {
        for modifier in ["", "i", "m", "s", "im", "is", "ms", "ims"] {
            let spelling: Vec<_> = format!("{mode}{modifier}").encode_utf16().collect();
            let flags = Flags::parse(&spelling).unwrap();
            {
                let request = cached.missing(&[], flags).unwrap();
                let mut operation = pin!(check(request, &host, &mut budget, &mut input));
                let Poll::Ready(Ok(())) = operation.as_mut().poll(&mut cx) else {
                    panic!("valid pattern");
                };
            }
            let equivalent: Vec<_> = format!("d{modifier}gy{mode}").encode_utf16().collect();
            let flags = Flags::parse(&equivalent).unwrap();
            assert!(cached.missing(&[], flags).is_none());
        }
    }
    input.finish().unwrap();
    assert_eq!(host.calls.load(Relaxed), 24);
}
