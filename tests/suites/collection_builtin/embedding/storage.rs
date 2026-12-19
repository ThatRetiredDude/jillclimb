//! Public collection restore and nested JSON calls with a single changed host view.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use jillclimb::{
    CollectionAccess, CollectionHost, CollectionSlot, CompileOptions, ExecutionError,
    ExtensionHost, Fault, Host, Policy, Pristine, Realm, SnapshotError, Value, compile,
};
use jillclimb_host::run;
use jillclimb_snapshot::{Atom, Structure, StructureCallback, Writer};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    (JsonBuffer, $request:ident, $ty:ty) => {
        storage!(checked JsonBuffer, $request, $ty);
    };
    (checked $buffer:ident, $request:ident, $ty:ty) => {
        type $buffer = Buffer<$ty>;

        async fn $request(&self, count: usize) -> Result<Self::$buffer, Self::Error> {
            let slots = jillclimb_host::storage(count + 1)?;
            self.0.live.fetch_add(1, Relaxed);
            Ok(Buffer {
                swap: None,
                slots,
                state: Arc::clone(&self.0),
            })
        }
    };
    ($buffer:ident, $request:ident, $ty:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $ty);
    };
}

const SETUP: &str = include_str!("storage_cases/setup.js");

const CHECK: &str = include_str!("storage_cases/check.js");

#[derive(Default)]
struct State {
    swap_root: Arc<Mutex<Option<jillclimb::RootSlot>>>,
    growing_root: std::sync::OnceLock<std::sync::Barrier>,
    views: AtomicUsize,
    live: AtomicUsize,
    alter: AtomicUsize,
    reverse: AtomicUsize,
    shift: AtomicUsize,
    cancel_view: AtomicUsize,
    grow: AtomicBool,
    fail_drop: AtomicBool,
    fail_view: AtomicBool,
}

impl State {
    /// Perturb one lookup at a time along the preceding successful path.
    fn check_views(&self, capacity_fault: impl Fn() -> bool) {
        let count = self.views.load(Relaxed);
        assert!(count > 2);
        assert_eq!(self.live.load(Relaxed), 0);
        for grow in [false, true] {
            self.grow.store(grow, Relaxed);
            for at in 1..=count {
                self.views.store(0, Relaxed);
                self.alter.store(at, Relaxed);
                assert!(capacity_fault(), "view {at}/{count}, grow {grow}");
                assert_eq!(self.live.load(Relaxed), 0);
            }
        }
        self.alter.store(0, Relaxed);
    }

    fn length(&self, slots: usize) -> usize {
        assert!(!self.fail_view.swap(false, Relaxed), "collection loan");
        let n = self.views.fetch_add(1, Relaxed) + 1;
        if n != self.alter.load(Relaxed) {
            slots
        } else if self.grow.load(Relaxed) {
            slots + 1
        } else {
            slots - 1
        }
    }
}

struct Buffer<T> {
    swap: Option<Arc<Mutex<Option<T>>>>,
    slots: Vec<T>,
    state: Arc<State>,
}

impl<T> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
        let n = self.state.length(self.slots.len() - 1);
        &self.slots[..n]
    }
}

impl<T> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        let n = self.state.length(self.slots.len() - 1);
        if self.state.views.load(Relaxed) == self.state.shift.load(Relaxed) {
            return &mut self.slots[1..];
        }
        if self.state.views.load(Relaxed) == self.state.reverse.load(Relaxed) {
            self.slots[..n].reverse();
        }
        if let Some(swap) = &self.swap
            && let Some(other) = swap.lock().unwrap().as_mut()
        {
            std::mem::swap(&mut self.slots[0], other);
        }
        &mut self.slots[..n]
    }
}

impl<T> Drop for Buffer<T> {
    fn drop(&mut self) {
        self.state.live.fetch_sub(1, Relaxed);
        assert!(!self.state.fail_drop.swap(false, Relaxed));
    }
}

struct Slots(Arc<State>);

impl Host for Slots {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        let at = self.0.cancel_view.load(Relaxed);
        at != 0 && self.0.views.load(Relaxed) >= at
    }
}

impl jillclimb::RootHost for Slots {
    type Lock<T: Send> = jillclimb_host::RealmSlot<T>;
    type RootSlots = Buffer<jillclimb::RootSlot>;

    fn root_slots(&self, len: usize) -> Result<Self::RootSlots, Fault<Self::Error>> {
        if let Some(gate) = self.0.growing_root.get() {
            let _ = gate.wait();
            let _ = gate.wait();
        }
        let slots = jillclimb_host::storage(len + 1).map_err(Fault::Host)?;
        self.0.live.fetch_add(1, Relaxed);
        Ok(Buffer {
            swap: Some(Arc::clone(&self.0.swap_root)),
            slots,
            state: Arc::clone(&self.0),
        })
    }
}

impl CollectionHost for Slots {
    type Error = TryReserveError;

    storage!(checked CollectionBuffer, collection_buffer, CollectionSlot);
}

struct Checked(Arc<State>, Slots);

impl Default for Checked {
    fn default() -> Self {
        let state = Arc::new(State::default());
        Self(Arc::clone(&state), Slots(state))
    }
}

impl CollectionAccess for Checked {
    type CollectionError = TryReserveError;
    type Tables = Slots;

    fn collection_provider(&self) -> &Slots {
        &self.1
    }
}

impl Host for Checked {
    type Error = TryReserveError;
    fn cancelled(&self) -> bool {
        false
    }
}

impl ExtensionHost for Checked {}

impl jillclimb::RootHost for Checked {
    type Lock<T: Send> = jillclimb_host::RealmSlot<T>;
    type RootSlots = Buffer<jillclimb::RootSlot>;

    fn root_slots(&self, len: usize) -> Result<Self::RootSlots, Fault<Self::Error>> {
        self.1.root_slots(len)
    }
}

jillclimb_host::implement_storage!(Checked => storage; collections = custom, roots);

struct RootWriter<F> {
    output: Output,
    edit: Option<F>,
    host_roots: bool,
    first: bool,
}

impl<F> RootWriter<F> {
    fn new(edit: F) -> Self {
        Self {
            output: Output::new(Encoding::Fixed),
            edit: Some(edit),
            host_roots: false,
            first: false,
        }
    }
}

impl<F: FnOnce()> Writer for RootWriter<F> {
    type Error = <Output as Writer>::Error;
    const STRUCTURE: Option<StructureCallback<Self, Self::Error>> = Some(|writer, event| {
        // Heap records also contain fields named "root".
        if event == Structure::Begin("host_roots") {
            writer.host_roots = true;
        }
        if (writer.first || (writer.host_roots && event == Structure::Begin("root")))
            && let Some(edit) = writer.edit.take()
        {
            edit();
        }
        Ok(())
    });

    fn write(&mut self, atom: Atom) -> Result<(), Self::Error> {
        self.output.write(atom)
    }
}

fn check_execution(body: &str) {
    let host = Checked::default();
    let source = format!(
        include_str!("storage_cases/check_execution.js.in"),
        body = body
    );
    let policy = Policy::default();
    let program = run(compile(&host, &source, CompileOptions::default(), &policy)).unwrap();
    let template = run(Pristine::new(&host, &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let execute = || {
            let realm = Realm::from_template(&host, &policy, &template);
            run(realm.execute(&program))
        };
        host.0.views.store(0, Relaxed);
        assert_eq!(execute().unwrap(), Value::Boolean(true));
        host.0
            .check_views(|| matches!(execute(), Err(ExecutionError::Fault(Fault::Capacity))));
        assert_eq!(execute().unwrap(), Value::Boolean(true));
    }
}

/// No guest catch can intercept a capacity fault, including one during
/// a later lookup or a copy into a replacement buffer.
#[test]
fn execution_views() {
    check_execution(&format!(
        include_str!("storage_cases/execution_views.js.in"),
        SETUP = SETUP,
        CHECK = CHECK
    ));
}

/// A nested serializer grows scratch storage while a reviver still owns
/// its records. Every JSON and collection view must retain its accepted length.
#[test]
fn nested_json_views() {
    check_execution(include_str!("storage_cases/nested_json_views.js"));
}

/// An interrupted mark must refund scratch before a snapshot can retry.
#[test]
fn interrupted_mark_refunds_scratch() {
    use jillclimb::Resource;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let host = Checked::default();
    let policy = Policy::default();
    let setup = run(compile(&host, SETUP, CompileOptions::default(), &policy)).unwrap();
    let check = run(compile(&host, CHECK, CompileOptions::default(), &policy)).unwrap();
    let live = Realm::new(&host, &policy);
    run(live.execute(&setup)).unwrap();
    let before = live.used(Resource::MemoryBytes).unwrap();
    let fuel = live.used(Resource::Fuel).unwrap();
    for _ in 0..2 {
        host.0.fail_view.store(true, Relaxed);
        let snapshot = AssertUnwindSafe(|| live.snapshot(&mut Output::new(Encoding::Varint)));
        let panic = catch_unwind(snapshot).unwrap_err();
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"collection loan"));
        assert_eq!(live.used(Resource::MemoryBytes).unwrap(), before);
        assert_eq!(live.used(Resource::Fuel).unwrap(), fuel);
    }
    let mut out = Output::new(Encoding::Varint);
    let checkpoint = live.snapshot(&mut out).unwrap();
    let replay = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    assert_eq!(run(replay.execute(&check)).unwrap(), Value::Boolean(true));
    assert_eq!(run(live.execute(&check)).unwrap(), Value::Boolean(true));
}

/// A single incorrect read or write during restore remains a typed
/// storage fault, even while matching heap objects to their collection.
#[test]
fn restore_views() {
    let host = Checked::default();
    let policy = Policy::default();
    let setup = run(compile(&host, SETUP, CompileOptions::default(), &policy)).unwrap();
    let check = run(compile(&host, CHECK, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&host, &policy);
            run(live.execute(&setup)).unwrap();
            let mut out = Output::new(encoding);
            let checkpoint = live.snapshot(&mut out).unwrap();
            drop(live);
            let restore = || {
                run(Realm::restore(
                    &host,
                    &policy,
                    &checkpoint,
                    &mut out.input(),
                ))
            };
            host.0.views.store(0, Relaxed);
            drop(restore().unwrap());
            host.0
                .check_views(|| matches!(restore(), Err(SnapshotError::Fault(Fault::Capacity))));
            let replay = restore().unwrap();
            assert_eq!(run(replay.execute(&check)).unwrap(), Value::Boolean(true));
        }
    }
}

/// A nested computed insertion rechecks both tables after guest calls.
/// An incorrect view anywhere in the lookup, callback or update must escape.
#[test]
fn computed_insertion_views() {
    check_execution(include_str!("storage_cases/computed_insertion_views.js"));
}

/// Grouping checks every view when creating, extending and looking up
/// groups. After refusal a fresh realm must preserve the input identities.
#[test]
fn grouping_views() {
    check_execution(include_str!("storage_cases/grouping_views.js"));
}

/// A pending raw ID must not be reinterpreted if the host lends control
/// back while growing the root table. Both objects survive the collection.
#[test]
fn root_growth_keeps_the_input_number_until_admitted() {
    use jillclimb::{Budget, GcSlot, ObjectId, Resource, RootSlot};
    use jillclimb_gc::Gc;
    use jillclimb_host_roots::Roots;

    let host = Checked::default();
    let mut budget = Budget::new(&Policy::default());
    let roots = Roots::new(&host.1, &mut budget);
    let object = |n| Value::Object(ObjectId::new(n));
    let first = roots.own(&mut budget, object(2)).unwrap();
    let collect = || {
        let mut slots: [GcSlot; 3] = core::array::from_fn(|_| GcSlot::default());
        let mut gc = Gc::new(&mut slots, [3, 0, 0, 0, 0, 0, 0, 0], &|| false)?;
        let mut trace = roots.gc_roots(&mut gc)?;
        let input = trace.collector().object(ObjectId::new(1))?;
        while trace.collector().pop()?.is_some() {}
        trace.collector().plan()?;
        trace.compact()?.object(input)
    };
    let gate = host
        .0
        .growing_root
        .get_or_init(|| std::sync::Barrier::new(2));
    let (nested, second) = std::thread::scope(|threads| {
        let pending = threads.spawn(|| roots.own(&mut budget, object(1)));
        let _ = gate.wait();
        let nested = collect();
        let _ = gate.wait();
        (nested, pending.join().unwrap().unwrap())
    });
    assert_ne!(first.get().unwrap(), second.get().unwrap());
    assert!(matches!(nested, Err(Fault::InvalidState)));
    assert_eq!(collect().unwrap(), ObjectId::new(0));
    assert_eq!(second.get().unwrap(), object(0));
    assert_eq!(first.get().unwrap(), object(1));
    assert_eq!(
        budget.used(Resource::MemoryBytes),
        2 * size_of::<RootSlot>()
    );
}

/// A bad host loan cannot consume an identity or retain an uncharged root
/// table. Retry must charge the full delta and preserve every earlier handle.
#[test]
fn rejected_root_append() {
    use jillclimb::{Budget, Limit, Resource, RootSlot};
    use jillclimb_host_roots::Roots;

    // First allocation, growth with a live prefix, and spare capacity.
    for warm in [0_u32, 1, 3] {
        for grow in [false, true] {
            let attempt = |at| {
                let host = Checked::default();
                let limit = 8 * size_of::<RootSlot>();
                let mut policy = Policy::default();
                policy.set(Resource::MemoryBytes, Limit::Finite(limit));
                let mut budget = Budget::new(&policy);
                let roots = Roots::new(&host.1, &mut budget);
                let mut handles = Vec::new();
                for i in 0..warm {
                    let v = roots.own(&mut budget, Value::Number(f64::from(i))).unwrap();
                    handles.push(v);
                }
                let live = host.0.live.load(Relaxed);
                host.0.views.store(0, Relaxed);
                host.0.grow.store(grow, Relaxed);
                host.0.alter.store(at, Relaxed);
                let result = roots.own(&mut budget, Value::Null);
                let views = host.0.views.load(Relaxed);
                host.0.alter.store(0, Relaxed);
                let v = if at == 0 {
                    result.unwrap()
                } else {
                    assert!(matches!(result, Err(Fault::Capacity)));
                    // Growth still needs a funded allocation after refusal.
                    if warm <= 1 {
                        let remaining = limit - budget.used(Resource::MemoryBytes);
                        let mut full = budget
                            .reserve(&host.1, jillclimb::live::MemoryBytes, remaining)
                            .unwrap();
                        let unpaid = roots.own(&mut full, Value::Null);
                        assert!(
                            matches!(unpaid, Err(Fault::Exhausted(Resource::MemoryBytes))),
                            "{unpaid:?}"
                        );
                    }
                    assert_eq!(host.0.live.load(Relaxed), live);
                    roots.own(&mut budget, Value::Null).unwrap()
                };
                assert_eq!(v.id().index(), u64::from(warm));
                assert_eq!(v.get().unwrap(), Value::Null);
                assert_eq!(
                    budget.used(Resource::MemoryBytes),
                    (handles.len() + 1).next_power_of_two() * size_of::<RootSlot>()
                );
                for (i, handle) in (0..warm).zip(&handles) {
                    assert_eq!(handle.get().unwrap(), Value::Number(f64::from(i)));
                }
                views
            };
            for at in (1..=attempt(0)).rev() {
                attempt(at);
            }
        }
    }
}

/// A short staging loan occurs before any visible slot moves.
#[test]
fn idle_realm_retries_root_staging() {
    use jillclimb::ValueHandle;

    let host = Checked::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let a = realm.retain(ValueHandle::Null).unwrap();
    let b = realm.retain(ValueHandle::Boolean(true)).unwrap();
    let mut stream = Output::new(Encoding::Fixed);
    // Pack once, mark both roots, then read and write each staged row.
    host.0.views.store(0, Relaxed);
    host.0.alter.store(7, Relaxed);
    assert!(matches!(
        realm.snapshot(&mut stream),
        Err(SnapshotError::Fault(Fault::Capacity))
    ));
    host.0.alter.store(0, Relaxed);
    assert_eq!(realm.value_handle(&a).unwrap(), ValueHandle::Null);
    assert_eq!(realm.value_handle(&b).unwrap(), ValueHandle::Boolean(true));
    realm.snapshot(&mut stream).unwrap();
}

/// Moving complete rows between edits must not relocate one handle twice.
#[test]
fn root_trace_refuses_a_repeated_identity() {
    use jillclimb::{GcSlot, ObjectId};
    use jillclimb_gc::Gc;
    use jillclimb_host_roots::Roots;

    let host = Checked::default();
    let mut budget = jillclimb::Budget::new(&Policy::default());
    let roots = Roots::new(&host.1, &mut budget);
    let object = |n| Value::Object(ObjectId::new(n));

    let a = roots.own(&mut budget, object(2)).unwrap();
    let b = roots.own(&mut budget, object(1)).unwrap();
    let mut slots: [GcSlot; 3] = core::array::from_fn(|_| GcSlot::default());
    let mut gc = Gc::new(&mut slots, [3, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    // Packing borrows once. The third loan repeats the first marked row.
    host.0.views.store(0, Relaxed);
    host.0.reverse.store(3, Relaxed);
    assert!(matches!(roots.gc_roots(&mut gc), Err(Fault::InvalidState)));
    host.0.views.store(0, Relaxed);
    host.0.reverse.store(1, Relaxed);
    assert_eq!(a.get().unwrap(), object(2));
    assert_eq!(b.get().unwrap(), object(1));

    // Marking changed no handles. Restart with a fresh plan.
    let mut gc = Gc::new(&mut slots, [3, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    let mut trace = roots.gc_roots(&mut gc).unwrap();
    while trace.collector().pop().unwrap().is_some() {}
    trace.collector().plan().unwrap();

    // After staging 2 to 1, the third loan presents that same row for 1 to 0.
    host.0.views.store(0, Relaxed);
    host.0.reverse.store(3, Relaxed);
    let result = trace.compact();
    host.0.views.store(0, Relaxed);
    host.0.reverse.store(1, Relaxed);
    assert_eq!(a.get().unwrap(), object(2));
    assert_eq!(b.get().unwrap(), object(1));
    assert!(matches!(result, Err(Fault::InvalidState)));

    // Keeping object 0 on retry makes both IDs stable. Even an unchanged
    // ID must replace the abandoned 2-to-1 move before switching sides.
    let mut gc = Gc::new(&mut slots, [3, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    let mut trace = roots.gc_roots(&mut gc).unwrap();
    trace.collector().value(object(0)).unwrap();
    while trace.collector().pop().unwrap().is_some() {}
    trace.collector().plan().unwrap();
    trace.compact().unwrap();
    assert_eq!(a.get().unwrap(), object(2));
    assert_eq!(b.get().unwrap(), object(1));

    // Abandoning even a complete staged bank leaves both handles intact.
    let mut gc = Gc::new(&mut slots, [3, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    let mut trace = roots.gc_roots(&mut gc).unwrap();
    while trace.collector().pop().unwrap().is_some() {}
    trace.collector().plan().unwrap();
    drop(trace.stage().unwrap());
    assert_eq!(a.get().unwrap(), object(2));
    assert_eq!(b.get().unwrap(), object(1));

    // The following collection can discard object 0 and relocate both handles.
    let mut gc = Gc::new(&mut slots, [3, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    let mut trace = roots.gc_roots(&mut gc).unwrap();
    while trace.collector().pop().unwrap().is_some() {}
    trace.collector().plan().unwrap();
    trace.compact().unwrap();
    assert_eq!(a.get().unwrap(), object(1));
    assert_eq!(b.get().unwrap(), object(0));
}

/// Applying the same mapping twice would silently move object 2 to 1 and then 0.
#[test]
fn host_roots_relocate_once_with_their_mark() {
    use jillclimb::{GcSlot, ObjectId};
    use jillclimb_gc::Gc;
    use jillclimb_host_roots::Roots;

    let host = Checked::default();
    let mut budget = jillclimb::Budget::new(&Policy::default());
    let roots = Roots::new(&host.1, &mut budget);
    let object = |n| Value::Object(ObjectId::new(n));

    let root = roots.own(&mut budget, object(2)).unwrap();
    let mut slots = [GcSlot::default(); 3];
    let mut gc = Gc::new(&mut slots, [3, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    drop(roots.gc_roots(&mut gc).unwrap());
    assert_eq!(root.get().unwrap(), object(2));
    let premature = roots.gc_roots(&mut gc).unwrap();
    assert!(matches!(premature.compact(), Err(Fault::InvalidState)));
    let mut trace = roots.gc_roots(&mut gc).unwrap();
    let mut other_slots = [GcSlot::default(); 3];
    let mut other = Gc::new(&mut other_slots, [3, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    assert!(matches!(
        roots.gc_roots(&mut other),
        Err(Fault::InvalidState)
    ));
    let before = budget.used(jillclimb::Resource::MemoryBytes);
    assert!(matches!(
        roots.own(&mut budget, object(0)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(jillclimb::Resource::MemoryBytes), before);
    let alias = root.try_clone().unwrap();
    drop(root);
    trace.collector().value(object(1)).unwrap();
    while trace.collector().pop().unwrap().is_some() {}
    trace.collector().plan().unwrap();
    trace.compact().unwrap();
    assert!(matches!(roots.gc_roots(&mut gc), Err(Fault::InvalidState)));
    assert_eq!(alias.get().unwrap(), object(1));
    assert_eq!(roots.own(&mut budget, object(1)).unwrap(), alias);
    assert_eq!(budget.used(jillclimb::Resource::MemoryBytes), before);
}

/// A host can move opaque slots between the planning and editing loans.
#[test]
fn root_relocation_refuses_a_changed_target() {
    use jillclimb::{GcSlot, ObjectId};
    use jillclimb_gc::Gc;
    use jillclimb_host_roots::Roots;

    let host = Checked::default();
    let mut budget = jillclimb::Budget::new(&Policy::default());
    let roots = Roots::new(&host.1, &mut budget);
    let object = |n| Value::Object(ObjectId::new(n));

    let a = roots.own(&mut budget, object(1)).unwrap();
    let b = roots.own(&mut budget, object(2)).unwrap();
    let mut slots: [GcSlot; 3] = core::array::from_fn(|_| GcSlot::default());
    let mut gc = Gc::new(&mut slots, [3, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    let mut trace = roots.gc_roots(&mut gc).unwrap();
    while trace.collector().pop().unwrap().is_some() {}
    trace.collector().plan().unwrap();

    // Swap two complete rows immediately before the first edit.
    host.0.views.store(0, Relaxed);
    host.0.reverse.store(2, Relaxed);
    assert!(matches!(trace.compact(), Err(Fault::InvalidState)));

    // Repair the row order. Neither handle was changed by the rejected edit.
    host.0.views.store(0, Relaxed);
    host.0.reverse.store(1, Relaxed);
    assert_eq!(a.get().unwrap(), object(1));
    assert_eq!(b.get().unwrap(), object(2));
    let mut gc = Gc::new(&mut slots, [3, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    let mut trace = roots.gc_roots(&mut gc).unwrap();
    while trace.collector().pop().unwrap().is_some() {}
    trace.collector().plan().unwrap();
    trace.compact().unwrap();
    assert_eq!(a.get().unwrap(), object(0));
    assert_eq!(b.get().unwrap(), object(1));
}

/// A replaced row in the final root loan cannot authorize a different callee.
#[test]
fn service_reserves_the_original_callee() {
    use jillclimb_host_roots::{Retain, Roots, prepare_service, service};

    let host = Checked::default();
    let mut budget = jillclimb::Budget::new(&Policy::default());
    let roots = Roots::new(&host.1, &mut budget);
    let callee = jillclimb::ObjectId::new(1);
    let other = Value::Object(jillclimb::ObjectId::new(2));

    let wrong = roots.own(&mut budget, other).unwrap();
    let previous = wrong.key();
    assert!(matches!(service(wrong, callee), Err(Fault::InvalidState)));
    assert!(matches!(roots.resolve(previous), Err(Fault::InvalidState)));
    let before = budget.used(jillclimb::Resource::MemoryBytes);
    let right = roots.own(&mut budget, Value::Object(callee)).unwrap();
    assert_eq!(budget.used(jillclimb::Resource::MemoryBytes), before);
    // A peer can refuse after unlock. Release the tentative service bit
    // without releasing ordinary aliases or paying for another slot.
    let pending = prepare_service(right.try_clone().unwrap(), callee).unwrap();
    drop(pending);
    assert_eq!(right.get().unwrap(), Value::Object(callee));
    let transfer = jillclimb_host_roots::persist(right.try_clone().unwrap()).unwrap();
    let pinned = service(right, callee).unwrap().key();
    assert_eq!(budget.used(jillclimb::Resource::MemoryBytes), before);
    let other = Roots::new(&host.1, &mut jillclimb::Budget::new(&Policy::default()));
    assert!(matches!(other.resolve(pinned), Err(Fault::InvalidState)));
    // Releasing the last local transfer cannot revoke the Wasm service.
    assert_eq!(transfer, pinned);
    assert!(matches!(other.release(transfer), Err(Fault::InvalidState)));
    roots.release(transfer).unwrap();
    assert!(matches!(roots.release(pinned), Err(Fault::InvalidState)));
    assert_eq!(roots.resolve(pinned).unwrap(), Value::Object(callee));
}

/// Publishing a promise's two callbacks needs one checked loan of both rows.
#[test]
fn paired_transfers_publish_together() {
    use jillclimb_host_roots::{Publication, Retain, Roots};

    let host = Checked::default();
    let mut budget = jillclimb::Budget::new(&Policy::default());
    let roots = Roots::new(&host.1, &mut budget);
    let first = roots.own(&mut budget, Value::Boolean(true)).unwrap();
    let second = roots.own(&mut budget, Value::Boolean(false)).unwrap();
    let before = budget.used(jillclimb::Resource::MemoryBytes);

    let mut other = jillclimb::Budget::new(&Policy::default());
    let peer = Roots::new(&host.1, &mut other);
    let foreign = peer.own(&mut other, Value::Boolean(true)).unwrap();
    assert!(matches!(
        Publication::new(&host.1, &mut other)
            .pair(first.try_clone().unwrap(), second.try_clone().unwrap()),
        Err(Fault::InvalidState)
    ));
    for wrong in [foreign.try_clone().unwrap(), first.try_clone().unwrap()] {
        assert!(matches!(
            Publication::new(&host.1, &mut budget).pair(first.try_clone().unwrap(), wrong),
            Err(Fault::InvalidState)
        ));
    }
    assert!(matches!(
        peer.claim(foreign.key()),
        Err(Fault::InvalidState)
    ));
    // Hide the first row during publication, then expose it during cleanup.
    let a = second.try_clone().unwrap();
    let b = first.try_clone().unwrap();
    host.0.shift.store(host.0.views.load(Relaxed) + 1, Relaxed);
    assert!(matches!(
        Publication::new(&host.1, &mut budget).pair(a, b),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(roots.claim(first.key()), Err(Fault::InvalidState)));
    assert!(matches!(
        roots.claim(second.key()),
        Err(Fault::InvalidState)
    ));

    let views = host.0.views.load(Relaxed);
    let (left, right) = Publication::new(&host.1, &mut budget)
        .pair(second, first)
        .unwrap();
    assert_eq!(host.0.views.load(Relaxed), views + 1);
    for (id, value) in [(left, false), (right, true)] {
        let function = roots.claim(id).unwrap();
        assert_eq!(function.get().unwrap(), Value::Boolean(value));
        assert!(matches!(roots.claim(id), Err(Fault::InvalidState)));
        drop(function);
        assert!(matches!(roots.resolve(id), Err(Fault::InvalidState)));
    }
    assert_eq!(budget.used(jillclimb::Resource::MemoryBytes), before);
}

/// A moved row must leave no reclaimable transfer in the spare capacity.
#[test]
fn compacted_root_cannot_replay_a_claim() {
    use jillclimb_gc::Gc;
    use jillclimb_host_roots::{Roots, persist};

    let host = Checked::default();
    let mut budget = jillclimb::Budget::new(&Policy::default());
    let roots = Roots::new(&host.1, &mut budget);

    let discard = roots.own(&mut budget, Value::Undefined).unwrap();
    let keep = roots.own(&mut budget, Value::Null).unwrap();
    let id = persist(keep).unwrap();
    drop(discard);

    let mut gc = Gc::new(&mut [], [0; 8], &|| false).unwrap();
    let mut trace = roots.gc_roots(&mut gc).unwrap();
    trace.collector().plan().unwrap();
    trace.compact().unwrap();
    let claimed = roots.claim(id).unwrap();
    assert_eq!(claimed.get().unwrap(), Value::Null);
    drop(claimed);

    // The host lends the vacated source row in place of the consumed claim.
    host.0.views.store(0, Relaxed);
    host.0.reverse.store(1, Relaxed);
    assert!(matches!(roots.claim(id), Err(Fault::InvalidState)));
}

/// Persisting two roots in order must not save the second transfer alone.
#[test]
fn root_export_retries_after_transfers() {
    let host = Checked::default();
    let policy = Policy::permissive();
    let realm = Realm::new(&host, &policy);
    let held = [SETUP, CHECK].map(|source| {
        let program = run(compile(&host, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute_owned(&program)).unwrap()
    });
    assert_ne!(held[0].id(), held[1].id());
    let transfer = || {
        for root in &held {
            realm.persist(root.try_clone().unwrap()).unwrap();
        }
    };
    let mut stream = RootWriter::new(transfer);
    assert!(matches!(
        realm.snapshot(&mut stream),
        Err(SnapshotError::Busy)
    ));
    assert!(stream.edit.is_none());

    // Ordinary clones and drops leave the transferable count unchanged.
    let mut stream = RootWriter::new(|| drop(held[0].try_clone().unwrap()));
    let checkpoint = realm.snapshot(&mut stream).unwrap();
    assert!(stream.edit.is_none());
    let copy = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut stream.output.input(),
    ))
    .unwrap();
    for root in &held {
        let key = realm.root_key(root).unwrap();
        let saved = checkpoint.object(key).unwrap();
        let live = copy.restored_value(saved).unwrap();
        let transferred = copy.restored_value(saved).unwrap();
        assert_eq!(live.id(), transferred.id());
        assert!(matches!(
            copy.restored_value(saved),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        assert_eq!(realm.claim(key).unwrap().id(), root.id());
    }
}

/// Releasing one root and then transferring another before the roots
/// section must not certify two counts that never coexisted.
#[test]
fn earlier_release_survives_snapshot() {
    let host = Checked::default();
    let policy = Policy::permissive();
    let realm = Realm::new(&host, &policy);
    let [retired, kept] = [SETUP, CHECK].map(|source| {
        let program = run(compile(&host, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute_owned(&program)).unwrap()
    });
    let old = realm.root_key(&retired).unwrap();
    let key = realm.root_key(&kept).unwrap();
    let mut stream = RootWriter::new(|| {
        drop(retired);
        realm.persist(kept.try_clone().unwrap()).unwrap();
    });
    stream.first = true;
    let checkpoint = realm.snapshot(&mut stream).unwrap();
    assert!(stream.edit.is_none());
    let copy = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut stream.output.input(),
    ))
    .unwrap();
    let saved = checkpoint.object(key).unwrap();
    for _ in 0..2 {
        assert_eq!(copy.restored_value(saved).unwrap().id(), kept.id());
    }
    let stale = copy.restored_value(checkpoint.object(old).unwrap());
    assert!(
        matches!(stale, Err(ExecutionError::Fault(Fault::InvalidState))),
        "{stale:?}"
    );
}

/// A host writer cannot split one checkpoint across two object numberings.
#[test]
fn root_export_excludes_compaction() {
    use jillclimb_gc::Gc;
    use jillclimb_host_roots::Roots;
    use jillclimb_snapshot::{Decoder, Encoder};

    const VERSION: u32 = 1;
    let host = Slots(Arc::default());
    let policy = Policy::permissive();
    let mut paid = jillclimb::Budget::new(&policy);
    let roots = Roots::new(&host, &mut paid);
    let object = |id| Value::Object(jillclimb::ObjectId::new(id));
    let first = roots.own(&mut paid, object(1)).unwrap();
    let second = roots.own(&mut paid, object(2)).unwrap();
    let collect = || {
        let mut slots = [jillclimb_gc::GcSlot::default(); 3];
        let mut gc = Gc::new(&mut slots, [3, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
        let mut trace = roots.gc_roots(&mut gc)?;
        while trace.collector().pop()?.is_some() {}
        trace.collector().plan()?;
        trace.compact().map(|_| ())
    };
    let mut nested = None;
    let mut stream = RootWriter::new(|| nested = Some(collect()));
    let mut out = Encoder::new(&host, &mut stream, &paid, VERSION).unwrap();
    roots.write(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let mut reader = stream.output.input();
    let (mut input, mut budget) =
        Decoder::new(&host, &mut reader, &checkpoint, &policy, VERSION).unwrap();
    let copy = Roots::restore(&host, &mut input, &mut budget, |_| Ok(())).unwrap();
    input.reconcile(&budget).unwrap();
    input.finish().unwrap();
    let left = copy.claim_restored(first.id()).unwrap();
    let right = copy.claim_restored(second.id()).unwrap();
    assert_eq!(left.get().unwrap(), object(1));
    assert_eq!(right.get().unwrap(), object(2));
    assert!(matches!(nested, Some(Err(Fault::InvalidState))));
    collect().unwrap();
    assert_eq!(first.get().unwrap(), object(0));
    assert_eq!(second.get().unwrap(), object(1));
}

/// Reusing a saved handle number cannot redirect a live value or steal its reference.
#[test]
fn restored_root_has_a_new_owner() {
    use jillclimb::Budget;
    use jillclimb_host_roots::Roots;
    use jillclimb_snapshot::{Decoder, Encoder};

    let host = Checked::default();
    let host = &host.1;
    let policy = Policy::permissive();
    let mut paid = Budget::new(&policy);
    let source = Roots::new(host, &mut paid);
    let saved = source.own(&mut paid, Value::Number(12.0)).unwrap();
    let mut active = Budget::new(&policy);
    let current = Roots::new(host, &mut active);
    let old = current.own(&mut active, Value::Null).unwrap();
    assert_eq!(old.id(), saved.id());

    let mut stream = Output::new(Encoding::Fixed);
    let mut out = Encoder::new(host, &mut stream, &paid, 1).unwrap();
    // Equal handle numbers and charges cannot authorize a foreign table.
    assert!(matches!(
        current.write(&mut out),
        Err(SnapshotError::Fault(Fault::InvalidState))
    ));
    source.write(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();

    let mut input = stream.input();
    let (mut decoder, mut budget) =
        Decoder::new(host, &mut input, &checkpoint, &policy, 1).unwrap();
    let restored = Roots::restore(host, &mut decoder, &mut budget, |_| Ok(())).unwrap();
    decoder.reconcile(&budget).unwrap();
    decoder.finish().unwrap();
    // A restored owner accepts only the receiving budget.
    assert!(matches!(
        restored.own(&mut paid, Value::Number(12.0)),
        Err(Fault::InvalidState)
    ));
    let new = restored.claim_restored(saved.id()).unwrap();
    assert_eq!(
        restored.own(&mut budget, Value::Number(12.0)).unwrap().id(),
        new.id()
    );
    assert_eq!(old.get().unwrap(), Value::Null);
    assert!(matches!(restored.local(&old), Err(Fault::InvalidState)));
    drop(old);
    assert_eq!(new.get().unwrap(), Value::Number(12.0));
}

/// A changed host view must not publish a duplicate root ID in a checkpoint.
#[test]
fn root_writer_refuses_a_reordered_loan() {
    use jillclimb::Budget;
    use jillclimb_host_roots::Roots;
    use jillclimb_snapshot::{Decoder, Encoder};

    const VERSION: u32 = 1;
    let host = Checked::default();
    let policy = Policy::permissive();
    let mut paid = Budget::new(&policy);
    let roots = Roots::new(&host.1, &mut paid);
    let first = roots.own(&mut paid, Value::Null).unwrap();
    let second = roots.own(&mut paid, Value::Undefined).unwrap();

    // The second loan supplies the first row again.
    host.0.views.store(0, Relaxed);
    host.0.reverse.store(2, Relaxed);
    let mut stream = Output::new(Encoding::Fixed);
    let mut out = Encoder::new(&host.1, &mut stream, &paid, VERSION).unwrap();
    assert!(matches!(
        roots.write(&mut out),
        Err(SnapshotError::Fault(Fault::InvalidState))
    ));

    // Repair the row order and retry with a fresh writer.
    host.0.views.store(0, Relaxed);
    host.0.reverse.store(1, Relaxed);
    let mut stream = Output::new(Encoding::Fixed);
    let mut out = Encoder::new(&host.1, &mut stream, &paid, VERSION).unwrap();
    roots.write(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let mut reader = stream.input();
    let (mut input, mut budget) =
        Decoder::new(&host.1, &mut reader, &checkpoint, &policy, VERSION).unwrap();
    let copy = Roots::restore(&host.1, &mut input, &mut budget, |_| Ok(())).unwrap();
    input.reconcile(&budget).unwrap();
    input.finish().unwrap();
    for original in [&first, &second] {
        let restored = copy.claim_restored(original.id()).unwrap();
        assert_eq!(restored.get().unwrap(), original.get().unwrap());
    }
}

/// After packing, vacant and retired rows must not hide the remaining root.
#[test]
fn vacant_rows_have_no_handle_identity() {
    use jillclimb::{Budget, GcSlot, ObjectId};
    use jillclimb_gc::Gc;
    use jillclimb_host_roots::Roots;
    use jillclimb_snapshot::Encoder;

    // With three rows the last slot is unused. With four it is retired.
    for issued in [3_u32, 4] {
        let host = Checked::default();
        let mut paid = Budget::new(&Policy::permissive());
        let roots = Roots::new(&host.1, &mut paid);
        let object = Value::Object(ObjectId::new(0));
        let first = roots.own(&mut paid, object).unwrap();
        let rest: Vec<_> = (1..issued)
            .map(|id| roots.own(&mut paid, Value::Number(f64::from(id))).unwrap())
            .collect();
        drop(rest);
        let mut slots = [GcSlot::default()];
        let mut gc = Gc::new(&mut slots, [1, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
        drop(roots.gc_roots(&mut gc).unwrap());

        // The next unchanged-length loan places the last slot at index zero.
        host.0.views.store(0, Relaxed);
        host.0.reverse.store(1, Relaxed);
        let mut stream = Output::new(Encoding::Fixed);
        let mut out = Encoder::new(&host.1, &mut stream, &paid, 1).unwrap();
        assert!(matches!(
            roots.write(&mut out),
            Err(SnapshotError::Fault(Fault::InvalidState))
        ));
        assert!(matches!(roots.gc_roots(&mut gc), Err(Fault::InvalidState)));

        // Refusal cannot compact away the live row. Repair the loan and retry.
        host.0.views.store(0, Relaxed);
        assert_eq!(first.get().unwrap(), object);
        drop(roots.gc_roots(&mut gc).unwrap());
        let mut stream = Output::new(Encoding::Fixed);
        let mut out = Encoder::new(&host.1, &mut stream, &paid, 1).unwrap();
        assert_eq!(roots.write(&mut out).unwrap(), u64::from(issued));
        out.finish().unwrap();
    }
}

/// A changed append loan cannot overwrite the live root at the other end.
#[test]
fn root_append_checks_the_edited_loan() {
    use jillclimb::Budget;
    use jillclimb_host_roots::Roots;

    let host = Checked::default();
    let mut paid = Budget::new(&Policy::permissive());
    let roots = Roots::new(&host.1, &mut paid);
    let first = roots.own(&mut paid, Value::Undefined).unwrap();
    let second = roots.own(&mut paid, Value::Null).unwrap();
    let third = roots.own(&mut paid, Value::Boolean(true)).unwrap();

    // The same length and a vacant target can conceal a missing first row.
    host.0.views.store(0, Relaxed);
    host.0.shift.store(2, Relaxed);
    assert!(matches!(
        roots.own(&mut paid, Value::Boolean(false)),
        Err(Fault::InvalidState)
    ));
    host.0.shift.store(0, Relaxed);

    // The lookup sees all three rows, then the append sees handle zero.
    host.0.views.store(0, Relaxed);
    host.0.reverse.store(2, Relaxed);
    assert!(matches!(
        roots.own(&mut paid, Value::Boolean(false)),
        Err(Fault::InvalidState)
    ));

    host.0.views.store(0, Relaxed);
    host.0.reverse.store(1, Relaxed);
    assert_eq!(first.get().unwrap(), Value::Undefined);
    assert_eq!(second.get().unwrap(), Value::Null);
    assert_eq!(third.get().unwrap(), Value::Boolean(true));
    let fourth = roots.own(&mut paid, Value::Boolean(false)).unwrap();
    assert_eq!(fourth.id().index(), 3);

    // Growth checks its source after lookup, packing and the destination loan.
    host.0.views.store(0, Relaxed);
    host.0.reverse.store(4, Relaxed);
    let live = host.0.live.load(Relaxed);
    assert!(matches!(
        roots.own(&mut paid, Value::Number(1.0)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(host.0.live.load(Relaxed), live);

    host.0.views.store(0, Relaxed);
    host.0.reverse.store(1, Relaxed);
    assert_eq!(first.get().unwrap(), Value::Undefined);
    let fifth = roots.own(&mut paid, Value::Number(1.0)).unwrap();
    assert_eq!(fifth.id().index(), 4);
    assert_eq!(fourth.get().unwrap(), Value::Boolean(false));
}

/// The last retired root leaves paid storage. Even an empty table
/// must reject a shifted destination before issuing its next ID.
#[test]
fn empty_root_storage_keeps_its_issuer() {
    use jillclimb::{Budget, Resource};
    use jillclimb_host_roots::Roots;
    use jillclimb_snapshot::{Decoder, Encoder};

    let host = Slots(Arc::default());
    let policy = Policy::default();
    let mut paid = Budget::new(&policy);
    let roots = Roots::new(&host, &mut paid);
    drop(roots.own(&mut paid, Value::Null).unwrap());
    let before = paid.used(Resource::MemoryBytes);
    let refuse = |roots: &Roots<'_, Slots>, budget: &mut Budget, loan| {
        host.0.views.store(0, Relaxed);
        host.0.shift.store(loan, Relaxed);
        assert!(matches!(
            roots.own(budget, Value::Boolean(true)),
            Err(Fault::InvalidState)
        ));
        host.0.shift.store(0, Relaxed);
        assert_eq!(budget.used(Resource::MemoryBytes), before);
    };

    // Lookup and packing precede the third loan.
    refuse(&roots, &mut paid, 3);
    let mut stream = Output::new(Encoding::Fixed);
    let mut out = Encoder::new(&host, &mut stream, &paid, 1).unwrap();
    roots.write(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let mut reader = stream.input();
    let (mut input, mut copy_paid) =
        Decoder::new(&host, &mut reader, &checkpoint, &policy, 1).unwrap();
    let copy = Roots::restore(&host, &mut input, &mut copy_paid, |_| Ok(())).unwrap();
    input.reconcile(&copy_paid).unwrap();
    input.finish().unwrap();
    // Restore already has space. The second loan will append.
    refuse(&copy, &mut copy_paid, 2);
    for (table, budget) in [(&roots, &mut paid), (&copy, &mut copy_paid)] {
        let fresh = table.own(budget, Value::Boolean(false)).unwrap();
        assert_eq!(fresh.id().index(), 1);
        assert_eq!(fresh.get().unwrap(), Value::Boolean(false));
        assert_eq!(budget.used(Resource::MemoryBytes), before);
    }
}

/// Cancellation on the first root loan leaves paid capacity but no handle.
/// An already stopped payer may not attempt another loan.
#[test]
fn stopped_root_growth() {
    let host = Slots(Arc::default());
    let mut budget = jillclimb::Budget::new(&Policy::permissive());
    let roots = jillclimb_host_roots::Roots::new(&host, &mut budget);
    host.0.cancel_view.store(1, Relaxed);
    assert!(matches!(
        roots.own(&mut budget, Value::Null),
        Err(Fault::Cancelled)
    ));
    assert_eq!(host.0.live.load(Relaxed), 1);
    assert_eq!(
        budget.used(jillclimb::Resource::MemoryBytes),
        size_of::<jillclimb::RootSlot>()
    );
    let views = host.0.views.load(Relaxed);
    host.0.cancel_view.store(0, Relaxed);
    assert!(matches!(
        roots.own(&mut budget, Value::Undefined),
        Err(Fault::Cancelled)
    ));
    // A fresh payer cannot reuse the slot installed by the stopped task.
    let mut foreign = jillclimb::Budget::new(&Policy::permissive());
    assert!(matches!(
        roots.own(&mut foreign, Value::Undefined),
        Err(Fault::InvalidState)
    ));
    assert_eq!(foreign.used(jillclimb::Resource::MemoryBytes), 0);
    assert_eq!(host.0.views.load(Relaxed), views);
    drop(roots);
    assert_eq!(host.0.live.load(Relaxed), 0);
}

/// A retired host allocation may unwind after installing new storage. Its
/// capacity stays charged and the unreturned root relinquishes its count.
#[test]
fn retired_root_storage_unwinds() {
    use jillclimb::{Budget, Limit, Resource, RootSlot};
    use jillclimb_host_roots::Roots;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let host = Slots(Arc::default());
    let slot = size_of::<RootSlot>();
    let mut policy = Policy::default();
    policy.set(Resource::MemoryBytes, Limit::Finite(3 * slot));
    let mut budget = Budget::new(&policy);
    let roots = Roots::new(&host, &mut budget);
    let first = roots.own(&mut budget, Value::Null).unwrap();
    host.0.fail_drop.store(true, Relaxed);
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _ = roots.own(&mut budget, Value::Undefined).unwrap();
        }))
        .is_err()
    );
    assert_eq!(host.0.live.load(Relaxed), 1);
    assert_eq!(budget.used(Resource::MemoryBytes), 2 * slot);
    let retry = roots.own(&mut budget, Value::Number(1.0)).unwrap();
    assert_eq!(budget.used(Resource::MemoryBytes), 2 * slot);
    assert_eq!(first.get().unwrap(), Value::Null);
    assert_eq!(retry.get().unwrap(), Value::Number(1.0));
}

/// A malformed loan cannot mask a simultaneous host stop or retain credit.
#[test]
fn cancelled_short_root_loan() {
    let host = Slots(Arc::default());
    let mut budget = jillclimb::Budget::new(&Policy::permissive());
    let roots = jillclimb_host_roots::Roots::new(&host, &mut budget);
    host.0.alter.store(1, Relaxed);
    host.0.cancel_view.store(1, Relaxed);
    let result = roots.own(&mut budget, Value::Null);
    assert!(matches!(result, Err(Fault::Cancelled)), "{result:?}");
    assert_eq!(budget.used(jillclimb::Resource::MemoryBytes), 0);
    assert_eq!(host.0.live.load(Relaxed), 0);
    host.0.cancel_view.store(0, Relaxed);
    assert!(matches!(
        roots.own(&mut budget, Value::Undefined),
        Err(Fault::Cancelled)
    ));
    assert_eq!(host.0.views.load(Relaxed), 1);
}

/// An issued row from another table must not impersonate the same handle.
#[test]
fn equal_root_numbers_cannot_exchange_values() {
    use jillclimb_host_roots::Roots;

    let host = Checked::default();
    let policy = Policy::permissive();
    let mut first = jillclimb::Budget::new(&policy);
    let mut second = jillclimb::Budget::new(&policy);
    let a = Roots::new(&host.1, &mut first);
    let b = Roots::new(&host.1, &mut second);
    let x = a.own(&mut first, Value::Number(13.0)).unwrap();
    let y = b.own(&mut second, Value::Number(37.0)).unwrap();
    assert_eq!(x.id(), y.id());

    // Lend a vacancy to A, then A's issued row to B.
    *host.0.swap_root.lock().unwrap() = Some(jillclimb::RootSlot::default());
    assert!(matches!(x.get(), Err(Fault::InvalidState)));
    assert!(matches!(y.get(), Err(Fault::InvalidState)));

    // Reverse both exchanges without consuming either claim.
    assert_eq!(y.get().unwrap(), Value::Number(37.0));
    assert_eq!(x.get().unwrap(), Value::Number(13.0));
    *host.0.swap_root.lock().unwrap() = None;
}

/// Reusing a live value must leave the new handle reachable by ordered lookup.
#[test]
fn deduplication_requires_a_searchable_root() {
    use jillclimb::Budget;
    use jillclimb_host_roots::Roots;

    let host = Checked::default();
    let mut paid = Budget::new(&Policy::permissive());
    let roots = Roots::new(&host.1, &mut paid);
    let first = roots.own(&mut paid, Value::Undefined).unwrap();
    let second = roots.own(&mut paid, Value::Null).unwrap();
    host.0.views.store(0, Relaxed);
    host.0.reverse.store(1, Relaxed);
    assert!(matches!(
        roots.own(&mut paid, Value::Null),
        Err(Fault::InvalidState)
    ));
    host.0.views.store(0, Relaxed);
    let copy = roots.own(&mut paid, Value::Null).unwrap();
    assert_eq!(first.get().unwrap(), Value::Undefined);
    assert_eq!(second.get().unwrap(), copy.get().unwrap());
}

/// An out-of-order loan cannot turn a dropped reference or service into a live root.
#[test]
fn reordered_release_retires_the_original_root() {
    use jillclimb::{Budget, ObjectId};
    use jillclimb_host_roots::{Retain, Roots, prepare_service};

    for service in [false, true] {
        let host = Checked::default();
        let mut paid = Budget::new(&Policy::permissive());
        let roots = Roots::new(&host.1, &mut paid);
        let callee = ObjectId::new(1);
        let retire = roots.own(&mut paid, Value::Object(callee)).unwrap();
        let keep = roots.own(&mut paid, Value::Null).unwrap();
        // Reversing the four slots moves the first row outside the live prefix.
        let third = roots.own(&mut paid, Value::Undefined).unwrap();
        let key = retire.key();
        if service {
            let pending = prepare_service(retire, callee).unwrap();
            host.0.views.store(0, Relaxed);
            host.0.reverse.store(1, Relaxed);
            drop(pending);
        } else {
            host.0.views.store(0, Relaxed);
            host.0.reverse.store(1, Relaxed);
            drop(retire);
        }
        host.0.views.store(0, Relaxed);
        assert_eq!(keep.get().unwrap(), Value::Null);
        assert_eq!(third.get().unwrap(), Value::Undefined);
        assert!(matches!(roots.resolve(key), Err(Fault::InvalidState)));
    }
}
