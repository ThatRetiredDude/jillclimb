#![cfg(test)]
#![forbid(unsafe_code)]

use std::fmt;
use std::future::pending;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind, OwnedHeap};
use jillclimb_intrinsic::{Builtin, Intrinsic, RegExpMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Host, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind, Partial};
use jillclimb_regexp_builtin::{MatchFrame, MatchHost};
use jillclimb_regexp_host::{PatternHost, PatternSlot};
use jillclimb_regexp_instance::LastIndex;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

struct Realm {
    host: Provider,
    heap: OwnedHeap<Provider>,
    budget: OwnedBudget,
    prototype: ObjectId,
}

impl Realm {
    fn new(policy: &Policy) -> Self {
        let host = Provider::default();
        let mut heap = Heap::new();
        let mut budget = Budget::new(policy);
        let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 9;
        run(heap.reserve(
            &host,
            &mut budget,
            slots,
            WellKnownSymbol::Match.description().len(),
        ))
        .unwrap();
        heap.initialize_roots(&host, &mut budget).unwrap();
        let prototype = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::RegExpPrototype, prototype)
            .unwrap();
        heap.install_regexp(&host, &mut budget, None).unwrap();
        let array = heap
            .create_object(
                &host,
                &mut budget,
                ObjectKind::Array {
                    length: 0,
                    writable: true,
                },
                None,
            )
            .unwrap();
        heap.install_intrinsic(Intrinsic::ArrayPrototype, array)
            .unwrap();
        let error = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::TypeErrorPrototype, error)
            .unwrap();
        let syntax = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::SyntaxErrorPrototype, syntax)
            .unwrap();
        heap.create_well_known(&host, &mut budget, WellKnownSymbol::Match)
            .unwrap();
        Self {
            host,
            heap,
            budget,
            prototype,
        }
    }

    fn string(&mut self, text: &str) -> StringId {
        run(self
            .heap
            .reserve(&self.host, &mut self.budget, 1, text.len()))
        .unwrap();
        self.heap
            .intern_str(&self.host, &mut self.budget, text)
            .unwrap()
    }

    fn object(&mut self, kind: ObjectKind) -> Value {
        run(self.heap.reserve(&self.host, &mut self.budget, 1, 0)).unwrap();
        Value::Object(
            self.heap
                .create_object(&self.host, &mut self.budget, kind, Some(self.prototype))
                .unwrap(),
        )
    }

    fn invoke(
        &mut self,
        method: RegExpMethod,
        receiver: Value,
        args: &[Value],
    ) -> Result<BuiltinStep, Fault<fmt::Error>> {
        let call = Call {
            receiver,
            args,
            new_target: None,
        };
        run(jillclimb_regexp_builtin::dispatch(
            &self.host,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))
    }

    fn regexp(&mut self, source: &str, flags: &str) -> ObjectId {
        let args = [
            Value::String(self.string(source)),
            Value::String(self.string(flags)),
        ];
        let BuiltinStep::Return(Value::Object(id)) = self
            .invoke(RegExpMethod::Constructor, Value::Undefined, &args)
            .unwrap()
        else {
            panic!("expected instance")
        };
        id
    }

    fn last_index(&mut self, id: ObjectId) -> LastIndex {
        LastIndex::get(&self.host, &mut self.budget, &self.heap, id).unwrap()
    }

    fn define(&mut self, id: ObjectId, key: PropertyKey, change: Partial) {
        run(self.heap.reserve(&self.host, &mut self.budget, 1, 0)).unwrap();
        assert!(
            self.heap
                .define(&self.host, &mut self.budget, id, key, change)
                .unwrap()
        );
    }

    fn field(&mut self, id: ObjectId, name: &str) -> Value {
        jillclimb_regexp_instance::read(
            &self.host,
            &mut self.budget,
            &self.heap,
            id,
            &name.encode_utf16().collect::<Vec<_>>(),
        )
        .unwrap()
    }

    fn text(&self, result: BuiltinStep) -> String {
        let BuiltinStep::Return(Value::String(id)) = result else {
            panic!("{result:?}")
        };
        String::from_utf16(self.heap.string(id).unwrap()).unwrap()
    }

    fn check_error(&mut self, result: BuiltinStep, kind: ErrorKind, message: &str) {
        let BuiltinStep::Throw(Value::Object(id)) = result else {
            panic!("{result:?}")
        };
        assert_eq!(self.heap.kind(id).unwrap(), ObjectKind::Error);
        assert_eq!(
            self.heap.prototype(id).unwrap(),
            Some(self.heap.intrinsic(kind.prototype()).unwrap())
        );
        let Value::String(text) = self.field(id, "message") else {
            panic!("missing message")
        };
        assert_eq!(
            self.heap.string(text).unwrap(),
            message.encode_utf16().collect::<Vec<_>>()
        );
    }
}

#[derive(Default)]
struct Provider {
    cancelled: Arc<AtomicBool>,
    cancel_on_release: AtomicBool,
    match_requests: AtomicUsize,
    views: Arc<Views>,
    failure: Mutex<Option<(usize, Mode)>>,
    pattern_requests: AtomicUsize,
    refuse_pattern: AtomicBool,
}

impl Host for Provider {
    type Error = fmt::Error;
    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl HeapHost for Provider {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;
    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Ok(vec![HeapSlot::default(); count])
    }
    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Ok(vec![0xffff; count])
    }
}

impl PatternHost for Provider {
    type Error = <Self as Host>::Error;
    type PatternBuffer = Scratch;
    async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
        self.pattern_requests.fetch_add(1, Relaxed);
        if self.refuse_pattern.load(Relaxed) {
            return Err(fmt::Error);
        }
        Ok(Scratch {
            units: vec![PatternSlot::default(); count],
            cancel: self
                .cancel_on_release
                .load(Relaxed)
                .then(|| Arc::clone(&self.cancelled)),
        })
    }
}

impl MatchHost for Provider {
    type Error = <Self as Host>::Error;
    type MatchBuffer = Frames;

    async fn regexp_match(&self, mut count: usize) -> Result<Self::MatchBuffer, Self::Error> {
        let request = self.match_requests.fetch_add(1, Relaxed) + 1;
        let failure = *self.failure.lock().unwrap();
        if let Some((at, mode)) = failure
            && at == request
        {
            match mode {
                Mode::Refuse => return Err(fmt::Error),
                Mode::Short => count -= 1,
                Mode::Suspend => pending::<()>().await,
            }
        }
        self.views.live.fetch_add(1, Relaxed);
        Ok(Frames {
            data: vec![MatchFrame::default(); count + 1],
            views: Arc::clone(&self.views),
            cancelled: Arc::clone(&self.cancelled),
        })
    }
}

#[derive(Default)]
struct Views {
    live: AtomicUsize,
    count: AtomicUsize,
    target: Mutex<Option<(usize, Change)>>,
}

#[derive(Clone, Copy, Debug)]
enum Change {
    Short,
    Long,
    Cancel,
    LongCancel,
}

struct Frames {
    data: Vec<MatchFrame>,
    views: Arc<Views>,
    cancelled: Arc<AtomicBool>,
}

impl Frames {
    fn length(&self) -> usize {
        let length = self.data.len() - 1;
        let number = self.views.count.fetch_add(1, Relaxed) + 1;
        if let Some((at, change)) = *self.views.target.lock().unwrap()
            && at == number
        {
            match change {
                Change::Short => return length - 1,
                Change::Long => return length + 1,
                Change::Cancel => self.cancelled.store(true, Relaxed),
                Change::LongCancel => {
                    self.cancelled.store(true, Relaxed);
                    return length + 1;
                }
            }
        }
        length
    }
}

impl AsRef<[MatchFrame]> for Frames {
    fn as_ref(&self) -> &[MatchFrame] {
        &self.data[..self.length()]
    }
}

impl AsMut<[MatchFrame]> for Frames {
    fn as_mut(&mut self) -> &mut [MatchFrame] {
        let length = self.length();
        &mut self.data[..length]
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        self.views.live.fetch_sub(1, Relaxed);
    }
}

struct Scratch {
    units: Vec<PatternSlot>,
    cancel: Option<Arc<AtomicBool>>,
}
impl AsRef<[PatternSlot]> for Scratch {
    fn as_ref(&self) -> &[PatternSlot] {
        &self.units
    }
}
impl AsMut<[PatternSlot]> for Scratch {
    fn as_mut(&mut self) -> &mut [PatternSlot] {
        &mut self.units
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Relaxed);
        }
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Refuse,
    Short,
    Suspend,
}

fn run<T>(future: impl Future<Output = T>) -> T {
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    value
}

/// Escape requires a string primitive without invoking any conversion hook.
#[test]
fn escape_type_check() {
    let mut realm = Realm::new(&Policy::default());
    let input = realm.string("a-b");
    let boxed = realm.object(ObjectKind::String(input));
    for value in [boxed, Value::Undefined, Value::Null, Value::Number(1.0)] {
        let step = realm
            .invoke(RegExpMethod::Escape, Value::Null, &[value])
            .unwrap();
        realm.check_error(step, ErrorKind::Type, "RegExp.escape: expected a string");
    }
    let result = realm
        .invoke(RegExpMethod::Escape, boxed, &[Value::String(input)])
        .unwrap();
    assert_eq!(realm.text(result), r"\x61\x2db");
    assert_eq!(
        realm.invoke(RegExpMethod::Species, boxed, &[]),
        Ok(BuiltinStep::Return(boxed))
    );
}

/// A failed diagnostic must not publish a partial error or consult a matcher.
/// The exact fuel limit admits the entire intrinsic error.
#[test]
fn diagnostic_boundaries() {
    for (method, message) in [
        (RegExpMethod::Escape, "RegExp.escape: expected a string"),
        (
            RegExpMethod::Search,
            "RegExp search: receiver must be an object",
        ),
        (
            RegExpMethod::MatchAll,
            "RegExp matchAll: receiver must be an object",
        ),
    ] {
        let mut policy = Policy::permissive();
        let mut realm = Realm::new(&policy);
        let start = realm.budget.used(Resource::Fuel);
        let before = realm.heap.slot_count().unwrap();
        let step = realm.invoke(method, Value::Null, &[]).unwrap();
        let end = realm.budget.used(Resource::Fuel);
        assert!(end > start);
        realm.check_error(step, ErrorKind::Type, message);
        for fuel in start..=end {
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let mut limited = Realm::new(&policy);
            let result = limited.invoke(method, Value::Null, &[]);
            if fuel == end {
                assert_eq!(result.unwrap(), step);
            } else {
                assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
                assert_eq!(limited.heap.slot_count().unwrap(), before);
            }
            assert_eq!(limited.host.match_requests.load(Relaxed), 0);
            assert_eq!(limited.host.pattern_requests.load(Relaxed), 0);
        }
    }
}

/// Individual accessors require internal slots, except on the original prototype.
#[test]
fn getters_check_receiver() {
    let mut realm = Realm::new(&Policy::default());
    let proto = Value::Object(realm.prototype);
    let ordinary = realm.object(ObjectKind::Ordinary);
    let source = realm.string("a/b");
    let flags = realm.string("iygv");
    run(realm.heap.reserve(
        &realm.host,
        &mut realm.budget,
        3,
        jillclimb_heap::LAST_INDEX.len(),
    ))
    .unwrap();
    let regexp = Value::Object(
        realm
            .heap
            .batch()
            .commit_matcher(
                &realm.host,
                &mut realm.budget,
                Some(realm.prototype),
                source,
                flags,
                true,
            )
            .unwrap(),
    );
    for (method, expected) in [
        (RegExpMethod::HasIndices, false),
        (RegExpMethod::Global, true),
        (RegExpMethod::IgnoreCase, true),
        (RegExpMethod::Multiline, false),
        (RegExpMethod::DotAll, false),
        (RegExpMethod::Unicode, false),
        (RegExpMethod::UnicodeSets, true),
        (RegExpMethod::Sticky, true),
    ] {
        assert_eq!(
            realm.invoke(method, regexp, &[]),
            Ok(BuiltinStep::Return(Value::Boolean(expected)))
        );
        assert_eq!(
            realm.invoke(method, proto, &[]),
            Ok(BuiltinStep::Return(Value::Undefined))
        );
        assert_eq!(
            realm.invoke(method, ordinary, &[]),
            Ok(BuiltinStep::Error(ErrorKind::Type))
        );
    }
    let result = realm.invoke(RegExpMethod::Source, regexp, &[]).unwrap();
    assert_eq!(realm.text(result), r"a\/b");
    let result = realm.invoke(RegExpMethod::Source, proto, &[]).unwrap();
    assert_eq!(realm.text(result), "(?:)");
    assert_eq!(
        realm.invoke(RegExpMethod::Source, ordinary, &[]),
        Ok(BuiltinStep::Error(ErrorKind::Type))
    );
}

/// Exhaustion and cancellation are terminal faults even under otherwise unlimited policy.
#[test]
fn meter_text_generation() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(4096));
    let mut realm = Realm::new(&policy);
    let input = Value::String(realm.string(&"-".repeat(1024)));
    let used = realm.budget.used(Resource::MemoryBytes);
    assert_eq!(
        realm.invoke(RegExpMethod::Escape, Value::Null, &[input]),
        Err(Fault::Exhausted(Resource::Fuel))
    );
    assert_eq!(realm.budget.used(Resource::MemoryBytes), used);
    let mut realm = Realm::new(&Policy::permissive());
    let input = Value::String(realm.string("x"));
    realm.host.cancelled.store(true, Relaxed);
    assert_eq!(
        realm.invoke(RegExpMethod::Escape, Value::Null, &[input]),
        Err(Fault::Cancelled)
    );
}

/// Calling with an existing regular expression may preserve identity.
/// Construction and bytecode literals always allocate a fresh instance.
#[test]
fn instance_identity() {
    let mut realm = Realm::new(&Policy::default());
    let ctor = realm.heap.intrinsic(Intrinsic::RegExp).unwrap();
    let key = PropertyKey::String(realm.string("constructor"));
    realm.define(
        realm.prototype,
        key,
        Descriptor::data(Value::Object(ctor)).into(),
    );
    let id = realm.regexp(r"\d+", "gy");
    let original = Value::Object(id);
    let args = &[original];
    assert_eq!(
        realm.invoke(RegExpMethod::Constructor, Value::Undefined, args),
        Ok(BuiltinStep::Return(original))
    );
    let result = run(jillclimb_regexp_builtin::dispatch(
        &realm.host,
        &mut realm.budget,
        &mut realm.heap,
        RegExpMethod::Constructor,
        Call {
            receiver: Value::Undefined,
            args,
            new_target: Some(ctor),
        },
    ))
    .unwrap();
    let BuiltinStep::Return(Value::Object(fresh)) = result else {
        panic!("{result:?}")
    };
    assert_ne!(fresh, id);
    let kind = realm.heap.kind(id).unwrap();
    assert_eq!(realm.heap.kind(fresh).unwrap(), kind);
    let ObjectKind::RegExp { source, flags, .. } = kind else {
        panic!()
    };
    let literal = run(jillclimb_regexp_builtin::create(
        &realm.host,
        &mut realm.budget,
        &mut realm.heap,
        source,
        flags,
    ))
    .unwrap();
    let BuiltinStep::Return(Value::Object(literal)) = literal else {
        panic!()
    };
    assert_ne!(literal, fresh);
    assert_eq!(realm.heap.kind(literal).unwrap(), kind);
    assert!(
        realm
            .last_index(literal)
            .value
            .same_value(Value::Number(0.0))
    );
    let key = PropertyKey::Symbol(realm.heap.well_known(WellKnownSymbol::Match).unwrap());
    realm.define(id, key, Descriptor::data(Value::Boolean(false)).into());
    assert_ne!(
        realm
            .invoke(RegExpMethod::Constructor, Value::Undefined, args)
            .unwrap(),
        BuiltinStep::Return(original)
    );
}

/// Syntax errors, including duplicate and conflicting flags, precede publication.
/// Host failures propagate separately and release pattern scratch for retry.
#[test]
fn constructor_failures() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut realm = Realm::new(&policy);
        for (pattern, flags, message) in [
            ("x", "uv", "invalid RegExp flags"),
            ("x", "gg", "invalid RegExp flags"),
            ("(?", "", "invalid RegExp pattern or flags"),
            ("(?<x>a)(?<x>b)", "u", "invalid RegExp pattern or flags"),
        ] {
            let args = [
                Value::String(realm.string(pattern)),
                Value::String(realm.string(flags)),
            ];
            run(realm.heap.reserve(
                &realm.host,
                &mut realm.budget,
                4,
                message.len() + "message".len(),
            ))
            .unwrap();
            let used = realm.budget.used(Resource::MemoryBytes);
            let step = realm
                .invoke(RegExpMethod::Constructor, Value::Undefined, &args)
                .unwrap();
            realm.check_error(step, ErrorKind::Syntax, message);
            assert_eq!(realm.budget.used(Resource::MemoryBytes), used);
        }
        assert_eq!(realm.host.pattern_requests.load(Relaxed), 2);
        let used = realm.budget.used(Resource::MemoryBytes);
        realm.host.refuse_pattern.store(true, Relaxed);
        assert_eq!(
            realm.invoke(
                RegExpMethod::Constructor,
                Value::Null,
                &[Value::Number(3.0)]
            ),
            Err(Fault::Host(fmt::Error))
        );
        assert_eq!(realm.budget.used(Resource::MemoryBytes), used);
        realm.host.refuse_pattern.store(false, Relaxed);
        let result = realm
            .invoke(
                RegExpMethod::Constructor,
                Value::Null,
                &[Value::Number(3.0)],
            )
            .unwrap();
        let BuiltinStep::Return(instance) = result else {
            panic!()
        };
        let source = realm.invoke(RegExpMethod::Source, instance, &[]).unwrap();
        assert_eq!(realm.text(source), "3");
    }
}

/// A failed parse leaves the old instance intact. A successful recompile
/// changes slots before a non-writable `lastIndex` raises a guest `TypeError`.
#[test]
fn recompile_order() {
    let mut realm = Realm::new(&Policy::default());
    let id = realm.regexp("old", "g");
    let last = realm.last_index(id);
    realm.define(id, last.key(), Partial::value(Value::Number(4.0)));
    let original = realm.heap.kind(id).unwrap();
    let invalid = [Value::String(realm.string("["))];
    let step = realm
        .invoke(RegExpMethod::Compile, Value::Object(id), &invalid)
        .unwrap();
    realm.check_error(step, ErrorKind::Syntax, "unterminated character class");
    assert_eq!(realm.heap.kind(id).unwrap(), original);
    assert_eq!(realm.last_index(id).value, Value::Number(4.0));
    let new = [Value::String(realm.string("fresh"))];
    assert_eq!(
        realm.invoke(RegExpMethod::Compile, Value::Object(id), &new),
        Ok(BuiltinStep::Return(Value::Object(id)))
    );
    assert!(realm.last_index(id).value.same_value(Value::Number(0.0)));
    realm.define(
        id,
        last.key(),
        Descriptor {
            configurable: false,
            enumerable: false,
            kind: Kind::Data {
                value: Value::Number(8.0),
                writable: false,
            },
        }
        .into(),
    );
    let args = [Value::String(realm.string("changed"))];
    assert_eq!(
        realm.invoke(RegExpMethod::Compile, Value::Object(id), &args),
        Ok(BuiltinStep::Error(ErrorKind::Type))
    );
    assert_eq!(realm.last_index(id).value, Value::Number(8.0));
    let source = realm
        .invoke(RegExpMethod::Source, Value::Object(id), &[])
        .unwrap();
    assert_eq!(realm.text(source), "changed");
}

/// The flags getter observes own overrides in canonical order, while
/// individual accessors read the immutable original flag set.
#[test]
fn dynamic_flags_and_text() {
    let mut realm = Realm::new(&Policy::default());
    for (name, method) in [
        ("hasIndices", RegExpMethod::HasIndices),
        ("global", RegExpMethod::Global),
        ("ignoreCase", RegExpMethod::IgnoreCase),
        ("multiline", RegExpMethod::Multiline),
        ("dotAll", RegExpMethod::DotAll),
        ("unicode", RegExpMethod::Unicode),
        ("unicodeSets", RegExpMethod::UnicodeSets),
        ("sticky", RegExpMethod::Sticky),
        ("flags", RegExpMethod::Flags),
        ("source", RegExpMethod::Source),
    ] {
        let key = PropertyKey::String(realm.string(name));
        let Value::Object(get) = realm.object(ObjectKind::Builtin(Builtin::RegExp(method))) else {
            panic!()
        };
        realm.define(
            realm.prototype,
            key,
            Descriptor {
                configurable: true,
                enumerable: false,
                kind: Kind::Accessor {
                    get: Some(get),
                    set: None,
                },
            }
            .into(),
        );
    }
    let id = realm.regexp("a/b", "ymgd");
    let obj = Value::Object(id);
    let result = realm.invoke(RegExpMethod::ToString, obj, &[]).unwrap();
    assert_eq!(realm.text(result), r"/a\/b/dgmy");
    for (name, value) in [
        ("unicode", Value::Number(1.0)),
        ("unicodeSets", Value::Boolean(true)),
        ("global", Value::Null),
        ("multiline", Value::Boolean(false)),
    ] {
        let key = PropertyKey::String(realm.string(name));
        realm.define(id, key, Descriptor::data(value).into());
    }
    let result = realm.invoke(RegExpMethod::Flags, obj, &[]).unwrap();
    assert_eq!(realm.text(result), "duvy");
    assert_eq!(
        realm.invoke(RegExpMethod::Global, obj, &[]),
        Ok(BuiltinStep::Return(Value::Boolean(true)))
    );
    let key = PropertyKey::String(realm.string("flags"));
    realm.define(id, key, Descriptor::data(Value::Number(42.0)).into());
    let result = realm.invoke(RegExpMethod::ToString, obj, &[]).unwrap();
    assert_eq!(realm.text(result), r"/a\/b/42");
    let key = PropertyKey::String(realm.string("source"));
    realm.define(id, key, Descriptor::data(Value::Null).into());
    let result = realm.invoke(RegExpMethod::ToString, obj, &[]).unwrap();
    assert_eq!(realm.text(result), "/null/42");
}

/// Index coercion truncates toward zero and saturates at the maximum
/// safe integer. Symbol values request a guest error, including without g/y.
#[test]
fn index_coercion() {
    let mut realm = Realm::new(&Policy::default());
    let id = realm.regexp("a", "");
    for (value, expected) in [
        (Value::Number(f64::INFINITY), Some(9_007_199_254_740_991)),
        (Value::Number(f64::NAN), Some(0)),
        (Value::Number(-12.7), Some(0)),
        (Value::Number(3.1), Some(3)),
        (Value::String(realm.string("17")), Some(17)),
        (
            Value::Symbol(realm.heap.well_known(WellKnownSymbol::Match).unwrap()),
            None,
        ),
    ] {
        assert!(
            LastIndex::set(&realm.host, &mut realm.budget, &mut realm.heap, id, value).unwrap()
        );
        let last = realm.last_index(id);
        assert_eq!(
            last.length(&realm.host, &mut realm.budget, &realm.heap),
            Ok(expected)
        );
    }
}

/// Native exec uses internal slots and publishes real capture arrays.
/// A subject's positions count UTF-16 units even in Unicode mode.
#[test]
fn match_arrays() {
    let mut realm = Realm::new(&Policy::default());
    let id = realm.regexp(r"(?<bug>🐛)(x)?", "dgu");
    let input = Value::String(realm.string("a🐛b"));
    let result = realm
        .invoke(RegExpMethod::Exec, Value::Object(id), &[input])
        .unwrap();
    let BuiltinStep::Return(Value::Object(array)) = result else {
        panic!()
    };
    assert_eq!(realm.field(array, "index"), Value::Number(1.0));
    assert_eq!(realm.field(array, "input"), input);
    assert_eq!(realm.field(array, "2"), Value::Undefined);
    assert_eq!(realm.last_index(id).value, Value::Number(3.0));
    let Value::Object(groups) = realm.field(array, "groups") else {
        panic!()
    };
    let bug = realm.field(groups, "bug");
    assert_eq!(bug, Value::String(realm.string("🐛")));
    let Value::Object(indices) = realm.field(array, "indices") else {
        panic!()
    };
    let Value::Object(named) = realm.field(indices, "groups") else {
        panic!()
    };
    assert_eq!(realm.field(named, "bug"), realm.field(indices, "1"));
    assert_eq!(
        realm.invoke(RegExpMethod::Exec, Value::Object(id), &[input]),
        Ok(BuiltinStep::Return(Value::Null))
    );
    assert!(realm.last_index(id).value.same_value(Value::Number(0.0)));
}

/// Test falls back to native exec for a non-callable override, but cannot
/// silently bypass a callable one. Read-only lastIndex always rejects writes.
#[test]
fn test_and_exec_lookup() {
    let mut realm = Realm::new(&Policy::default());
    let id = realm.regexp("a", "y");
    let receiver = Value::Object(id);
    let input = [Value::String(realm.string("aa"))];
    let key = PropertyKey::String(realm.string("exec"));
    realm.define(id, key, Descriptor::data(Value::Null).into());
    assert_eq!(
        realm.invoke(RegExpMethod::Test, receiver, &input),
        Ok(BuiltinStep::Return(Value::Boolean(true)))
    );
    assert_eq!(realm.last_index(id).value, Value::Number(1.0));
    let custom = realm.object(ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Test)));
    realm.define(id, key, Partial::value(custom));
    assert_eq!(
        realm.invoke(RegExpMethod::Test, receiver, &input),
        Err(Fault::Unsupported)
    );
    assert!(matches!(
        realm.invoke(RegExpMethod::Exec, receiver, &input),
        Ok(BuiltinStep::Return(Value::Object(_)))
    ));
    let last = realm.last_index(id);
    assert_eq!(last.value, Value::Number(2.0));
    realm.define(
        id,
        last.key(),
        Descriptor {
            configurable: false,
            enumerable: false,
            kind: Kind::Data {
                value: Value::Number(0.0),
                writable: false,
            },
        }
        .into(),
    );
    let absent = [Value::String(realm.string("b"))];
    for args in [input, absent] {
        assert_eq!(
            realm.invoke(RegExpMethod::Exec, receiver, &args),
            Ok(BuiltinStep::Error(ErrorKind::Type))
        );
    }
}

/// A storage destructor may signal cancellation. No catchable syntax
/// error or successful update may mask that signal.
#[test]
fn cancel_on_scratch_release() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut realm = Realm::new(&policy);
        let invalid = [Value::String(realm.string("("))];
        realm.host.cancel_on_release.store(true, Relaxed);
        assert_eq!(
            realm.invoke(RegExpMethod::Constructor, Value::Undefined, &invalid),
            Err(Fault::Cancelled)
        );
        for method in [
            RegExpMethod::Exec,
            RegExpMethod::Test,
            RegExpMethod::Match,
            RegExpMethod::Search,
            RegExpMethod::Replace,
            RegExpMethod::Split,
        ] {
            let mut realm = Realm::new(&policy);
            let id = realm.regexp("b", "g");
            let arg = [Value::String(realm.string("ab"))];
            let name = PropertyKey::String(realm.string("flags"));
            let flags = Value::String(realm.string("g"));
            realm.define(id, name, Partial::value(flags));
            let key = realm.last_index(id).key();
            realm.define(id, key, Partial::value(Value::Number(-0.0)));
            let history = realm.heap.regexp_history().unwrap();
            realm.host.cancel_on_release.store(true, Relaxed);
            assert_eq!(
                realm.invoke(method, Value::Object(id), &arg),
                Err(Fault::Cancelled)
            );
            realm.host.cancelled.store(false, Relaxed);
            assert_eq!(realm.budget.check(&realm.host), Err(Fault::Cancelled));
            let mut inspect = Budget::new(&policy);
            let last = LastIndex::get(&realm.host, &mut inspect, &realm.heap, id).unwrap();
            assert!(last.value.same_value(Value::Number(-0.0)));
            assert_eq!(realm.heap.regexp_history().unwrap(), history);
            assert!(
                realm
                    .heap
                    .find(&realm.host, &mut inspect, &b"groups".map(u16::from))
                    .unwrap()
                    .is_none()
            );
        }
    }
}

/// Deeply nested lookaheads and native symbol dispatch stay on a bounded
/// host stack. Only a global match or replacement resets the index.
#[test]
fn native_symbol_methods() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(check_symbol_methods)
        .unwrap()
        .join()
        .unwrap();
}

fn check_symbol_methods() {
    let mut realm = Realm::new(&Policy::default());
    realm.string("length");
    let source = format!("{}b{}(b)", "(?=".repeat(512), ")".repeat(512));
    let id = realm.regexp(&source, "g");
    let receiver = Value::Object(id);
    let flags = Value::String(realm.string("g"));
    let name = PropertyKey::String(realm.string("flags"));
    realm.define(id, name, Partial::value(flags));
    let key = realm.last_index(id).key();
    realm.define(id, key, Partial::value(Value::Number(-0.0)));
    let arg = [Value::String(realm.string("aabc"))];
    assert_eq!(
        realm.invoke(RegExpMethod::Search, receiver, &arg),
        Ok(BuiltinStep::Return(Value::Number(2.0)))
    );
    let BuiltinStep::Return(Value::Object(parts)) =
        realm.invoke(RegExpMethod::Split, receiver, &arg).unwrap()
    else {
        panic!("expected split array")
    };
    assert_eq!(realm.field(parts, "length"), Value::Number(3.0));
    for (key, text) in [("0", "aa"), ("1", "b"), ("2", "c")] {
        assert_eq!(realm.field(parts, key), Value::String(realm.string(text)));
    }
    assert!(realm.last_index(id).value.same_value(Value::Number(-0.0)));
    let BuiltinStep::Return(Value::Object(matches)) =
        realm.invoke(RegExpMethod::Match, receiver, &arg).unwrap()
    else {
        panic!("expected matches")
    };
    assert_eq!(realm.field(matches, "length"), Value::Number(1.0));
    assert_eq!(realm.field(matches, "0"), Value::String(realm.string("b")));
    assert!(realm.last_index(id).value.same_value(Value::Number(0.0)));
    let replacement = [arg[0], Value::String(realm.string("$1!"))];
    let step = realm
        .invoke(RegExpMethod::Replace, receiver, &replacement)
        .unwrap();
    assert_eq!(realm.text(step), "aab!c");
}

/// Refusal, invalid capacity and suspension at each growth release
/// all scratch and preserve `lastIndex`. Spent fuel is never refunded.
#[test]
fn fault_at_every_growth() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut realm = Realm::new(&policy);
        let id = realm.regexp("(a|abc)+d", "g");
        let receiver = Value::Object(id);
        let args = [Value::String(realm.string("abcad"))];
        let ok = Ok(BuiltinStep::Return(Value::Boolean(true)));
        let memory = realm.budget.used(Resource::MemoryBytes);
        assert_eq!(realm.invoke(RegExpMethod::Test, receiver, &args), ok);
        let requests = realm.host.match_requests.load(Relaxed);
        assert!(requests > 1);
        let key = realm.last_index(id).key();
        assert!(
            realm
                .heap
                .define(
                    &realm.host,
                    &mut realm.budget,
                    id,
                    key,
                    Partial::value(Value::Number(-0.0))
                )
                .unwrap()
        );
        for step in 1..=requests {
            for mode in [Mode::Refuse, Mode::Short, Mode::Suspend] {
                realm.host.match_requests.store(0, Relaxed);
                *realm.host.failure.lock().unwrap() = Some((step, mode));
                let before = realm.budget.used(Resource::Fuel);
                {
                    let call = Call {
                        receiver,
                        new_target: None,
                        args: &args,
                    };
                    let future = jillclimb_regexp_builtin::dispatch(
                        &realm.host,
                        &mut realm.budget,
                        &mut realm.heap,
                        RegExpMethod::Test,
                        call,
                    );
                    assert!(size_of_val(&future) <= 8192);
                    let result = pin!(future).poll(&mut Context::from_waker(Waker::noop()));
                    match mode {
                        Mode::Refuse => {
                            assert_eq!(result, Poll::Ready(Err(Fault::Host(fmt::Error))))
                        }
                        Mode::Short => assert_eq!(result, Poll::Ready(Err(Fault::Capacity))),
                        Mode::Suspend => assert_eq!(result, Poll::Pending),
                    }
                }
                assert_eq!(realm.budget.used(Resource::MemoryBytes), memory);
                assert!(realm.budget.used(Resource::Fuel) > before);
                assert!(realm.last_index(id).value.same_value(Value::Number(-0.0)));
            }
        }
        *realm.host.failure.lock().unwrap() = None;
        assert_eq!(realm.invoke(RegExpMethod::Test, receiver, &args), ok);
        assert_eq!(realm.last_index(id).value, Value::Number(5.0));
    }
}

/// Every view, including those on growth and during result publication,
/// must still have its accepted extent. No failed view may change the index.
#[test]
fn fault_at_every_match_view() {
    for policy in [Policy::default(), Policy::permissive()] {
        for method in [
            RegExpMethod::Exec,
            RegExpMethod::Test,
            RegExpMethod::Search,
            RegExpMethod::Match,
            RegExpMethod::Next,
            RegExpMethod::Split,
            RegExpMethod::Replace,
        ] {
            let views = check_views(&policy, method, None);
            assert!(views > 2);
            for at in 1..=views {
                for change in [
                    Change::Short,
                    Change::Long,
                    Change::Cancel,
                    Change::LongCancel,
                ] {
                    check_views(&policy, method, Some((at, change)));
                }
            }
        }
    }
}

fn check_views(policy: &Policy, method: RegExpMethod, target: Option<(usize, Change)>) -> usize {
    let mut realm = Realm::new(policy);
    let id = realm.regexp("(a|abc)+d", "g");
    let name = PropertyKey::String(realm.string("flags"));
    let flags = Value::String(realm.string("g"));
    realm.define(id, name, Partial::value(flags));
    let key = realm.last_index(id).key();
    realm.define(id, key, Partial::value(Value::Number(-0.0)));
    let input = realm.string("abcad ad");
    let replacement = if method == RegExpMethod::Replace {
        Value::String(realm.string("$1!"))
    } else {
        Value::Undefined
    };
    let args = [Value::String(input), replacement];
    let receiver = if method == RegExpMethod::Next {
        run(realm.heap.reserve(&realm.host, &mut realm.budget, 1, 0)).unwrap();
        let proto = realm
            .heap
            .create_object(&realm.host, &mut realm.budget, ObjectKind::Ordinary, None)
            .unwrap();
        realm
            .heap
            .install_intrinsic(Intrinsic::ObjectPrototype, proto)
            .unwrap();
        run(realm.heap.reserve(&realm.host, &mut realm.budget, 1, 0)).unwrap();
        let capture = jillclimb_heap::RegExpIteration {
            regexp: id,
            input,
            global: true,
            unicode: false,
        };
        Value::Object(
            realm
                .heap
                .create_regexp_iterator(
                    &realm.host,
                    &mut realm.budget,
                    capture,
                    Some(realm.prototype),
                )
                .unwrap(),
        )
    } else {
        Value::Object(id)
    };
    run(realm.heap.reserve(&realm.host, &mut realm.budget, 128, 256)).unwrap();
    let memory = realm.budget.used(Resource::MemoryBytes);
    let slots = realm.heap.slot_count().unwrap();
    let history = realm.heap.regexp_history().unwrap();
    *realm.host.views.target.lock().unwrap() = target;
    let result = realm.invoke(method, receiver, &args);
    assert_eq!(realm.host.views.live.load(Relaxed), 0);
    assert_eq!(realm.budget.used(Resource::MemoryBytes), memory);
    let Some((at, change)) = target else {
        assert!(
            matches!(result, Ok(BuiltinStep::Return(_))),
            "{method:?} {result:?}"
        );
        assert_ne!(realm.heap.regexp_history().unwrap(), history);
        return realm.host.views.count.load(Relaxed);
    };
    let expected = match change {
        Change::Short | Change::Long => Fault::Capacity,
        Change::Cancel | Change::LongCancel => Fault::Cancelled,
    };
    assert_eq!(result, Err(expected), "{method:?} {at} {change:?}");
    assert_eq!(realm.heap.regexp_history().unwrap(), history);
    assert_eq!(realm.heap.slot_count().unwrap(), slots);
    realm.host.cancelled.store(false, Relaxed);
    let mut inspect = Budget::new(policy);
    let last = LastIndex::get(&realm.host, &mut inspect, &realm.heap, id).unwrap();
    assert!(last.value.same_value(Value::Number(-0.0)));
    if matches!(change, Change::Cancel | Change::LongCancel) {
        assert_eq!(realm.budget.check(&realm.host), Err(Fault::Cancelled));
    } else {
        *realm.host.views.target.lock().unwrap() = None;
        assert!(matches!(
            realm.invoke(method, receiver, &args),
            Ok(BuiltinStep::Return(_))
        ));
        assert_ne!(realm.heap.regexp_history().unwrap(), history);
    }
    at
}

/// Strict assignment must fail even when a frozen index already has that value.
#[test]
fn frozen_index_refuses_same_value() {
    let mut realm = Realm::new(&Policy::default());
    let id = realm.regexp("a", "g");
    let last = realm.last_index(id);
    realm.define(
        id,
        last.key(),
        Descriptor {
            configurable: false,
            enumerable: false,
            kind: Kind::Data {
                value: last.value,
                writable: false,
            },
        }
        .into(),
    );
    assert!(
        !LastIndex::set(
            &realm.host,
            &mut realm.budget,
            &mut realm.heap,
            id,
            last.value
        )
        .unwrap()
    );
}

/// Equal key numbers in two heaps must not redirect a strict assignment.
#[test]
fn cross_heap_index() {
    let mut a = Realm::new(&Policy::default());
    a.string("lastIndex");
    let first = a.regexp("x", "g");
    let saved = a.last_index(first);
    let mut b = Realm::new(&Policy::default());
    let other = PropertyKey::String(b.string("different"));
    let second = b.regexp("x", "g");
    b.define(second, other, Descriptor::data(Value::Number(8.0)).into());
    assert_eq!(saved.key(), other);
    let value = Value::Number(13.0);
    assert!(LastIndex::set(&b.host, &mut b.budget, &mut b.heap, second, value).unwrap());
    assert_eq!(b.field(second, "different"), Value::Number(8.0));
    assert_eq!(b.last_index(second).value, value);
}
