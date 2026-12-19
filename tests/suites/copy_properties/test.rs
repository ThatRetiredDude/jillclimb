#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::pending;
use std::io::{self, ErrorKind as IoError};
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Waker};

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind, OwnQuery, Source};
use jillclimb_copy_properties::{Resume, assign, begin, resume};
use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ObjectMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Host, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

// A larger retained copy would increase the charge for every guest frame.
const _: () = assert!(size_of::<Resume>() <= 160);

struct Fixture {
    budget: OwnedBudget,
    heap: OwnedHeap<Local>,
    parent: ObjectId,
    source: ObjectId,
    target: ObjectId,
    function: ObjectId,
}

impl Fixture {
    fn new() -> Self {
        Self::setup(Heap::new(), Budget::new(&Policy::default()))
    }

    fn intercepted(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let mut test = Self::setup(heap, budget);
        let kind = ObjectKind::Proxy {
            kind: ProxyKind::Object,
            slots: Some(ProxySlots {
                target: test.source,
                handler: test.parent,
            }),
        };
        test.source = test
            .heap
            .create_object(&Local, &mut test.budget, kind, None)
            .unwrap();
        test
    }

    fn setup(mut heap: OwnedHeap<Local>, mut budget: OwnedBudget) -> Self {
        ready(heap.reserve(&Local, &mut budget, 48, 48)).unwrap();
        let parent = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let source = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
            .unwrap();
        let target = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
            .unwrap();
        let function = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Builtin(Builtin::Object(ObjectMethod::Is)),
                None,
            )
            .unwrap();
        Self {
            budget,
            heap,
            parent,
            source,
            target,
            function,
        }
    }

    fn key(&mut self, name: &str) -> PropertyKey {
        PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        )
    }

    fn define(&mut self, id: ObjectId, key: PropertyKey, desc: Descriptor) {
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, desc.into())
                .unwrap()
        );
    }

    fn keys(&mut self, values: &[Value]) -> Value {
        let kind = ObjectKind::Array {
            length: 0,
            writable: true,
        };
        let list = self
            .heap
            .create_object(&Local, &mut self.budget, kind, None)
            .unwrap();
        for (index, &value) in values.iter().enumerate() {
            let key = self.key(&index.to_string());
            self.define(list, key, Descriptor::data(value));
        }
        Value::Object(list)
    }

    fn descriptor(&mut self, enumerable: bool) -> Value {
        let id = self
            .heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap();
        for (name, value) in [
            ("value", Value::Number(90.0)),
            ("writable", Value::Boolean(false)),
            ("configurable", Value::Boolean(true)),
            ("enumerable", Value::Boolean(enumerable)),
        ] {
            let key = self.key(name);
            self.define(id, key, Descriptor::data(value));
        }
        Value::Object(id)
    }

    fn attributes(&self, step: CallStep<Resume>, name: Value) -> Resume {
        let CallStep::Forward {
            callee,
            receiver: Value::Undefined,
            new_target: None,
            args: Source::Own(OwnQuery::Attributes, object, key),
            resume,
        } = step
        else {
            panic!("expected own attributes, got {step:?}")
        };
        assert_eq!(
            callee,
            self.heap
                .intrinsic(Intrinsic::ReflectGetOwnPropertyDescriptor)
                .unwrap()
        );
        assert_eq!(object, self.source);
        assert_eq!(key.value(), name);
        resume
    }

    fn request(&self, step: CallStep<Resume>, method: Intrinsic, expected: &[Value]) -> Resume {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("unexpected {step:?}")
        };
        assert_eq!(callee, self.heap.intrinsic(method).unwrap());
        assert_eq!(receiver, Value::Undefined);
        assert_eq!(args.as_ref(), expected);
        resume
    }

    fn copied(&mut self, key: PropertyKey) -> Option<Value> {
        data(
            self.heap
                .own(&Local, &mut self.budget, self.target, key)
                .unwrap(),
        )
    }

    fn copy(&mut self, excluded: &[Value]) -> CallStep<Resume> {
        ready(begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            Value::Object(self.target),
            Value::Object(self.source),
            excluded,
        ))
        .unwrap()
    }

    fn assign(&mut self) -> CallStep<Resume> {
        ready(assign(
            &Local,
            &mut self.budget,
            &mut self.heap,
            Value::Object(self.target),
            Value::Object(self.source),
        ))
        .unwrap()
    }

    fn resume(&mut self, state: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            state,
            result,
        ))
        .unwrap()
    }
}

#[derive(Clone, Copy)]
enum Reply {
    Ready,
    Refuse,
    Short,
    Suspend,
    Cancel,
}

struct Storage(Mutex<Reply>);

impl Host for Storage {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        matches!(*self.0.lock().unwrap(), Reply::Cancel)
    }
}

impl HeapHost for Storage {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        let reply = *self.0.lock().unwrap();
        match reply {
            Reply::Refuse => Err(IoError::PermissionDenied.into()),
            Reply::Short => Ok(Vec::new()),
            Reply::Suspend => pending().await,
            Reply::Ready => Local.heap_slots(count).await.map_err(io::Error::other),
            Reply::Cancel => panic!("cancelled before requesting storage"),
        }
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Local.string_units(count).await.map_err(io::Error::other)
    }
}

fn complete(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(done) = step else {
        panic!("unexpected {step:?}");
    };
    done
}

fn callback(
    step: CallStep<Resume>,
    function: ObjectId,
    this: ObjectId,
    arguments: &[Value],
) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("unexpected {step:?}");
    };
    assert_eq!(callee, function);
    assert_eq!(receiver, Value::Object(this));
    assert_eq!(args.as_ref(), arguments);
    resume
}

fn accessor(function: ObjectId) -> Descriptor {
    Descriptor {
        kind: Kind::Accessor {
            get: Some(function),
            set: Some(function),
        },
        ..Descriptor::data(Value::Undefined)
    }
}

fn data(descriptor: Option<Descriptor>) -> Option<Value> {
    let d = descriptor?;
    assert!(d.enumerable && d.configurable);
    let Kind::Data {
        value,
        writable: true,
    } = d.kind
    else {
        panic!("expected a writable data property")
    };
    Some(value)
}

fn failed(reply: Reply, work: impl Future<Output = Result<CallStep<Resume>, Fault<io::Error>>>) {
    if matches!(reply, Reply::Suspend) {
        assert!(
            pin!(work)
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        return;
    }
    match (reply, ready(work).unwrap_err()) {
        (Reply::Refuse, Fault::Host(err)) => assert_eq!(err.kind(), IoError::PermissionDenied),
        (Reply::Short, Fault::Capacity) | (Reply::Cancel, Fault::Cancelled) => {}
        (_, other) => panic!("unexpected {other:?}"),
    }
}

/// Enumerate indices before names and symbols. Neither excluded nor inherited
/// accessors run. Re-read enumerability after each getter, ignoring new keys.
#[test]
fn changes_during_getter() {
    let mut f = Fixture::new();
    let first = f.key("2");
    let later = f.key("12");
    let deleted = f.key("gone");
    let added = f.key("new");
    let hidden = f.key("hidden");
    let skip = f.heap.create_symbol(&Local, &mut f.budget, None).unwrap();
    let keep = PropertyKey::Symbol(f.heap.create_symbol(&Local, &mut f.budget, None).unwrap());
    for key in [keep, PropertyKey::Symbol(skip), deleted, later, first] {
        f.define(f.source, key, accessor(f.function));
    }
    f.define(f.parent, deleted, accessor(f.function));
    f.define(
        f.source,
        hidden,
        Descriptor {
            enumerable: false,
            ..accessor(f.function)
        },
    );
    let before = f.budget.used(Resource::MemoryBytes);
    let state = callback(f.copy(&[Value::Symbol(skip)]), f.function, f.source, &[]);
    assert!(f.heap.has_work());
    assert!(
        f.heap
            .delete(&Local, &mut f.budget, f.source, deleted)
            .unwrap()
    );
    f.define(f.source, added, accessor(f.function));
    f.define(
        f.source,
        later,
        Descriptor {
            enumerable: false,
            ..accessor(f.function)
        },
    );
    f.define(f.source, hidden, Descriptor::data(Value::Null));
    let state = callback(
        f.resume(state, Ok(Value::Number(2.0))),
        f.function,
        f.source,
        &[],
    );
    assert_eq!(f.copied(first), Some(Value::Number(2.0)));
    assert_eq!(f.copied(hidden), Some(Value::Null));
    assert_eq!(
        complete(f.resume(state, Ok(Value::Number(3.0)))),
        BuiltinStep::Return(Value::Object(f.target))
    );
    assert_eq!(f.copied(keep), Some(Value::Number(3.0)));
    for key in [deleted, added, later, PropertyKey::Symbol(skip)] {
        assert_eq!(f.copied(key), None);
    }
    assert_eq!(f.budget.used(Resource::MemoryBytes), before);
    assert!(!f.heap.has_work());
}

/// Only assignment invokes an inherited setter. A nested spread creates an
/// own data property, and a setter throw preserves its original identity.
#[test]
fn writes_and_nested_copy() {
    let mut f = Fixture::new();
    let key = f.key("__proto__");
    let value = Value::Object(f.source);
    f.define(f.parent, key, accessor(f.function));
    f.define(f.source, key, Descriptor::data(value));
    let before = f.budget.used(Resource::MemoryBytes);
    let state = callback(f.assign(), f.function, f.target, &[value]);
    assert_eq!(f.copied(key), None);
    assert_eq!(
        complete(f.copy(&[])),
        BuiltinStep::Return(Value::Object(f.target))
    );
    assert_eq!(f.copied(key), Some(value));
    assert!(f.heap.has_work());
    assert_eq!(
        complete(f.resume(state, Err(value))),
        BuiltinStep::Throw(value)
    );
    assert_eq!(f.budget.used(Resource::MemoryBytes), before);
    assert!(!f.heap.has_work());
}

/// Strict assignment stops on a read-only property. Completed earlier writes
/// survive that guest exception and the pending key list is released.
#[test]
fn rejected_assignment() {
    let mut f = Fixture::new();
    let a = f.key("a");
    let b = f.key("b");
    let c = f.key("c");
    let value = Value::Number(9.0);
    for key in [a, b, c] {
        f.define(f.source, key, Descriptor::data(value));
    }
    f.define(
        f.parent,
        b,
        Descriptor {
            kind: Kind::Data {
                value: Value::Null,
                writable: false,
            },
            ..Descriptor::data(Value::Null)
        },
    );
    assert_eq!(complete(f.assign()), BuiltinStep::Error(ErrorKind::Type));
    assert_eq!(f.copied(a), Some(value));
    assert_eq!(f.copied(b), None);
    assert_eq!(f.copied(c), None);
    assert!(!f.heap.has_work());
}

/// Nullish sources are empty. String sources expose UTF-16 code units,
/// including lone surrogates, as enumerable properties but omit length.
#[test]
fn primitive_sources() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(
        &Local,
        &mut budget,
        Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 16,
        64,
    ))
    .unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let target = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let proto = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::StringPrototype, proto)
        .unwrap();
    let text = heap.intern(&Local, &mut budget, &[0xd800, 0x41]).unwrap();
    for source in [Value::Null, Value::Undefined, Value::String(text)] {
        let value = Value::Object(target);
        let step = ready(begin(&Local, &mut budget, &mut heap, value, source, &[])).unwrap();
        assert_eq!(complete(step), BuiltinStep::Return(value));
    }
    assert_eq!(heap.own_key_count(&Local, &mut budget, target).unwrap(), 2);
    for (name, unit) in [("0", 0xd800), ("1", 0x41)] {
        let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, name).unwrap());
        let value = Value::String(heap.intern(&Local, &mut budget, &[unit]).unwrap());
        assert_eq!(
            data(heap.own(&Local, &mut budget, target, key).unwrap()),
            Some(value)
        );
    }
}

/// Interrupt both the initial scratch allocation and the first target growth.
/// Scratch and tentative writes must roll back.
#[test]
fn storage_interruptions() {
    for policy in [Policy::default(), Policy::permissive()] {
        for reply in [Reply::Refuse, Reply::Short, Reply::Suspend, Reply::Cancel] {
            for after_getter in [false, true] {
                let host = Storage(Mutex::new(Reply::Ready));
                let mut budget = Budget::new(&policy);
                let mut heap = Heap::new();
                ready(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
                let source = heap
                    .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                    .unwrap();
                let target = heap
                    .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                    .unwrap();
                let function = heap
                    .create_object(
                        &host,
                        &mut budget,
                        ObjectKind::Builtin(Builtin::Object(ObjectMethod::Is)),
                        None,
                    )
                    .unwrap();
                let key = PropertyKey::String(heap.intern(&host, &mut budget, &[0x6b]).unwrap());
                assert!(
                    heap.define(&host, &mut budget, source, key, accessor(function).into())
                        .unwrap()
                );
                let before = budget.used(Resource::MemoryBytes);
                if after_getter {
                    let step = ready(begin(
                        &host,
                        &mut budget,
                        &mut heap,
                        Value::Object(target),
                        Value::Object(source),
                        &[],
                    ))
                    .unwrap();
                    let state = callback(step, function, source, &[]);
                    *host.0.lock().unwrap() = reply;
                    failed(
                        reply,
                        resume(&host, &mut budget, &mut heap, state, Ok(Value::Null)),
                    );
                } else {
                    *host.0.lock().unwrap() = reply;
                    failed(
                        reply,
                        begin(
                            &host,
                            &mut budget,
                            &mut heap,
                            Value::Object(target),
                            Value::Object(source),
                            &[],
                        ),
                    );
                }
                assert!(!heap.has_work());
                assert_eq!(budget.used(Resource::MemoryBytes), before);
                *host.0.lock().unwrap() = Reply::Ready;
                let mut observer = Budget::new(&policy);
                assert!(
                    heap.own(&host, &mut observer, target, key)
                        .unwrap()
                        .is_none()
                );
                if matches!(reply, Reply::Refuse | Reply::Suspend) {
                    let step = ready(begin(
                        &host,
                        &mut budget,
                        &mut heap,
                        Value::Object(target),
                        Value::Object(source),
                        &[],
                    ))
                    .unwrap();
                    let state = callback(step, function, source, &[]);
                    let step = ready(resume(
                        &host,
                        &mut budget,
                        &mut heap,
                        state,
                        Ok(Value::Null),
                    ))
                    .unwrap();
                    assert_eq!(complete(step), BuiltinStep::Return(Value::Object(target)));
                }
            }
        }
    }
}

/// Dropping a callback continuation before its first poll releases scratch.
/// Running out of fuel in a resumed operation cannot be caught by guest code.
#[test]
fn stop_on_resume() {
    let mut f = Fixture::new();
    let key = f.key("a");
    f.define(f.source, key, accessor(f.function));
    let before = f.budget.used(Resource::MemoryBytes);
    let state = callback(f.copy(&[]), f.function, f.source, &[]);
    drop(resume(
        &Local,
        &mut f.budget,
        &mut f.heap,
        state,
        Ok(Value::Null),
    ));
    assert!(!f.heap.has_work());
    let state = callback(f.copy(&[]), f.function, f.source, &[]);
    let Limit::Finite(max) = f.budget.policy().limit(Resource::Fuel) else {
        panic!()
    };
    let remaining = max - f.budget.used(Resource::Fuel);
    f.budget.charge(&Local, Resource::Fuel, remaining).unwrap();
    assert!(matches!(
        ready(resume(
            &Local,
            &mut f.budget,
            &mut f.heap,
            state,
            Err(Value::Null)
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(f.budget.used(Resource::MemoryBytes), before);
    assert!(!f.heap.has_work());
}

/// A nested trap sees its own scratch frame. Excluded keys never reach
/// the descriptor trap and only an independent Get supplies a copied value.
#[test]
fn intercepted_copy() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut f = Fixture::intercepted(&policy);
        let source = Value::Object(f.source);
        let skip = Value::Symbol(f.heap.well_known(WellKnownSymbol::Species).unwrap());
        let hidden = Value::Symbol(f.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
        let name = f.heap.intern_str(&Local, &mut f.budget, "shown").unwrap();
        let shown = Value::String(name);
        let absent = Value::Symbol(f.heap.well_known(WellKnownSymbol::Iterator).unwrap());
        let list = f.keys(&[hidden, skip, shown, absent]);
        let no = f.descriptor(false);
        let yes = f.descriptor(true);
        let before = f.budget.used(Resource::MemoryBytes);
        let step = f.copy(&[skip, skip]);
        let outer = f.request(step, Intrinsic::ReflectOwnKeys, &[source]);
        let step = f.copy(&[hidden]);
        let inner = f.request(step, Intrinsic::ReflectOwnKeys, &[source]);
        assert_eq!(
            complete(f.resume(inner, Err(skip))),
            BuiltinStep::Throw(skip)
        );
        let step = f.resume(outer, Ok(list));
        let state = f.attributes(step, hidden);
        let step = f.resume(state, Ok(no));
        let state = f.attributes(step, shown);
        let step = f.resume(state, Ok(yes));
        let state = f.request(step, Intrinsic::ReflectGet, &[source, shown, source]);
        let step = f.resume(state, Ok(Value::Number(3.0)));
        let state = f.attributes(step, absent);
        assert_eq!(
            complete(f.resume(state, Ok(Value::Undefined))),
            BuiltinStep::Return(Value::Object(f.target))
        );
        assert_eq!(
            f.copied(PropertyKey::String(name)),
            Some(Value::Number(3.0))
        );
        assert_eq!(f.heap.own_key_count(&Local, &mut f.budget, f.target), Ok(1));
        assert!(!f.heap.has_work());
        assert_eq!(f.budget.used(Resource::MemoryBytes), before);
    }
}

/// Rejected, malformed and discarded trap results release all private
/// storage without adding a property. The next operation can start cleanly.
#[test]
fn intercepted_abrupt() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut f = Fixture::intercepted(&policy);
        let source = Value::Object(f.source);
        let key = Value::Symbol(f.heap.well_known(WellKnownSymbol::Species).unwrap());
        let list = f.keys(&[key]);
        let invalid = f.keys(&[key, Value::Null]);
        let before = f.budget.used(Resource::MemoryBytes);
        for result in [Value::Null, invalid] {
            let step = f.assign();
            let state = f.request(step, Intrinsic::ReflectOwnKeys, &[source]);
            assert!(matches!(
                ready(resume(
                    &Local,
                    &mut f.budget,
                    &mut f.heap,
                    state,
                    Ok(result)
                )),
                Err(Fault::InvalidState)
            ));
            assert!(!f.heap.has_work());
        }
        let step = f.assign();
        let state = f.request(step, Intrinsic::ReflectOwnKeys, &[source]);
        let step = f.resume(state, Ok(list));
        let state = f.attributes(step, key);
        drop(resume(
            &Local,
            &mut f.budget,
            &mut f.heap,
            state,
            Ok(Value::Null),
        ));
        assert!(!f.heap.has_work());
        assert_eq!(f.heap.own_key_count(&Local, &mut f.budget, f.target), Ok(0));
        assert_eq!(f.budget.used(Resource::MemoryBytes), before);
    }
}

/// Interrupt allocation of exclusions before a trap and of retained keys
/// after it. Partial storage rolls back and a cancelled budget stays spent.
#[test]
fn interrupted_trap_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        for reply in [Reply::Refuse, Reply::Short, Reply::Suspend, Reply::Cancel] {
            for after_keys in [false, true] {
                let host = Storage(Mutex::new(Reply::Ready));
                let mut budget = Budget::new(&policy);
                let mut heap = ready(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
                ready(heap.reserve(&host, &mut budget, 8, 8)).unwrap();
                let target = heap
                    .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                    .unwrap();
                let kind = ObjectKind::Proxy {
                    kind: ProxyKind::Object,
                    slots: Some(ProxySlots {
                        target,
                        handler: target,
                    }),
                };
                let proxy =
                    Value::Object(heap.create_object(&host, &mut budget, kind, None).unwrap());
                let symbol = Value::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
                let list = heap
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
                let zero = heap.intern_str(&host, &mut budget, "0").unwrap();
                assert!(
                    heap.define(
                        &host,
                        &mut budget,
                        list,
                        PropertyKey::String(zero),
                        Descriptor::data(symbol).into()
                    )
                    .unwrap()
                );
                let object = Value::Object(target);
                let before = budget.used(Resource::MemoryBytes);
                if after_keys {
                    let CallStep::Call { resume: state, .. } =
                        ready(assign(&host, &mut budget, &mut heap, object, proxy)).unwrap()
                    else {
                        panic!()
                    };
                    *host.0.lock().unwrap() = reply;
                    failed(
                        reply,
                        resume(
                            &host,
                            &mut budget,
                            &mut heap,
                            state,
                            Ok(Value::Object(list)),
                        ),
                    );
                } else {
                    *host.0.lock().unwrap() = reply;
                    failed(
                        reply,
                        begin(&host, &mut budget, &mut heap, object, proxy, &[symbol]),
                    );
                }
                *host.0.lock().unwrap() = Reply::Ready;
                assert!(!heap.has_work());
                assert_eq!(budget.used(Resource::MemoryBytes), before);
                let mut observer = Budget::new(&policy);
                let copy = ready(heap.duplicate(&host, observer.host_setup().budget())).unwrap();
                assert_eq!(copy.own_key_count(&host, &mut observer, target).unwrap(), 0);
                if matches!(reply, Reply::Cancel) {
                    assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
                    continue;
                }
                let CallStep::Call { resume: state, .. } = ready(begin(
                    &host,
                    &mut budget,
                    &mut heap,
                    object,
                    proxy,
                    &[symbol],
                ))
                .unwrap() else {
                    panic!()
                };
                let step = ready(resume(
                    &host,
                    &mut budget,
                    &mut heap,
                    state,
                    Ok(Value::Object(list)),
                ))
                .unwrap();
                assert_eq!(complete(step), BuiltinStep::Return(object));
                assert!(!heap.has_work());
            }
        }
    }
}

/// A delivered getter cannot retire or replay the setter on the same key.
/// Reject even an unpolled stale transfer without charging either resource.
#[test]
fn delivered_getter_cannot_claim_setter() {
    let mut fixture = Fixture::new();
    let key = fixture.key("item");
    fixture.define(fixture.parent, key, accessor(fixture.function));
    fixture.define(fixture.source, key, accessor(fixture.function));
    let memory = fixture.budget.used(Resource::MemoryBytes);
    let getter = callback(fixture.assign(), fixture.function, fixture.source, &[]);
    let value = Value::Object(fixture.source);
    let setter = callback(
        fixture.resume(getter, Ok(value)),
        fixture.function,
        fixture.target,
        &[value],
    );
    let fuel = fixture.budget.used(Resource::Fuel);
    let held = fixture.budget.used(Resource::MemoryBytes);
    drop(resume(
        &Local,
        &mut fixture.budget,
        &mut fixture.heap,
        getter,
        Err(value),
    ));
    assert!(matches!(
        getter.abandon(&mut fixture.budget, &mut fixture.heap),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        ready(resume(
            &Local,
            &mut fixture.budget,
            &mut fixture.heap,
            getter,
            Ok(value)
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(fixture.budget.used(Resource::Fuel), fuel);
    assert_eq!(fixture.budget.used(Resource::MemoryBytes), held);
    assert_eq!(
        complete(fixture.resume(setter, Ok(Value::Null))),
        BuiltinStep::Return(Value::Object(fixture.target))
    );
    assert_eq!(fixture.budget.used(Resource::MemoryBytes), memory);
    assert!(!fixture.heap.has_work());
}
