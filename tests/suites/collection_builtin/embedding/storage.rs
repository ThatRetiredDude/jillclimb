//! Public collection restore and nested JSON calls with a single changed host view.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

use jillclimb_host::run;
use jillclimb_interpreter::{
    CollectionAccess, CollectionHost, CollectionSlot, CompileOptions, ExecutionError,
    ExtensionHost, Fault, Host, Policy, Pristine, Realm, SnapshotError, Value, compile,
};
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
                slots,
                state: Arc::clone(&self.0),
            })
        }
    };
    ($buffer:ident, $request:ident, $ty:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $ty);
    };
}

const SETUP: &str = "
    const m=new Map([[1,2]]), alias=m, i=m.keys();
    i.next(); m.clear(); m.set(3,8);
    const k={}, w=new WeakMap([[k,m]]);
";

const CHECK: &str = "m===alias && w.get(k)===m && i.next().value===3";

#[derive(Default)]
struct State {
    views: AtomicUsize,
    live: AtomicUsize,
    alter: AtomicUsize,
    grow: AtomicBool,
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
        &mut self.slots[..n]
    }
}

impl<T> Drop for Buffer<T> {
    fn drop(&mut self) {
        self.state.live.fetch_sub(1, Relaxed);
    }
}

struct Slots(Arc<State>);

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

jillclimb_host::implement_storage!(Checked => storage; collections = custom);

fn check_execution(body: &str) {
    let host = Checked::default();
    let source = format!("try {{{body}}} catch(e) {{false;}}");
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
    check_execution(&format!("{SETUP} {CHECK};"));
}

/// A nested serializer grows scratch storage while a reviver still owns
/// its records. Every JSON and collection view must retain its accepted length.
#[test]
fn nested_json_views() {
    check_execution(
        "const m = new Map();
         const result = JSON.parse('[1,2]', (k,v) => {
             if (k !== '0') return v;
             m.set(k,v);
             return JSON.stringify([m.get(k),3,4]);
         });
         result[0] === '[1,3,4]' && result[1] === 2 && m.get('0') === 1;",
    );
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
    check_execution(
        "const m = new Map(), w = new WeakMap(), k = {};
         let calls = 0;
         function insert(key) {
             ++calls;
             if (!Object.is(key, 0)) throw 'key';
             return w.getOrInsertComputed(k, obj => {
                 m.set(key, 1);
                 w.set(obj, 2);
                 return undefined;
             });
         }
         m.getOrInsertComputed(-0, insert) === undefined &&
         m.has(0) && m.size === 1 && w.has(k) && w.get(k) === undefined &&
         m.getOrInsertComputed(0, insert) === undefined && calls === 1;",
    );
}

/// Grouping checks every view when creating, extending and looking up
/// groups. After refusal a fresh realm must preserve the input identities.
#[test]
fn grouping_views() {
    check_execution(
        "const key = {}, a = {key}, b = {key}, c = {key: {}};
         const groups = Map.groupBy([a, c, b], obj => obj.key);
         const first = groups.getOrInsert(key, false);
         groups.size === 2 && first.length === 2 &&
         first[0] === a && first[1] === b && groups.get(c.key)[0] === c;",
    );
}
