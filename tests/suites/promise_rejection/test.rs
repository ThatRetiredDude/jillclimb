//! Idle promise state observed through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileOptions, ExecutionError, ExtensionHost, Fault, HeapSlot, Host, Limit,
    Policy, Program, Realm, Resource, Runtime, UnhandledRejections, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    (HeapSlots, heap_slots, $element:ty) => {
        type HeapSlots = Slots;
        async fn heap_slots(&self, count: usize) -> Result<Slots, Self::Error> {
            Ok(Slots {
                data: jillclimb_host::storage(count)?,
                controls: self.controls.clone(),
            })
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $element);
    };
}

#[derive(Default)]
struct Probe {
    controls: Arc<Controls>,
}

#[derive(Default)]
struct Controls {
    reads: AtomicUsize,
    short_at: AtomicUsize,
    cancel_at: AtomicUsize,
    cancelled: AtomicBool,
}

impl Host for Probe {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.controls.cancelled.load(Ordering::Relaxed)
    }
}

impl ExtensionHost for Probe {}
jillclimb_host::implement_storage!(Probe => storage);

struct Slots {
    data: Vec<HeapSlot>,
    controls: Arc<Controls>,
}

impl AsRef<[HeapSlot]> for Slots {
    fn as_ref(&self) -> &[HeapSlot] {
        let read = self.controls.reads.fetch_add(1, Ordering::Relaxed) + 1;
        if read == self.controls.cancel_at.load(Ordering::Relaxed) {
            self.controls.cancelled.store(true, Ordering::Relaxed);
        }
        if read == self.controls.short_at.load(Ordering::Relaxed) {
            return &[];
        }
        &self.data
    }
}

impl AsMut<[HeapSlot]> for Slots {
    fn as_mut(&mut self) -> &mut [HeapSlot] {
        &mut self.data
    }
}

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap()
}

// Pin guest polling in its own frame. A caller can hold both an
// uninterrupted and a restored realm while comparing individual jobs.
fn execute<H>(
    realm: &Realm<'_, H>,
    code: &Program<Vec<u8>>,
) -> Result<Value, ExecutionError<H::Error>>
where
    H: Runtime,
{
    run(pin!(realm.execute(code)))
}

fn advance<H>(realm: &Realm<'_, H>) -> Result<bool, ExecutionError<H::Error>>
where
    H: Runtime,
{
    run(pin!(realm.run_next_job()))
}

/// A rejection remains visible until handled. A forwarding reaction can
/// create a new unhandled rejection only after its job actually runs.
#[test]
fn handled_rejections_and_reaction_jobs() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let evaluate = |source: &str| {
        let code = program(source);
        execute(&realm, &code).unwrap()
    };
    assert!(!realm.has_unhandled_rejection().unwrap());
    evaluate("let p = Promise.reject(17);");
    assert!(realm.has_unhandled_rejection().unwrap());
    assert!(realm.has_unhandled_rejection().unwrap());
    evaluate("let child = p.then(() => 0);");
    assert!(!realm.has_unhandled_rejection().unwrap());
    assert!(advance(&realm).unwrap());
    assert!(realm.has_unhandled_rejection().unwrap());
    evaluate("let observed; child.catch(x => { observed = x });");
    assert!(!realm.has_unhandled_rejection().unwrap());
    assert!(advance(&realm).unwrap());
    assert_eq!(evaluate("observed"), Value::Number(17.0));
    assert!(!realm.has_unhandled_rejection().unwrap());
}

/// Property access cannot impersonate the internal promise brand. Reentry
/// while borrowing text returns Busy, and the lease remains usable.
#[test]
fn identity_and_exclusion() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let code = program(
        "let p = Promise.reject(null); Object.setPrototypeOf(p, null);
         Object.defineProperty(p, 'then', {get(){ throw 1 }});
         'text';",
    );
    let Value::String(id) = execute(&realm, &code).unwrap() else {
        panic!("expected string");
    };
    let inner = realm
        .with_string(id, |_| realm.has_unhandled_rejection())
        .unwrap();
    assert!(matches!(inner, Err(ExecutionError::Busy)));
    assert!(realm.has_unhandled_rejection().unwrap());
    let inner = realm
        .with_string(id, |_| realm.unhandled_rejections())
        .unwrap();
    assert!(matches!(inner, Err(ExecutionError::Busy)));
    let Value::Object(promise) = execute(&realm, &program("p")).unwrap() else {
        panic!("expected promise");
    };
    assert_eq!(
        realm.unhandled_rejections().unwrap(),
        UnhandledRejections::One(promise)
    );
}

/// Restarting work does not refill execution fuel. Replaying at exactly
/// the measured cost succeeds and a single unit short is terminal.
#[test]
fn scan_cost_is_part_of_the_realm_budget() {
    let code = program("let p = Promise.reject(7);");
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        execute(&realm, &code).unwrap();
        let fuel = || {
            realm
                .snapshot(&mut Output::new(Encoding::Fixed))
                .unwrap()
                .budget()
                .used(Resource::Fuel)
        };
        let before = fuel();
        assert!(realm.has_unhandled_rejection().unwrap());
        let exact = fuel();
        assert!(exact > before);
        for allowance in [before, exact - 1, exact] {
            let mut replay = policy.clone();
            replay.set(Resource::Fuel, Limit::Finite(allowance));
            let realm = Realm::new(&Local, &replay);
            execute(&realm, &code).unwrap();
            if allowance == exact {
                assert!(realm.has_unhandled_rejection().unwrap());
            }
            assert!(matches!(
                realm.has_unhandled_rejection(),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
            ));
            assert!(matches!(
                advance(&realm),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
            ));
        }
    }
}

/// Both snapshot codecs retain the rejected promise and a pending job
/// that installs its first handler. Draining leaves a handled rejection.
#[test]
fn restored_and_uninterrupted_observations_match() {
    let policy = Policy::default();
    let code = program(
        "
        let observed, p = Promise.reject(11);
        Promise.resolve().then(() => { p.catch(v => observed = v) });",
    );
    let read = program("observed");
    let promise = program("p");
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        execute(&original, &code).unwrap();
        let mut out = Output::new(encoding);
        let checkpoint = original.snapshot(&mut out).unwrap();
        let restored = run(pin!(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut out.input(),
        )))
        .unwrap();
        for realm in [&original, &restored] {
            let Value::Object(id) = execute(realm, &promise).unwrap() else {
                panic!("expected promise");
            };
            assert!(realm.has_unhandled_rejection().unwrap());
            assert_eq!(
                realm.unhandled_rejections().unwrap(),
                UnhandledRejections::One(id)
            );
            assert!(advance(realm).unwrap());
            assert!(!realm.has_unhandled_rejection().unwrap());
            assert_eq!(
                realm.unhandled_rejections().unwrap(),
                UnhandledRejections::None
            );
            assert!(advance(realm).unwrap());
            assert!(!advance(realm).unwrap());
            assert_eq!(execute(realm, &read).unwrap(), Value::Number(11.0));
        }
    }
}

/// The final promise view may shrink or cancel. Refuse that observation
/// and retain the old rejection on a capacity retry. Cancellation sticks.
#[test]
fn final_heap_view_is_checked() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Probe::default();
        let controls = &host.controls;
        let code = program("Promise.reject(42);");
        let realm = Realm::new(&host, &policy);
        execute(&realm, &code).unwrap();
        controls.reads.store(0, Ordering::Relaxed);
        assert!(realm.has_unhandled_rejection().unwrap());
        let last = controls.reads.swap(0, Ordering::Relaxed);
        assert!(last > 1);
        controls.short_at.store(last, Ordering::Relaxed);
        assert!(matches!(
            realm.has_unhandled_rejection(),
            Err(ExecutionError::Fault(Fault::Capacity))
        ));
        controls.short_at.store(0, Ordering::Relaxed);
        assert!(realm.has_unhandled_rejection().unwrap());
        controls.reads.store(0, Ordering::Relaxed);
        controls.cancel_at.store(last, Ordering::Relaxed);
        assert!(matches!(
            realm.has_unhandled_rejection(),
            Err(ExecutionError::Fault(Fault::Cancelled))
        ));
        controls.cancelled.store(false, Ordering::Relaxed);
        assert!(matches!(
            advance(&realm),
            Err(ExecutionError::Fault(Fault::Cancelled))
        ));
    }
}

/// Aliases preserve promise identity. Forwarded or detached promises can
/// have the same rejection reason while remaining independently observable.
#[test]
fn sole_rejection_uses_promise_identity() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let object = |source: &str| {
        let Value::Object(id) = execute(&realm, &program(source)).unwrap() else {
            panic!("expected promise");
        };
        id
    };
    let observe = || realm.unhandled_rejections().unwrap();
    assert_eq!(observe(), UnhandledRejections::None);
    let first =
        object("let reason = new TypeError(), a = Promise.reject(reason), alias = a; alias");
    assert_eq!(observe(), UnhandledRejections::One(first));
    let second = object("let b = Promise.reject(reason); b");
    assert_ne!(first, second);
    assert_eq!(observe(), UnhandledRejections::Multiple);
    let child = object("let child = alias.then(() => 0); child");
    assert_eq!(observe(), UnhandledRejections::One(second));
    assert!(advance(&realm).unwrap());
    assert_eq!(observe(), UnhandledRejections::Multiple);
    object("b.catch(() => {})");
    assert_eq!(observe(), UnhandledRejections::One(child));
    object("child.catch(() => {})");
    assert_eq!(observe(), UnhandledRejections::None);
}

/// Stop on the second rejection, regardless of subsequent promises.
/// Do not publish the first identity if the second view faults.
#[test]
fn second_rejection_requires_a_checked_view() {
    let code = program("Promise.reject(1); Promise.reject(1)");
    let third = program("Promise.reject(1)");
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Probe::default();
        let realm = Realm::new(&host, &policy);
        let controls = &host.controls;
        execute(&realm, &code).unwrap();
        controls.reads.store(0, Ordering::Relaxed);
        assert!(realm.has_unhandled_rejection().unwrap());
        let first = controls.reads.swap(0, Ordering::Relaxed);
        assert_eq!(
            realm.unhandled_rejections().unwrap(),
            UnhandledRejections::Multiple
        );
        let second = controls.reads.swap(0, Ordering::Relaxed);
        assert!(first < second);
        execute(&realm, &third).unwrap();
        controls.reads.store(0, Ordering::Relaxed);
        assert_eq!(
            realm.unhandled_rejections().unwrap(),
            UnhandledRejections::Multiple
        );
        assert_eq!(controls.reads.swap(0, Ordering::Relaxed), second);
        controls.short_at.store(second, Ordering::Relaxed);
        assert!(matches!(
            realm.unhandled_rejections(),
            Err(ExecutionError::Fault(Fault::Capacity))
        ));
        controls.short_at.store(0, Ordering::Relaxed);
        assert_eq!(
            realm.unhandled_rejections().unwrap(),
            UnhandledRejections::Multiple
        );
        controls.reads.store(0, Ordering::Relaxed);
        controls.cancel_at.store(second, Ordering::Relaxed);
        assert!(matches!(
            realm.unhandled_rejections(),
            Err(ExecutionError::Fault(Fault::Cancelled))
        ));
        controls.cancelled.store(false, Ordering::Relaxed);
        assert!(matches!(
            realm.has_unhandled_rejection(),
            Err(ExecutionError::Fault(Fault::Cancelled))
        ));
    }
}

/// Certifying a sole rejection costs fuel through the end of the heap.
/// Stopping even one slot early cannot certify a partial count.
#[test]
fn sole_rejection_requires_a_complete_budget() {
    let code = program("let p = Promise.reject(1); let trailing = {}; p");
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let Value::Object(id) = execute(&realm, &code).unwrap() else {
            panic!("expected promise");
        };
        assert_eq!(
            realm.unhandled_rejections().unwrap(),
            UnhandledRejections::One(id)
        );
        let exact = realm
            .snapshot(&mut Output::new(Encoding::Fixed))
            .unwrap()
            .budget()
            .used(Resource::Fuel);
        for allowance in [exact - 1, exact] {
            let mut replay = policy.clone();
            replay.set(Resource::Fuel, Limit::Finite(allowance));
            let realm = Realm::new(&Local, &replay);
            let Value::Object(id) = execute(&realm, &code).unwrap() else {
                panic!("expected promise");
            };
            if allowance == exact {
                assert_eq!(
                    realm.unhandled_rejections().unwrap(),
                    UnhandledRejections::One(id)
                );
            }
            assert!(matches!(
                realm.unhandled_rejections(),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
            ));
            assert!(matches!(
                realm.has_unhandled_rejection(),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
            ));
        }
    }
}

/// A stopped guest write cannot publish a partial promise or report a
/// clean scan. A fresh realm on the same host is still usable.
#[test]
fn failed_write_has_no_observable_promise_state() {
    let stop = program("Promise.reject(7); try { Math.random() } catch (e) { 1 }");
    let fresh = program("Promise.resolve(8); 3 + 5");
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Probe::default();
        let realm = Realm::new(&host, &policy);
        assert!(matches!(
            execute(&realm, &stop),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Random
            )))
        ));
        assert!(matches!(
            realm.has_unhandled_rejection(),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        assert!(matches!(
            realm.unhandled_rejections(),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        let other = Realm::new(&host, &policy);
        assert_eq!(execute(&other, &fresh).unwrap(), Value::Number(8.0));
        assert!(!other.has_unhandled_rejection().unwrap());
    }
}
