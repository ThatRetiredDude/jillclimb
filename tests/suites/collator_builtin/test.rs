//! Short-lived storage and bound comparator regressions.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::future::pending;
use std::pin::pin;
use std::str::ParseBoolError;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Waker};

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_collator_builtin::{begin, invoke};
use jillclimb_collator_style::{CaseFirst, Options};
use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, CollatorMethod, IntlMethod};
use jillclimb_policy::{Budget, Fault, Host, Limit, OwnedBudget, Policy, Resource};
use jillclimb_value::{ObjectId, Value};

const PAIR: Call<'static> = Call {
    receiver: Value::Undefined,
    new_target: None,
    args: &[Value::Number(19.0), Value::Number(20.0)],
};

#[derive(Default)]
struct Probe {
    mode: Mutex<Mode>,
    requests: Arc<AtomicUsize>,
    stopped: Arc<AtomicBool>,
}

impl Host for Probe {
    type Error = ParseBoolError;

    fn cancelled(&self) -> bool {
        self.stopped.load(Relaxed)
    }
}

impl HeapHost for Probe {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Scratch;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Ok(vec![HeapSlot::default(); count])
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        self.requests.fetch_add(1, Relaxed);
        assert_eq!(count, 4);
        let mode = *self.mode.lock().unwrap();
        let len = match mode {
            Mode::Short => count - 1,
            Mode::Long => count + 1,
            Mode::Refuse => return Err("refused".parse::<bool>().unwrap_err()),
            Mode::Suspend => pending().await,
            Mode::Ready | Mode::Replace | Mode::Grow | Mode::Shrink | Mode::CancelOnDrop => count,
        };
        Ok(Scratch {
            data: vec![0xffff; len],
            mode,
            admitted: false,
            requests: Arc::clone(&self.requests),
            stopped: Arc::clone(&self.stopped),
        })
    }
}

struct Scratch {
    data: Vec<u16>,
    mode: Mode,
    admitted: bool,
    requests: Arc<AtomicUsize>,
    stopped: Arc<AtomicBool>,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if matches!(self.mode, Mode::CancelOnDrop) {
            self.stopped.store(true, Relaxed);
        }
    }
}

impl AsRef<[u16]> for Scratch {
    fn as_ref(&self) -> &[u16] {
        if matches!(self.mode, Mode::Replace) && self.requests.load(Relaxed) > 1 {
            const REVERSED: [u16; 4] = [50, 48, 49, 57];
            return &REVERSED;
        }
        &self.data
    }
}

impl AsMut<[u16]> for Scratch {
    fn as_mut(&mut self) -> &mut [u16] {
        if self.admitted {
            match self.mode {
                Mode::Grow => self.data.push(0xffff),
                Mode::Shrink => {
                    self.data.pop();
                }
                _ => {}
            }
        }
        self.admitted = true;
        &mut self.data
    }
}

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Ready,
    Short,
    Long,
    Grow,
    Shrink,
    Refuse,
    Suspend,
    CancelOnDrop,
    Replace,
}

fn setup(host: &Probe, policy: &Policy) -> (OwnedBudget, OwnedHeap<Probe>, ObjectId) {
    let mut budget = Budget::new(policy);
    let mut heap = Heap::new();
    ready(heap.reserve(host, &mut budget, 1, 0)).unwrap();
    let id = heap
        .create_object(
            host,
            &mut budget,
            ObjectKind::Collator {
                options: Options::default(),
                bound: None,
            },
            None,
        )
        .unwrap();
    (budget, heap, id)
}

/// Sizing and collation must see the same strings even if requesting
/// scratch changes which same-sized backing the heap exposes next.
#[test]
fn compare_keeps_the_sized_inputs() {
    let host = Probe::default();
    let (mut payer, mut heap, id) = setup(&host, &Policy::default());
    *host.mode.lock().unwrap() = Mode::Replace;
    ready(heap.reserve(&host, &mut payer, 2, 4)).unwrap();
    let left = heap.intern_str(&host, &mut payer, "19").unwrap();
    let right = heap.intern_str(&host, &mut payer, "20").unwrap();
    *host.mode.lock().unwrap() = Mode::Ready;
    let resident = payer.used(Resource::MemoryBytes);
    let call = Call {
        args: &[Value::String(left), Value::String(right)],
        ..PAIR
    };
    let result = ready(invoke(&host, &mut payer, &mut heap, id, call));
    assert!(
        matches!(
            result,
            Ok(CallStep::Complete(BuiltinStep::Return(Value::Number(-1.0))))
        ),
        "{result:?}"
    );
    assert!(matches!(heap.string(left), Err(Fault::InvalidState)));
    host.requests.store(1, Relaxed);
    assert_eq!(heap.string(left).unwrap(), b"19".map(u16::from));
    assert_eq!(heap.string(right).unwrap(), b"20".map(u16::from));
    assert_eq!(payer.used(Resource::MemoryBytes), resident);
}

/// Refused, malformed and suspended storage leaves a valid unchanged collator.
/// Dropping a pending future refunds live charges but preserves spent fuel.
#[test]
fn scratch_failures() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Probe::default();
        let (mut budget, mut heap, id) = setup(&host, &policy);
        let before = budget.used(Resource::MemoryBytes);
        for mode in [
            Mode::Refuse,
            Mode::Short,
            Mode::Long,
            Mode::Grow,
            Mode::Shrink,
        ] {
            *host.mode.lock().unwrap() = mode;
            let fault = ready(invoke(&host, &mut budget, &mut heap, id, PAIR)).unwrap_err();
            assert!(matches!(
                (mode, fault),
                (Mode::Refuse, Fault::Host(_))
                    | (
                        Mode::Short | Mode::Long | Mode::Grow | Mode::Shrink,
                        Fault::Capacity
                    )
            ));
            assert_eq!(budget.used(Resource::MemoryBytes), before);
        }
        let fuel = budget.used(Resource::Fuel);
        let mut cx = Context::from_waker(Waker::noop());
        *host.mode.lock().unwrap() = Mode::Suspend;
        {
            let mut task = pin!(invoke(&host, &mut budget, &mut heap, id, PAIR));
            assert!(task.as_mut().poll(&mut cx).is_pending());
        }
        assert!(budget.used(Resource::Fuel) > fuel);
        assert_eq!(budget.used(Resource::MemoryBytes), before);
        *host.mode.lock().unwrap() = Mode::Ready;
        assert!(matches!(
            ready(invoke(&host, &mut budget, &mut heap, id, PAIR)).unwrap(),
            CallStep::Complete(BuiltinStep::Return(Value::Number(-1.0)))
        ));
        *host.mode.lock().unwrap() = Mode::Suspend;
        {
            let mut task = pin!(invoke(&host, &mut budget, &mut heap, id, PAIR));
            assert!(task.as_mut().poll(&mut cx).is_pending());
            host.stopped.store(true, Relaxed);
            assert!(matches!(
                task.as_mut().poll(&mut cx),
                std::task::Poll::Ready(Err(Fault::Cancelled))
            ));
        }
        assert_eq!(budget.used(Resource::MemoryBytes), before);
        assert_eq!(heap.slot_count().unwrap(), 1);
    }
}

/// A scratch destructor can signal cancellation after the final comparison.
/// Release the buffer and observe that cancellation before returning a value.
#[test]
fn cancellation_on_release() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Probe::default();
        let (mut budget, mut heap, id) = setup(&host, &policy);
        let before = budget.used(Resource::MemoryBytes);
        *host.mode.lock().unwrap() = Mode::CancelOnDrop;
        assert!(matches!(
            ready(invoke(&host, &mut budget, &mut heap, id, PAIR)),
            Err(Fault::Cancelled)
        ));
        host.stopped.store(false, Relaxed);
        assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
        assert_eq!(budget.used(Resource::MemoryBytes), before);
    }
}

/// Scratch admission includes live heap memory. Even in permissive mode a
/// single fuel or memory override stops the call outside guest completion.
#[test]
fn precise_limits() {
    for preset in [Policy::default(), Policy::permissive()] {
        let host = Probe::default();
        let (mut budget, mut heap, id) = setup(&host, &preset);
        let resident = budget.used(Resource::MemoryBytes);
        ready(invoke(&host, &mut budget, &mut heap, id, PAIR)).unwrap();
        let fuel = budget.used(Resource::Fuel);
        for (resource, required) in [
            (Resource::Fuel, fuel),
            (Resource::MemoryBytes, resident + 8),
        ] {
            for limit in [required - 1, required, required + 1] {
                let mut policy = preset.clone();
                policy.set(resource, Limit::Finite(limit));
                let host = Probe::default();
                let (mut budget, mut heap, id) = setup(&host, &policy);
                let result = ready(invoke(&host, &mut budget, &mut heap, id, PAIR));
                if limit < required {
                    assert!(matches!(result,Err(Fault::Exhausted(r)) if r==resource));
                    assert!(matches!(budget.check(&host),Err(Fault::Exhausted(r)) if r==resource));
                    if resource == Resource::MemoryBytes {
                        assert_eq!(host.requests.load(Relaxed), 0)
                    }
                } else {
                    assert!(matches!(
                        result,
                        Ok(CallStep::Complete(BuiltinStep::Return(Value::Number(-1.0))))
                    ));
                }
                assert_eq!(budget.used(Resource::MemoryBytes), resident);
            }
        }
    }
}

/// Keep only supported Unicode keys from the canonical English request.
/// Canonicalization does not retain a second guest string.
#[test]
fn keywords() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let tag = "EN-us-u-CA-gregory-KN-true-KF-upper";
    ready(heap.reserve(&Local, &mut budget, 1, tag.len())).unwrap();
    let tag = Value::String(heap.intern_str(&Local, &mut budget, tag).unwrap());
    let slots = heap.slot_count().unwrap();
    let step = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        Builtin::Collator(CollatorMethod::Constructor),
        Call {
            args: &[tag],
            ..PAIR
        },
    ))
    .unwrap();
    let CallStep::Complete(BuiltinStep::Return(Value::Object(id))) = step else {
        panic!("unexpected step: {step:?}")
    };
    let ObjectKind::Collator {
        options,
        bound: None,
    } = heap.kind(id).unwrap()
    else {
        panic!("wrong brand")
    };
    assert_eq!(heap.slot_count().unwrap(), slots + 1);
    assert_eq!(options.settings.case_first, CaseFirst::Upper);
    assert!(options.settings.numeric);
    let mut locale = String::new();
    options.write_locale(&mut locale).unwrap();
    assert_eq!(locale, "en-u-kf-upper-kn");
}

/// A bound comparator needs a real collator and cannot be constructed.
/// Rejection and empty comparisons must not acquire any UTF-16 scratch.
#[test]
fn compare_admission() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Probe::default();
        let (mut budget, mut heap, id) = setup(&host, &policy);
        ready(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
        let other = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let empty = Value::String(heap.intern(&host, &mut budget, &[]).unwrap());
        let slots = heap.slot_count().unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        *host.mode.lock().unwrap() = Mode::Refuse;
        assert!(matches!(
            ready(invoke(&host, &mut budget, &mut heap, other, PAIR)),
            Err(Fault::InvalidState)
        ));
        let construct = Call {
            new_target: Some(id),
            ..PAIR
        };
        assert!(matches!(
            ready(invoke(&host, &mut budget, &mut heap, id, construct)).unwrap(),
            CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
        ));
        for method in [CollatorMethod::Compare, CollatorMethod::ResolvedOptions] {
            let step = ready(begin(
                &host,
                &mut budget,
                &mut heap,
                Builtin::Collator(method),
                PAIR,
            ))
            .unwrap();
            assert!(matches!(
                step,
                CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
            ));
        }
        let call = Call {
            receiver: Value::Object(other),
            args: &[empty, empty],
            ..PAIR
        };
        let step = ready(invoke(&host, &mut budget, &mut heap, id, call)).unwrap();
        let CallStep::Complete(BuiltinStep::Return(Value::Number(zero))) = step else {
            panic!("empty comparison")
        };
        assert_eq!(zero.to_bits(), 0);
        assert_eq!(host.requests.load(Relaxed), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
        assert_eq!(heap.slot_count().unwrap(), slots);
    }
}

/// The VM owns locale-list dispatch. Neither a foreign builtin nor a
/// misrouted list operation may silently create a collator.
#[test]
fn collator_dispatch_boundary() {
    let host = Probe::default();
    let (mut budget, mut heap, _) = setup(&host, &Policy::default());
    let foreign = Builtin::Intl(IntlMethod::Segmenter);
    assert!(matches!(
        ready(begin(&host, &mut budget, &mut heap, foreign, PAIR)),
        Err(Fault::InvalidState)
    ));
    let list = Builtin::Collator(CollatorMethod::SupportedLocalesOf);
    assert!(matches!(
        ready(begin(&host, &mut budget, &mut heap, list, PAIR)),
        Err(Fault::Unsupported)
    ));
    assert_eq!(host.requests.load(Relaxed), 0);
    assert_eq!(heap.slot_count().unwrap(), 1);
}

/// A suspended left comparison cannot acquire a new right operand or
/// return a throw on another heap or payer.
#[test]
fn retained_comparison() {
    use jillclimb_collator_builtin::resume;
    use jillclimb_intrinsic::{Intrinsic, StringMethod};
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let receiver = Value::Object(heap.intrinsic(Intrinsic::ObjectPrototype).unwrap());
    let call = Call {
        receiver,
        new_target: None,
        args: &[Value::Number(3.)],
    };
    let step = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        Builtin::String(StringMethod::LocaleCompare),
        call,
    ))
    .unwrap();
    let CallStep::Call { resume: next, .. } = step else {
        panic!("{step:?}")
    };
    let mut peer = Budget::new(&Policy::default());
    let mut other = ready(jillclimb_bootstrap::initialize(&Local, &mut peer)).unwrap();
    let spent = peer.used(Resource::Fuel);
    for result in [Err(receiver), Ok(Value::Number(2.))] {
        let reply = ready(resume(&Local, &mut peer, &mut other, next, result));
        assert!(matches!(reply, Err(Fault::InvalidState)), "{reply:?}");
        let reply = ready(resume(&Local, &mut peer, &mut heap, next, result));
        assert!(matches!(reply, Err(Fault::InvalidState)), "{reply:?}");
    }
    assert_eq!(peer.used(Resource::Fuel), spent);
    let step = ready(resume(
        &Local,
        &mut budget,
        &mut heap,
        next,
        Ok(Value::Number(2.)),
    ))
    .unwrap();
    assert!(
        matches!(step,CallStep::Complete(BuiltinStep::Return(Value::Number(n))) if n < 0.),
        "{step:?}"
    );
}
