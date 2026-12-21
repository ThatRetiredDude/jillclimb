//! Idle promise and job state observed through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use jillclimb::{
    Capability, CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Limit, Policy, Program,
    Realm, Resource, Runtime, UnhandledRejections, Value, ValueHandle, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    (HeapSlots, heap_slots, $element:ty) => {
        storage!(@observed HeapSlots, heap_slots, $element);
    };
    (JobBuffer, job_buffer, $element:ty) => {
        storage!(@observed JobBuffer, job_buffer, $element);
    };
    (Suspensions, suspensions, $element:ty) => {
        storage!(@observed Suspensions, suspensions, $element, true);
    };
    (@observed $buffer:ident, $request:ident, $element:ty $(, $parked:literal)?) => {
        type $buffer = Slots<$element $(, $parked)?>;
        async fn $request(&self, count: usize) -> Result<Self::$buffer, Self::Error> {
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
    exchange_job: AtomicBool,
    held_job: Mutex<jillclimb::JobSlot>,
    reads: AtomicUsize,
    short_at: AtomicUsize,
    cancel_at: AtomicUsize,
    cancelled: AtomicBool,
    cancel_gc: AtomicBool,
    cancel_scan: AtomicBool,
    pulse: AtomicBool,
    imports: jillclimb_host::Imports,
}

impl Host for Probe {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.controls.cancelled.load(Ordering::Relaxed)
            || self.controls.pulse.swap(false, Ordering::Relaxed)
    }
}

impl ExtensionHost for Probe {}
impl jillclimb::ImportHost for Probe {
    type Imports = jillclimb_host::Imports;

    fn imports(&self) -> &Self::Imports {
        &self.controls.imports
    }
}

jillclimb_host::implement_storage!(Probe => storage; imports, roots, runtime);

impl Runtime for Probe {
    type GcSlots = Vec<jillclimb::GcSlot>;

    fn gc_slots(&self, len: usize) -> Result<Self::GcSlots, Fault<Self::Error>> {
        if self.controls.cancel_gc.swap(false, Ordering::Relaxed) {
            self.controls.pulse.store(true, Ordering::Relaxed);
        }
        Local.gc_slots(len)
    }
}

impl jillclimb::RootHost for Probe {
    type Lock<T: Send> = MonitorSlot<T>;
    type RootSlots = Vec<jillclimb::RootSlot>;

    fn root_slots(&self, len: usize) -> Result<Self::RootSlots, Fault<Self::Error>> {
        Local.root_slots(len)
    }
}

thread_local! {
    static BEFORE_LEASE: std::cell::Cell<Option<Arc<std::sync::Barrier>>> = const {
        std::cell::Cell::new(None)
    };
}

struct MonitorSlot<T>(jillclimb_host::RealmSlot<T>);

impl<T> jillclimb::Lock<T> for MonitorSlot<T> {
    fn occupied(value: T) -> Self {
        Self(jillclimb_host::RealmSlot::occupied(value))
    }

    fn with(&self, edit: impl FnOnce(&mut T)) {
        if let Some(gate) = BEFORE_LEASE.take() {
            gate.wait();
            gate.wait();
        }
        self.0.with(edit);
    }
}

struct Slots<T, const PARKED: bool = false> {
    data: Vec<T>,
    controls: Arc<Controls>,
}

impl<T> AsRef<[T]> for Slots<T> {
    fn as_ref(&self) -> &[T] {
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

impl AsMut<[jillclimb::HeapSlot]> for Slots<jillclimb::HeapSlot> {
    fn as_mut(&mut self) -> &mut [jillclimb::HeapSlot] {
        &mut self.data
    }
}

impl AsMut<[jillclimb::JobSlot]> for Slots<jillclimb::JobSlot> {
    fn as_mut(&mut self) -> &mut [jillclimb::JobSlot] {
        if self.controls.exchange_job.swap(false, Ordering::Relaxed) {
            let slot = self.data.first_mut().unwrap();
            core::mem::swap(slot, &mut self.controls.held_job.lock().unwrap());
        }
        &mut self.data
    }
}

impl<T> AsRef<[T]> for Slots<T, true> {
    fn as_ref(&self) -> &[T] {
        if self.controls.cancel_scan.swap(false, Ordering::Relaxed) {
            self.controls.pulse.store(true, Ordering::Relaxed);
        }
        &self.data
    }
}

impl<T> AsMut<[T]> for Slots<T, true> {
    fn as_mut(&mut self) -> &mut [T] {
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
    evaluate(include_str!(
        "cases/handled_rejections_and_reaction_jobs.js"
    ));
    assert!(realm.has_unhandled_rejection().unwrap());
    assert!(realm.has_unhandled_rejection().unwrap());
    evaluate(include_str!(
        "cases/handled_rejections_and_reaction_jobs_2.js"
    ));
    assert!(!realm.has_unhandled_rejection().unwrap());
    assert!(advance(&realm).unwrap());
    assert!(realm.has_unhandled_rejection().unwrap());
    evaluate(include_str!(
        "cases/handled_rejections_and_reaction_jobs_3.js"
    ));
    assert!(!realm.has_unhandled_rejection().unwrap());
    assert!(advance(&realm).unwrap());
    assert_eq!(
        evaluate(include_str!("cases/read_observed.js")),
        Value::Number(17.0)
    );
    assert!(!realm.has_unhandled_rejection().unwrap());
}

/// Property access cannot impersonate the internal promise brand. Reentry
/// while borrowing text returns Busy, and the lease remains usable.
#[test]
fn identity_and_exclusion() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let code = program(include_str!("cases/identity_and_exclusion.js"));
    let ValueHandle::String(id) = run(pin!(realm.execute_value(&code))).unwrap() else {
        panic!("expected string");
    };
    let inner = realm
        .with_string(id, |_| realm.has_unhandled_rejection())
        .unwrap();
    assert!(matches!(inner, Err(ExecutionError::Busy)));
    let inner = realm.with_string(id, |_| realm.has_ready_job()).unwrap();
    assert!(matches!(inner, Err(ExecutionError::Busy)));
    assert!(realm.has_unhandled_rejection().unwrap());
    let inner = realm
        .with_string(id, |_| realm.unhandled_rejections())
        .unwrap();
    assert!(matches!(inner, Err(ExecutionError::Busy)));
    let Some(promise) = run(pin!(
        realm.execute_object(&program(include_str!("cases/read_p.js")))
    ))
    .unwrap() else {
        panic!("expected promise");
    };
    assert_eq!(
        realm.unhandled_rejections().unwrap(),
        UnhandledRejections::One(promise)
    );
}

/// Passive host scans can find the sole rejection even after the
/// guest has used its entire initial grant. They leave usage unchanged.
#[test]
fn scans_preserve_guest_credit() {
    let code = program(include_str!("cases/scans_preserve_guest_credit.js"));
    for mut policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        execute(&realm, &code).unwrap();
        let spent = realm
            .snapshot(&mut Output::new(Encoding::Fixed))
            .unwrap()
            .budget()
            .used(Resource::Fuel);
        policy.set(Resource::Fuel, Limit::Finite(spent));
        let replay = Realm::new(&Local, &policy);
        let Some(id) = run(pin!(replay.execute_object(&code))).unwrap() else {
            panic!("expected promise");
        };
        assert!(replay.has_unhandled_rejection().unwrap());
        assert_eq!(
            replay.unhandled_rejections().unwrap(),
            UnhandledRejections::One(id)
        );
        let after = replay.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
        assert_eq!(after.budget().used(Resource::Fuel), spent);
    }
}

/// Both snapshot codecs retain the rejected promise and a pending job
/// that installs its first handler. Draining leaves a handled rejection.
#[test]
fn restored_and_uninterrupted_observations_match() {
    let policy = Policy::default();
    let code = program(include_str!(
        "cases/restored_and_uninterrupted_observations_match.js"
    ));
    let read = program(include_str!("cases/read_observed.js"));
    let promise = program(include_str!("cases/read_p.js"));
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
            let Some(id) = run(pin!(realm.execute_object(&promise))).unwrap() else {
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
        let code = program(include_str!("cases/final_heap_view_is_checked.js"));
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
        let Some(id) = run(pin!(realm.execute_object(&program(source)))).unwrap() else {
            panic!("expected promise");
        };
        id
    };
    let observe = || realm.unhandled_rejections().unwrap();
    assert_eq!(observe(), UnhandledRejections::None);
    let first = object(include_str!(
        "cases/sole_rejection_uses_promise_identity.js"
    ));
    assert_eq!(observe(), UnhandledRejections::One(first));
    let second = object(include_str!(
        "cases/sole_rejection_uses_promise_identity_2.js"
    ));
    assert_ne!(first, second);
    assert_eq!(observe(), UnhandledRejections::Multiple);
    let child = object(include_str!(
        "cases/sole_rejection_uses_promise_identity_3.js"
    ));
    assert_eq!(observe(), UnhandledRejections::One(second));
    assert!(advance(&realm).unwrap());
    assert_eq!(observe(), UnhandledRejections::Multiple);
    object(include_str!(
        "cases/sole_rejection_uses_promise_identity_4.js"
    ));
    assert_eq!(observe(), UnhandledRejections::One(child));
    object(include_str!(
        "cases/sole_rejection_uses_promise_identity_5.js"
    ));
    assert_eq!(observe(), UnhandledRejections::None);
}

/// Stop on the second rejection, regardless of subsequent promises.
/// Do not publish the first identity if the second view faults.
#[test]
fn second_rejection_requires_a_checked_view() {
    let code = program(include_str!(
        "cases/second_rejection_requires_a_checked_view.js"
    ));
    let third = program(include_str!(
        "cases/second_rejection_requires_a_checked_view_2.js"
    ));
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

/// A stopped guest write cannot publish a partial promise or report a
/// clean scan. A fresh realm on the same host is still usable.
#[test]
fn failed_write_has_no_observable_promise_state() {
    let stop = program(include_str!(
        "cases/failed_write_has_no_observable_promise_state.js"
    ));
    let fresh = program(include_str!(
        "cases/failed_write_has_no_observable_promise_state_2.js"
    ));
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
        assert!(matches!(
            realm.has_ready_job(),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        let other = Realm::new(&host, &policy);
        assert_eq!(execute(&other, &fresh).unwrap(), Value::Number(8.0));
        assert!(!other.has_unhandled_rejection().unwrap());
    }
}

/// A synchronous throw may leave a ready callback and an unready
/// reaction. Observing the queue preserves both and their effects.
#[test]
fn passive_inspection_preserves_async_effects() {
    let start = program(include_str!(
        "cases/passive_inspection_preserves_async_effects.js"
    ));
    let count = program(include_str!("cases/read_seen.js"));
    let finish = program(include_str!(
        "cases/passive_inspection_preserves_async_effects_2.js"
    ));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let policy = Policy::default();
        let original = Realm::new(&Local, &policy);
        assert!(matches!(
            execute(&original, &start),
            Err(ExecutionError::Exception(value)) if value.object().is_some()
        ));
        let mut out = Output::new(encoding);
        let checkpoint = original.snapshot(&mut out).unwrap();
        let restored = run(pin!(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut out.input()
        )))
        .unwrap();
        for realm in [&original, &restored] {
            assert!(realm.has_ready_job().unwrap());
            assert!(realm.has_ready_job().unwrap());
            assert!(!realm.has_unhandled_rejection().unwrap());
            assert_eq!(execute(realm, &count).unwrap(), Value::Number(0.0));
            assert!(advance(realm).unwrap());
            assert!(!realm.has_ready_job().unwrap());
            assert!(realm.has_unhandled_rejection().unwrap());
            execute(realm, &finish).unwrap();
            assert!(!realm.has_unhandled_rejection().unwrap());
            assert!(realm.has_ready_job().unwrap());
            assert!(advance(realm).unwrap());
            assert!(realm.has_ready_job().unwrap());
            assert_eq!(execute(realm, &count).unwrap(), Value::Number(1.0));
            assert!(advance(realm).unwrap());
            assert!(!realm.has_ready_job().unwrap());
            assert_eq!(execute(realm, &count).unwrap(), Value::Number(2.0));
        }
    }
}

/// A pending import stays visible on restore without a grant. Neither a
/// passive check nor an ordinary job step can reveal or execute the request.
#[test]
fn ready_import_still_requires_authority() {
    let host = Probe::default();
    let policy = Policy::default();
    host.controls.imports.set(true);
    let original = Realm::new(&host, &policy);
    execute(
        &original,
        &program(include_str!(
            "cases/ready_import_still_requires_authority.js"
        )),
    )
    .unwrap();
    let mut out = Output::new(Encoding::Varint);
    let saved = original.snapshot(&mut out).unwrap();
    host.controls.imports.set(false);
    let realm = run(pin!(Realm::restore(
        &host,
        &policy,
        &saved,
        &mut out.input()
    )))
    .unwrap();
    assert!(realm.has_ready_job().unwrap());
    assert!(matches!(
        realm.pending_module(|_| panic!("missing grant")),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::ModuleLoader
        )))
    ));
    assert!(matches!(
        advance(&realm),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::ModuleLoader
        )))
    ));
    assert!(realm.has_ready_job().unwrap());
    assert_eq!(
        original
            .pending_module(|request| request.specifier().iter().copied().eq("dep".encode_utf16()))
            .unwrap(),
        Some(true)
    );
}

/// Passive observations consume no execution credit. A short
/// queue view can retry. Cancellation on the final read remains latched.
#[test]
fn passive_queue_checks_are_free_and_cancellable() {
    let submit = program(include_str!(
        "cases/passive_queue_checks_are_free_and_cancellable.js"
    ));
    for preset in [Policy::default(), Policy::permissive()] {
        for units in [0, 1] {
            let mut policy = preset.clone();
            policy.set(Resource::Fuel, Limit::Finite(units));
            let realm = Realm::new(&Local, &policy);
            assert!(!realm.has_ready_job().unwrap());
            assert!(!advance(&realm).unwrap());
        }
        let host = Probe::default();
        let realm = Realm::new(&host, &preset);
        execute(&realm, &submit).unwrap();
        let spent = || {
            realm
                .snapshot(&mut Output::new(Encoding::Fixed))
                .unwrap()
                .budget()
                .used(Resource::Fuel)
        };
        let before = spent();
        let controls = &host.controls;
        controls.reads.store(0, Ordering::Relaxed);
        controls.short_at.store(1, Ordering::Relaxed);
        assert!(matches!(
            realm.has_ready_job(),
            Err(ExecutionError::Fault(Fault::Capacity))
        ));
        controls.short_at.store(0, Ordering::Relaxed);
        assert!(realm.has_ready_job().unwrap());
        assert_eq!(spent(), before);
        controls.reads.store(0, Ordering::Relaxed);
        controls.cancel_at.store(1, Ordering::Relaxed);
        assert!(matches!(
            realm.has_ready_job(),
            Err(ExecutionError::Fault(Fault::Cancelled))
        ));
        controls.cancelled.store(false, Ordering::Relaxed);
        assert!(matches!(
            advance(&realm),
            Err(ExecutionError::Fault(Fault::Cancelled))
        ));
    }
}

/// A foreign dormant row cannot select an unregistered callback even
/// when both realms use the same local promise, function and slot IDs.
#[test]
fn reject_foreign_reaction_before_settlement() {
    let host = Probe::default();
    let policy = Policy::default();
    let a = Realm::new(&host, &policy);
    let b = Realm::new(&host, &policy);
    let setup = program(include_str!(
        "cases/reject_foreign_reaction_before_settlement.js"
    ));
    for (realm, registration) in [
        (
            &a,
            include_str!("cases/reject_foreign_reaction_before_settlement_2.js"),
        ),
        (
            &b,
            include_str!("cases/reject_foreign_reaction_before_settlement_3.js"),
        ),
    ] {
        execute(realm, &setup).unwrap();
        execute(realm, &program(registration)).unwrap();
    }
    let finish = program(include_str!(
        "cases/reject_foreign_reaction_before_settlement_4.js"
    ));
    // The first exchange displaces a live row. The second supplies
    // it to the other realm while resolving the matching promise.
    for realm in [&a, &b] {
        host.controls.exchange_job.store(true, Ordering::Relaxed);
        assert!(matches!(
            execute(realm, &finish),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
}

/// A rejection and its generation must come from the same leased heap.
#[test]
fn monitor_waiting_for_compaction_issues_a_current_promise() {
    let host = Probe::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    execute(
        &realm,
        &program(include_str!(
            "cases/restored_and_uninterrupted_observations_match.js"
        )),
    )
    .unwrap();
    let before = realm.unhandled_rejections().unwrap();
    let gate = Arc::new(std::sync::Barrier::new(2));
    let observed = std::thread::scope(|scope| {
        let monitor = scope.spawn(|| {
            BEFORE_LEASE.set(Some(Arc::clone(&gate)));
            realm.unhandled_rejections().unwrap()
        });
        gate.wait();
        let snapshot = realm.snapshot(&mut Output::new(Encoding::Fixed));
        gate.wait();
        snapshot.unwrap();
        monitor.join().unwrap()
    });
    let current = realm.unhandled_rejections().unwrap();
    assert_ne!(current, before);
    assert_eq!(observed, current);
    let UnhandledRejections::One(id) = current else {
        panic!()
    };
    assert!(realm.owns_object(id));
    assert!(advance(&realm).unwrap());
    assert!(!realm.has_unhandled_rejection().unwrap());
}

/// Automatic GC stops ready jobs on cancellation during eligibility or tracing.
#[test]
fn monitor_jobs_after_gc_cancellation() {
    enum Phase {
        Eligibility,
        Trace,
    }

    let setup = program(include_str!("cases/gc_pressure.js"));
    let trigger = program(&format!(
        include_str!("cases/gc_trigger.js.in"),
        " ".repeat(1 << 20)
    ));
    for phase in [None, Some(Phase::Trace), Some(Phase::Eligibility)] {
        let host = Probe::default();
        let policy = Policy::default();
        let realm = Realm::new(&host, &policy);
        execute(&realm, &setup).unwrap();
        assert!(realm.has_ready_job().unwrap());
        let cancel = phase.map(|phase| match phase {
            Phase::Eligibility => &host.controls.cancel_scan,
            Phase::Trace => &host.controls.cancel_gc,
        });
        if let Some(flag) = cancel {
            flag.store(true, Ordering::Relaxed);
        }
        let result = execute(&realm, &trigger);
        if let Some(flag) = cancel {
            assert!(!flag.load(Ordering::Relaxed));
            assert!(
                matches!(result, Err(ExecutionError::Fault(Fault::Cancelled))),
                "{result:?}"
            );
            assert!(!host.controls.pulse.load(Ordering::Relaxed));
            let next = advance(&realm);
            assert!(
                matches!(next, Err(ExecutionError::Fault(Fault::Cancelled))),
                "{next:?}"
            );
        } else {
            result.unwrap();
            assert!(advance(&realm).unwrap());
        }
    }
}

/// Cancelling an idle snapshot's scan leaves guest execution available.
#[test]
fn cancelled_snapshot_scan_preserves_ready_job() {
    let setup = program(include_str!("cases/gc_pressure.js"));
    let host = Probe::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    execute(&realm, &setup).unwrap();
    host.controls.cancel_scan.store(true, Ordering::Relaxed);
    assert!(matches!(
        realm.snapshot(&mut Output::new(Encoding::Fixed)),
        Err(jillclimb::SnapshotError::Fault(Fault::Cancelled))
    ));
    realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
    assert!(advance(&realm).unwrap());
}
