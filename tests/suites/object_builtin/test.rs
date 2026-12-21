#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::BuiltinStep::Return;
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, OwnQuery, Source};
use jillclimb_heap::{ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, ObjectMethod, WellKnownSymbol};
use jillclimb_own_properties::{Properties, own_properties};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
}

impl Realm {
    fn new() -> Self {
        Self::with_policy(&Policy::default())
    }

    fn with_policy(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        Self { heap, budget }
    }

    fn call(&mut self, method: ObjectMethod, receiver: Value, args: &[Value]) -> BuiltinStep {
        let call = Call {
            receiver,
            new_target: None,
            args,
        };
        ready(jillclimb_object_builtin::call(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))
        .unwrap()
    }

    fn object(&mut self, prototype: Value) -> ObjectId {
        let Return(Value::Object(object)) =
            self.call(ObjectMethod::Create, Value::Undefined, &[prototype])
        else {
            panic!()
        };
        object
    }

    fn proxy(&mut self) -> Value {
        let slots = ProxySlots {
            target: self.object(Value::Null),
            handler: self.object(Value::Null),
        };
        let kind = ObjectKind::Proxy {
            kind: ProxyKind::Object,
            slots: Some(slots),
        };
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        Value::Object(
            self.heap
                .create_object(&Local, &mut self.budget, kind, None)
                .unwrap(),
        )
    }

    fn array(&mut self, values: &[Value]) -> Value {
        let (slots, units) = jillclimb_array_like::list_capacity(values.len()).unwrap();
        ready(self.heap.reserve(&Local, &mut self.budget, slots, units)).unwrap();
        Value::Object(
            jillclimb_array_like::array_from_list(&Local, &mut self.budget, &mut self.heap, values)
                .unwrap(),
        )
    }

    fn attributes(
        &self,
        step: CallStep<jillclimb_object_builtin::Resume>,
        target: Value,
        name: Value,
    ) -> jillclimb_object_builtin::Resume {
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
        assert_eq!(Value::Object(object), target);
        assert_eq!(key.value(), name);
        resume
    }

    fn request(
        &self,
        step: CallStep<jillclimb_object_builtin::Resume>,
        method: Intrinsic,
        arguments: &[Value],
    ) -> jillclimb_object_builtin::Resume {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("expected {method:?}, got {step:?}")
        };
        assert_eq!(callee, self.heap.intrinsic(method).unwrap());
        assert_eq!(receiver, Value::Undefined);
        assert_eq!(args.as_ref(), arguments);
        resume
    }

    fn attrs(&mut self, enumerable: bool) -> Value {
        let attrs = self.object(Value::Null);
        self.put(attrs, "configurable", Value::Boolean(true));
        self.put(attrs, "enumerable", Value::Boolean(enumerable));
        self.put(attrs, "writable", Value::Boolean(true));
        self.put(attrs, "value", Value::Null);
        Value::Object(attrs)
    }

    fn definition(
        &self,
        step: CallStep<jillclimb_object_builtin::Resume>,
        target: Value,
        key: Value,
    ) -> (jillclimb_object_builtin::Resume, ObjectId) {
        let CallStep::Call {
            args: Arguments::Three([_, _, Value::Object(attrs)]),
            ..
        } = step
        else {
            panic!("missing internal definition")
        };
        let next = self.request(
            step,
            Intrinsic::ReflectDefineProperty,
            &[target, key, Value::Object(attrs)],
        );
        assert_eq!(self.heap.prototype(attrs).unwrap(), None);
        (next, attrs)
    }

    fn put(&mut self, object: ObjectId, name: &str, value: Value) {
        ready(self.heap.reserve(&Local, &mut self.budget, 2, name.len())).unwrap();
        let key = PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        );
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    object,
                    key,
                    Descriptor::data(value).into()
                )
                .unwrap()
        );
    }

    fn text(&mut self, name: &str) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, name.len())).unwrap();
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        )
    }

    fn key(&mut self, name: &str) -> PropertyKey {
        let Value::String(id) = self.text(name) else {
            panic!()
        };
        PropertyKey::String(id)
    }

    fn descriptor(&mut self, id: ObjectId, name: &str) -> Option<Descriptor> {
        let key = self.key(name);
        self.heap.own(&Local, &mut self.budget, id, key).unwrap()
    }

    fn read(&mut self, object: ObjectId, key: PropertyKey) -> Value {
        let property = self
            .heap
            .own(&Local, &mut self.budget, object, key)
            .unwrap()
            .unwrap();
        let Kind::Data {
            value,
            writable: true,
        } = property.kind
        else {
            panic!()
        };
        assert!(property.enumerable && property.configurable);
        value
    }

    fn diagnostic(&mut self, outcome: BuiltinStep, expected: &str) {
        let BuiltinStep::Throw(Value::Object(error)) = outcome else {
            panic!("expected a diagnostic, got {outcome:?}");
        };
        assert_eq!(
            self.heap.prototype(error).unwrap(),
            Some(self.heap.intrinsic(Intrinsic::TypeErrorPrototype).unwrap())
        );
        let Kind::Data {
            value: Value::String(message),
            ..
        } = self.descriptor(error, "message").unwrap().kind
        else {
            panic!()
        };
        assert_eq!(
            String::from_utf16(self.heap.string(message).unwrap()).unwrap(),
            expected
        );
    }

    fn items(&mut self, value: Value) -> Vec<Value> {
        let Value::Object(array) = value else {
            panic!()
        };
        assert_eq!(
            self.heap.prototype(array).unwrap(),
            Some(self.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
        );
        let ObjectKind::Array {
            length,
            writable: true,
        } = self.heap.kind(array).unwrap()
        else {
            panic!()
        };
        let mut items = Vec::new();
        for index in 0..length {
            let key = self
                .heap
                .find_index(&Local, &mut self.budget, index)
                .unwrap()
                .unwrap();
            items.push(self.read(array, PropertyKey::String(key)));
        }
        items
    }

    fn list(&mut self, method: ObjectMethod, object: Value) -> Vec<Value> {
        let Return(array) = self.call(method, Value::Undefined, &[object]) else {
            panic!()
        };
        self.items(array)
    }

    fn begin(
        &mut self,
        method: ObjectMethod,
        call: Call<'_>,
    ) -> CallStep<jillclimb_object_builtin::Resume> {
        ready(jillclimb_object_builtin::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))
        .unwrap()
    }

    fn resume(
        &mut self,
        state: jillclimb_object_builtin::Resume,
        call: Call<'_>,
        result: Result<Value, Value>,
    ) -> CallStep<jillclimb_object_builtin::Resume> {
        ready(jillclimb_object_builtin::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            state,
            call.args,
            result,
        ))
        .unwrap()
    }

    fn reject_reply(
        &mut self,
        state: jillclimb_object_builtin::Resume,
        call: Call<'_>,
        value: Value,
    ) {
        let slots = self.heap.slot_count().unwrap();
        let result = ready(jillclimb_object_builtin::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            state,
            call.args,
            Ok(value),
        ));
        assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
        assert_eq!(self.heap.slot_count().unwrap(), slots);
    }
}

/// Defining a numeric key returns the original object. Descriptor reflection
/// creates a distinct object with the realm's original Object prototype.
#[test]
fn definition_and_integrity() {
    let mut realm = Realm::new();
    let target = Value::Object(realm.object(Value::Null));
    let attributes = realm.object(Value::Null);
    realm.put(attributes, "value", Value::Null);
    realm.put(attributes, "writable", Value::Boolean(true));
    let key = Value::Number(-0.0);
    let args = [target, key, Value::Object(attributes)];
    assert_eq!(
        realm.call(ObjectMethod::DefineProperty, Value::Null, &args),
        Return(target)
    );
    assert_eq!(
        realm.call(ObjectMethod::HasOwnProperty, target, &[Value::Number(0.0)]),
        Return(Value::Boolean(true))
    );
    assert_eq!(
        realm.call(ObjectMethod::PropertyIsEnumerable, target, &[key]),
        Return(Value::Boolean(false))
    );
    let Return(Value::Object(copy)) =
        realm.call(ObjectMethod::GetOwnPropertyDescriptor, Value::Null, &args)
    else {
        panic!()
    };
    assert_ne!(copy, attributes);
    assert_eq!(
        realm.heap.prototype(copy).unwrap(),
        Some(realm.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap())
    );
    assert_eq!(
        realm.call(ObjectMethod::Seal, Value::Null, &[target]),
        Return(target)
    );
    assert_eq!(
        realm.call(ObjectMethod::IsFrozen, Value::Null, &[target]),
        Return(Value::Boolean(false))
    );
    assert_eq!(
        realm.call(ObjectMethod::Freeze, Value::Null, &[target]),
        Return(target)
    );
    assert_eq!(
        realm.call(ObjectMethod::IsFrozen, Value::Null, &[target]),
        Return(Value::Boolean(true))
    );
    assert_eq!(
        realm.call(ObjectMethod::DefineProperty, Value::Null, &args),
        TYPE_ERROR
    );
}

/// Static and legacy setters handle invalid prototypes differently.
/// Prototype cycles and mutation of the intrinsic Object prototype fail.
#[test]
fn prototypes() {
    let mut realm = Realm::new();
    let root = Value::Object(realm.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap());
    let parent = Value::Object(realm.object(root));
    let child = Value::Object(realm.object(parent));
    assert_eq!(
        realm.call(ObjectMethod::GetPrototypeOf, Value::Null, &[child]),
        Return(parent)
    );
    assert_eq!(
        realm.call(ObjectMethod::IsPrototypeOf, root, &[child]),
        Return(Value::Boolean(true))
    );
    for args in [
        [parent, child],
        [root, parent],
        [child, Value::Boolean(false)],
    ] {
        assert_eq!(
            realm.call(ObjectMethod::SetPrototypeOf, Value::Null, &args),
            TYPE_ERROR
        );
    }
    assert_eq!(
        realm.call(ObjectMethod::ProtoSet, child, &[Value::Undefined]),
        Return(Value::Undefined)
    );
    assert_eq!(
        realm.call(ObjectMethod::ProtoGet, child, &[]),
        Return(parent)
    );
    assert_eq!(
        realm.call(ObjectMethod::IsPrototypeOf, Value::Null, &[Value::Null]),
        Return(Value::Boolean(false))
    );
}

/// Getter lookup traverses prototypes without calling the function. The own
/// property check still distinguishes the inheriting child.
#[test]
fn inherited_getter() {
    let mut realm = Realm::new();
    let parent = Value::Object(realm.object(Value::Null));
    let child = Value::Object(realm.object(parent));
    let getter = Value::Object(realm.heap.intrinsic(Intrinsic::FunctionPrototype).unwrap());
    let key = Value::Symbol(realm.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    assert_eq!(
        realm.call(ObjectMethod::DefineGetter, parent, &[key, getter]),
        Return(Value::Undefined)
    );
    assert_eq!(
        realm.call(ObjectMethod::LookupGetter, child, &[key]),
        Return(getter)
    );
    assert_eq!(
        realm.call(ObjectMethod::HasOwn, Value::Null, &[child, key]),
        Return(Value::Boolean(false))
    );
    assert_eq!(
        realm.call(ObjectMethod::DefineSetter, child, &[key, child]),
        TYPE_ERROR
    );
}

/// Fallback tags use internal slots. An inherited string tag overrides
/// them and can contain an unpaired UTF-16 surrogate.
#[test]
fn tags() {
    let mut realm = Realm::new();
    let Return(Value::String(tag)) = realm.call(ObjectMethod::ToString, Value::Number(0.0), &[])
    else {
        panic!()
    };
    assert_eq!(
        realm.heap.string(tag).unwrap(),
        "[object Number]".encode_utf16().collect::<Vec<_>>()
    );
    let target = realm.heap.intrinsic(Intrinsic::ArrayValues).unwrap();
    for callee in [Some(target), None] {
        ready(realm.heap.reserve(&Local, &mut realm.budget, 6, 12)).unwrap();
        let (batch, args) = realm
            .heap
            .arguments(&Local, &mut realm.budget)
            .unwrap()
            .finish(callee)
            .unwrap();
        batch.commit();
        let Return(Value::String(tag)) =
            realm.call(ObjectMethod::ToString, Value::Object(args), &[])
        else {
            panic!("missing arguments tag")
        };
        assert_eq!(
            realm.heap.string(tag).unwrap(),
            "[object Arguments]".encode_utf16().collect::<Vec<_>>()
        );
    }
    let parent = realm.object(Value::Null);
    let child = Value::Object(realm.object(Value::Object(parent)));
    let key = PropertyKey::Symbol(realm.heap.well_known(WellKnownSymbol::ToStringTag).unwrap());
    ready(realm.heap.reserve(&Local, &mut realm.budget, 2, 1)).unwrap();
    let id = realm
        .heap
        .intern(&Local, &mut realm.budget, &[0xd800])
        .unwrap();
    assert!(
        realm
            .heap
            .define(
                &Local,
                &mut realm.budget,
                parent,
                key,
                Descriptor::data(Value::String(id)).into()
            )
            .unwrap()
    );
    let Return(Value::String(tag)) = realm.call(ObjectMethod::ToString, child, &[]) else {
        panic!()
    };
    assert_eq!(
        realm.heap.string(tag).unwrap(),
        "[object "
            .encode_utf16()
            .chain([0xd800, 93])
            .collect::<Vec<_>>()
    );
}

/// Object passed as a constructor with a distinct new target ignores its
/// value argument and uses that target's prototype.
#[test]
fn alternate_new_target() {
    let mut realm = Realm::new();
    let target = realm.heap.intrinsic(Intrinsic::Array).unwrap();
    let args = &[Value::Number(1.0)];
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(target),
        args,
    };
    let Return(Value::Object(id)) = ready(jillclimb_object_builtin::call(
        &Local,
        &mut realm.budget,
        &mut realm.heap,
        ObjectMethod::Constructor,
        call,
    ))
    .unwrap() else {
        panic!()
    };
    assert_eq!(realm.heap.kind(id).unwrap(), ObjectKind::Ordinary);
    assert_eq!(
        realm.heap.prototype(id).unwrap(),
        Some(realm.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
    );
    let Return(Value::Object(boxed)) =
        realm.call(ObjectMethod::Constructor, Value::Undefined, args)
    else {
        panic!()
    };
    assert_eq!(realm.heap.kind(boxed).unwrap(), ObjectKind::Number(1.0));
}

/// Name, symbol and enumerable filters preserve own-key order and exclude
/// inherited properties. Entries are fresh, ordinary pairs.
#[test]
fn ordered_own_properties() {
    let mut realm = Realm::new();
    let parent = realm.object(Value::Null);
    realm.put(parent, "inherited", Value::Null);
    let object = realm.object(Value::Object(parent));
    let target = Value::Object(object);
    let first = realm.text("4294967295");
    let two = realm.text("2");
    let seven = realm.text("7");
    realm.put(object, "4294967295", Value::Null);
    realm.put(object, "7", Value::Number(77.0));
    realm.put(object, "2", Value::Boolean(false));
    let symbol = realm.heap.well_known(WellKnownSymbol::Iterator).unwrap();
    let hidden = realm.text("hidden");
    let Value::String(name) = hidden else {
        panic!()
    };
    for key in [PropertyKey::Symbol(symbol), PropertyKey::String(name)] {
        assert!(
            realm
                .heap
                .define(
                    &Local,
                    &mut realm.budget,
                    object,
                    key,
                    jillclimb_property::Partial::value(Value::Null)
                )
                .unwrap()
        );
    }
    let keys = [two, seven, first];
    let values = [Value::Boolean(false), Value::Number(77.0), Value::Null];
    assert_eq!(realm.list(ObjectMethod::Keys, target), keys);
    assert_eq!(realm.list(ObjectMethod::Values, target), values);
    assert_eq!(
        realm.list(ObjectMethod::GetOwnPropertyNames, target),
        [two, seven, first, hidden]
    );
    assert_eq!(
        realm.list(ObjectMethod::GetOwnPropertySymbols, target),
        [Value::Symbol(symbol)]
    );
    let entries = realm.list(ObjectMethod::Entries, target);
    assert_eq!(entries.len(), keys.len());
    for (pair, (key, value)) in entries.into_iter().zip(keys.into_iter().zip(values)) {
        assert_eq!(realm.items(pair), [key, value]);
    }
    let Return(array) = ready(own_properties(
        &Local,
        &mut realm.budget,
        &mut realm.heap,
        target,
        Properties::AllKeys,
    ))
    .unwrap() else {
        panic!()
    };
    assert_eq!(
        realm.items(array),
        [two, seven, first, hidden, Value::Symbol(symbol)]
    );
}

/// A direct descriptor result and a staged entries list both commit as one
/// batch. Exhaustion before, during or at the last charge publishes nothing.
#[test]
fn enumeration_publication() {
    for preset in [Policy::default(), Policy::permissive()] {
        for selection in [Properties::Descriptors, Properties::Entries] {
            let collect = |policy: &Policy, exhausted: bool| {
                let mut realm = Realm::with_policy(policy);
                let object = realm.object(Value::Null);
                realm.put(object, "first", Value::Object(object));
                realm.put(object, "__proto__", Value::Boolean(true));
                ready(realm.heap.reserve(&Local, &mut realm.budget, 64, 128)).unwrap();
                let slots = realm.heap.slot_count().unwrap();
                let memory = realm.budget.used(Resource::MemoryBytes);
                let start = realm.budget.used(Resource::Fuel);
                let step = ready(jillclimb_own_properties::begin(
                    &Local,
                    &mut realm.budget,
                    &mut realm.heap,
                    Value::Object(object),
                    selection,
                ));
                assert!(!realm.heap.has_work());
                assert_eq!(realm.budget.used(Resource::MemoryBytes), memory);
                if exhausted {
                    assert!(matches!(step, Err(Fault::Exhausted(Resource::Fuel))));
                    assert!(matches!(
                        realm.budget.status::<()>(),
                        Err(Fault::Exhausted(Resource::Fuel))
                    ));
                    assert_eq!(realm.heap.slot_count().unwrap(), slots);
                } else {
                    let CallStep::Complete(Return(Value::Object(result))) = step.unwrap() else {
                        panic!("missing enumeration result")
                    };
                    assert_ne!(object, result);
                    assert!(realm.heap.slot_count().unwrap() > slots);
                }
                (start, realm.budget.used(Resource::Fuel))
            };
            let (start, total) = collect(&preset, false);
            let mut policy = preset.clone();
            let cost = total - start;
            for remaining in [0, cost / 4, cost / 2, 3 * cost / 4, cost - 1] {
                policy.set(Resource::Fuel, Limit::Finite(start + remaining));
                collect(&policy, true);
            }
            policy.set(Resource::Fuel, Limit::Finite(total));
            assert_eq!(collect(&policy, false), (start, total));
        }
    }
}

/// Only the current owner can release a staged list. An unstarted proxy
/// key query and out-of-order or stale getters cannot discard the outer list.
#[test]
fn abandon_nested_enumeration() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut realm = Realm::with_policy(&policy);
        let source = Value::Object(realm.object(Value::Null));
        let key = realm.text("x");
        let getter = Value::Object(realm.heap.intrinsic(Intrinsic::Object).unwrap());
        assert_eq!(
            realm.call(ObjectMethod::DefineGetter, source, &[key, getter]),
            Return(Value::Undefined)
        );
        let mut begin = || {
            let CallStep::Call {
                receiver, resume, ..
            } = ready(jillclimb_own_properties::begin(
                &Local,
                &mut realm.budget,
                &mut realm.heap,
                source,
                Properties::Values,
            ))
            .unwrap()
            else {
                panic!("missing getter call")
            };
            assert_eq!(receiver, source);
            resume
        };
        let outer = begin();
        let inner = begin();
        let proxy = realm.proxy();
        let step = realm.begin(
            ObjectMethod::Keys,
            Call {
                receiver: Value::Undefined,
                new_target: None,
                args: &[proxy],
            },
        );
        let pending = realm.request(step, Intrinsic::ReflectOwnKeys, &[proxy]);
        pending.abandon(&mut realm.budget, &mut realm.heap).unwrap();
        assert_eq!(
            outer.abandon(&mut realm.budget, &mut realm.heap),
            Err(Fault::InvalidState)
        );
        inner.abandon(&mut realm.budget, &mut realm.heap).unwrap();
        assert_eq!(
            inner.abandon(&mut realm.budget, &mut realm.heap),
            Err(Fault::InvalidState)
        );
        assert!(realm.heap.has_work());
        let CallStep::Complete(Return(array)) = ready(jillclimb_own_properties::resume(
            &Local,
            &mut realm.budget,
            &mut realm.heap,
            outer,
            Ok(source),
        ))
        .unwrap() else {
            panic!("lost outer enumeration")
        };
        assert_eq!(realm.items(array), [source]);
        assert!(!realm.heap.has_work());
    }
}

/// Name-only queries retain the lexicographic order of uninitialized
/// exports. An operation that needs their descriptors throws atomically.
#[test]
fn namespace_keys() {
    let mut r = Realm::new();
    let object = ready(r.heap.create_namespace(&Local, &mut r.budget, 0)).unwrap();
    let target = Value::Object(object);
    let ten = r.text("10");
    let two = r.text("2");
    let tag = Value::Symbol(r.heap.well_known(WellKnownSymbol::ToStringTag).unwrap());
    ready(r.heap.reserve(&Local, &mut r.budget, 3, 0)).unwrap();
    let mut batch = r.heap.batch();
    let cell = batch.create_export(&Local, &mut r.budget, 1, None).unwrap();
    batch.commit();
    for name in [two, ten] {
        let Value::String(id) = name else { panic!() };
        r.heap
            .prepend_export(
                &Local,
                &mut r.budget,
                object,
                id,
                jillclimb_heap::NamespaceTarget::Cell(cell),
            )
            .unwrap();
    }
    for (selection, expected) in [
        (Properties::AllKeys, &[ten, two, tag][..]),
        (Properties::Names, &[ten, two][..]),
        (Properties::Symbols, &[tag][..]),
    ] {
        let Return(array) = ready(own_properties(
            &Local,
            &mut r.budget,
            &mut r.heap,
            target,
            selection,
        ))
        .unwrap() else {
            panic!()
        };
        assert_eq!(r.items(array), expected);
    }
    let slots = r.heap.slot_count().unwrap();
    for selection in [
        Properties::Keys,
        Properties::Descriptors,
        Properties::Entries,
        Properties::Values,
    ] {
        assert_eq!(
            ready(own_properties(
                &Local,
                &mut r.budget,
                &mut r.heap,
                target,
                selection
            ))
            .unwrap(),
            BuiltinStep::Error(ErrorKind::Reference)
        );
        assert_eq!(r.heap.slot_count().unwrap(), slots);
    }
}

/// String wrappers enumerate individual UTF-16 units, including lone
/// surrogates. Their non-enumerable length only appears among all names.
#[test]
fn primitive_enumeration() {
    let mut realm = Realm::new();
    let units = [0xd800, 0xd83d, 0xde00];
    ready(
        realm
            .heap
            .reserve(&Local, &mut realm.budget, 1, units.len()),
    )
    .unwrap();
    let text = Value::String(
        realm
            .heap
            .intern(&Local, &mut realm.budget, &units)
            .unwrap(),
    );
    assert_eq!(
        realm.list(ObjectMethod::GetOwnPropertyNames, text),
        ["0", "1", "2", "length"].map(|name| realm.text(name))
    );
    let mut values = realm.list(ObjectMethod::Values, text);
    assert_eq!(values.len(), units.len());
    for (&value, unit) in values.iter().zip(units) {
        let Value::String(id) = value else { panic!() };
        assert_eq!(realm.heap.string(id).unwrap(), [unit]);
    }
    let Return(boxed) = realm.call(ObjectMethod::Constructor, Value::Undefined, &[text]) else {
        panic!("missing string wrapper")
    };
    let write = realm.text("write");
    let setter = Value::Object(realm.heap.intrinsic(Intrinsic::Object).unwrap());
    assert_eq!(
        realm.call(ObjectMethod::DefineSetter, boxed, &[write, setter]),
        Return(Value::Undefined)
    );
    assert_eq!(
        realm.list(ObjectMethod::GetOwnPropertyNames, boxed),
        ["0", "1", "2", "length", "write"].map(|name| realm.text(name))
    );
    values.push(Value::Undefined);
    assert_eq!(realm.list(ObjectMethod::Values, boxed), values);
    assert!(
        realm
            .list(ObjectMethod::Keys, Value::Number(1.0))
            .is_empty()
    );
    assert_eq!(
        realm.call(ObjectMethod::Keys, Value::Undefined, &[Value::Null]),
        TYPE_ERROR
    );
}

/// Descriptor listing uses own data properties for __proto__ and preserves
/// callable getters without invoking them. An unsupported call rolls back.
#[test]
fn enumerate_accessor() {
    let mut realm = Realm::new();
    let object = realm.object(Value::Null);
    realm.put(object, "first", Value::Null);
    let target = Value::Object(object);
    let getter = Value::Object(realm.heap.intrinsic(Intrinsic::Object).unwrap());
    let name = realm.text("__proto__");
    assert_eq!(
        realm.call(ObjectMethod::DefineGetter, target, &[name, getter]),
        Return(Value::Undefined)
    );
    assert_eq!(
        realm.list(ObjectMethod::Keys, target),
        [realm.text("first"), name]
    );
    let Return(Value::Object(descriptors)) = realm.call(
        ObjectMethod::GetOwnPropertyDescriptors,
        Value::Null,
        &[target],
    ) else {
        panic!()
    };
    assert_eq!(
        realm.heap.prototype(descriptors).unwrap(),
        Some(realm.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap())
    );
    let Value::String(key) = name else { panic!() };
    let Value::Object(descriptor) = realm.read(descriptors, PropertyKey::String(key)) else {
        panic!()
    };
    let Value::String(get) = realm.text("get") else {
        panic!()
    };
    assert_eq!(realm.read(descriptor, PropertyKey::String(get)), getter);

    let marker = realm.object(Value::Null);
    assert!(matches!(
        ready(own_properties(
            &Local,
            &mut realm.budget,
            &mut realm.heap,
            target,
            Properties::Entries
        )),
        Err(Fault::Unsupported)
    ));
    assert_eq!(
        realm.object(Value::Null).index(),
        marker.index().checked_add(1).unwrap()
    );
}

/// Entries and values use the initial key list, then check each property's
/// current descriptor. Getters receive the source and propagate exact throws.
#[test]
fn enumerable_getters() {
    let mut realm = Realm::new();
    let source = realm.object(Value::Null);
    let getter = realm.heap.intrinsic(Intrinsic::Object).unwrap();
    let first = realm.text("first");
    let receiver = Value::Object(source);
    assert_eq!(
        realm.call(
            ObjectMethod::DefineGetter,
            receiver,
            &[first, Value::Object(getter)]
        ),
        Return(Value::Undefined)
    );
    realm.put(source, "delete", Value::Null);
    let hidden = realm.key("hidden");
    let descriptor = Descriptor {
        enumerable: false,
        ..Descriptor::data(Value::Null)
    };
    ready(realm.heap.reserve(&Local, &mut realm.budget, 1, 0)).unwrap();
    assert!(
        realm
            .heap
            .define(&Local, &mut realm.budget, source, hidden, descriptor.into())
            .unwrap()
    );
    let args = [receiver];
    let call = Call {
        receiver: Value::Null,
        new_target: None,
        args: &args,
    };
    let CallStep::Call {
        callee,
        receiver: this,
        args: Arguments::None,
        resume,
    } = realm.begin(ObjectMethod::Values, call)
    else {
        panic!()
    };
    assert_eq!(callee, getter);
    assert_eq!(this, receiver);
    let CallStep::Complete(outcome) = realm.resume(resume, call, Err(receiver)) else {
        panic!()
    };
    assert_eq!(outcome, BuiltinStep::Throw(receiver));
    assert!(!realm.heap.has_work());
    let CallStep::Call { resume, .. } = realm.begin(ObjectMethod::Entries, call) else {
        panic!()
    };
    realm.put(source, "hidden", Value::Boolean(true));
    let deleted = realm.key("delete");
    assert!(
        realm
            .heap
            .delete(&Local, &mut realm.budget, source, deleted)
            .unwrap()
    );
    realm.put(source, "new", Value::Null);
    let CallStep::Complete(Return(array)) = realm.resume(resume, call, Ok(Value::Number(4.0)))
    else {
        panic!()
    };
    assert!(!realm.heap.has_work());
    let pairs = realm.items(array);
    let [one, two] = pairs.as_slice() else {
        panic!()
    };
    assert_eq!(realm.items(*one), [first, Value::Number(4.0)]);
    assert_eq!(
        realm.items(*two),
        [realm.text("hidden"), Value::Boolean(true)]
    );
    assert!(matches!(
        ready(jillclimb_object_builtin::call(
            &Local,
            &mut realm.budget,
            &mut realm.heap,
            ObjectMethod::Entries,
            call
        )),
        Err(Fault::Unsupported)
    ));
    assert!(!realm.heap.has_work());
}

/// A getter cannot redirect the last source, truncate a longer list, or
/// add new work. A rejected reply must relinquish only its own key list.
#[test]
fn assign_keeps_later_sources() {
    let mut realm = Realm::new();
    let first = realm.object(Value::Null);
    let last = realm.object(Value::Null);
    let other = realm.object(Value::Null);
    realm.put(last, "expected", Value::Boolean(true));
    realm.put(other, "unexpected", Value::Boolean(true));
    let getter = Value::Object(realm.heap.intrinsic(Intrinsic::Object).unwrap());
    let name = realm.text("first");
    assert_eq!(
        realm.call(
            ObjectMethod::DefineGetter,
            Value::Object(first),
            &[name, getter]
        ),
        Return(Value::Undefined)
    );
    for (length, reply_len) in [(3, 3), (2, 3), (4, 3), (4, 5)] {
        let target = realm.object(Value::Null);
        let target_value = Value::Object(target);
        let original = [
            target_value,
            Value::Object(first),
            Value::Object(last),
            Value::Null,
        ];
        let replacement = [
            target_value,
            Value::Object(first),
            Value::Object(other),
            Value::Null,
            Value::Null,
        ];
        let call = Call {
            receiver: Value::Undefined,
            new_target: None,
            args: &original[..length],
        };
        let CallStep::Call { resume, .. } = realm.begin(ObjectMethod::Assign, call) else {
            panic!()
        };
        let reply = Call {
            args: &replacement[..reply_len],
            ..call
        };
        if length == 4 {
            realm.reject_reply(resume, reply, Value::Boolean(true));
            assert!(realm.descriptor(target, "first").is_none());
        } else {
            let step = realm.resume(resume, reply, Ok(Value::Boolean(true)));
            assert!(matches!(step, CallStep::Complete(Return(value)) if value == target_value));
            assert_eq!(realm.descriptor(target, "expected").is_some(), length == 3);
        }
        assert!(realm.descriptor(target, "unexpected").is_none());
        assert!(!realm.heap.has_work());
    }
}

/// Assign collects later keys only after previous getters have finished.
/// A getter throw stops the remaining copies without undoing earlier writes.
#[test]
fn assign_sources() {
    let mut realm = Realm::new();
    let first = realm.object(Value::Null);
    let second = realm.object(Value::Null);
    let target = realm.object(Value::Null);
    realm.put(first, "earlier", Value::Boolean(true));
    realm.put(second, "later", Value::Number(9.0));
    let getter = Value::Object(realm.heap.intrinsic(Intrinsic::Object).unwrap());
    let name = realm.text("x");
    assert_eq!(
        realm.call(
            ObjectMethod::DefineGetter,
            Value::Object(first),
            &[name, getter]
        ),
        Return(Value::Undefined)
    );
    let args = [
        Value::Object(target),
        Value::Object(first),
        Value::Null,
        Value::Undefined,
        Value::Object(second),
    ];
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &args,
    };
    let CallStep::Call { resume, .. } = realm.begin(ObjectMethod::Assign, call) else {
        panic!()
    };
    let CallStep::Complete(step) = realm.resume(resume, call, Err(Value::Object(first))) else {
        panic!()
    };
    assert_eq!(step, BuiltinStep::Throw(Value::Object(first)));
    assert!(!realm.heap.has_work());
    assert!(realm.descriptor(target, "earlier").is_some());
    assert!(realm.descriptor(target, "later").is_none());
    let CallStep::Call { resume, .. } = realm.begin(ObjectMethod::Assign, call) else {
        panic!()
    };
    realm.put(second, "x", Value::Boolean(false));
    let CallStep::Complete(step) = realm.resume(resume, call, Ok(Value::Number(5.0))) else {
        panic!()
    };
    assert_eq!(step, Return(Value::Object(target)));
    assert!(!realm.heap.has_work());
    let key = realm.key("x");
    assert_eq!(realm.read(target, key), Value::Boolean(false));
    assert!(realm.descriptor(target, "later").is_some());
    assert_eq!(
        realm.call(ObjectMethod::Assign, Value::Undefined, &[]),
        TYPE_ERROR
    );
    let Return(Value::Object(boxed)) = realm.call(
        ObjectMethod::Assign,
        Value::Undefined,
        &[
            Value::Number(42.0),
            Value::Object(second),
            Value::Object(target),
        ],
    ) else {
        panic!()
    };
    assert!(matches!(
        realm.heap.kind(boxed).unwrap(),
        ObjectKind::Number(42.0)
    ));
    assert_eq!(realm.read(boxed, key), Value::Boolean(false));
    assert!(matches!(
        ready(jillclimb_object_builtin::call(
            &Local,
            &mut realm.budget,
            &mut realm.heap,
            ObjectMethod::Assign,
            call
        )),
        Err(Fault::Unsupported)
    ));
    assert!(!realm.heap.has_work());
}

/// Iterable calls reject a missing callback before accessing an iterator.
/// Iterator errors cross the Object family unchanged.
#[test]
fn iterable_dispatch() {
    let mut realm = Realm::new();
    let iterable = realm.object(Value::Null);
    let key = Value::Symbol(realm.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    let getter = realm.heap.intrinsic(Intrinsic::Object).unwrap();
    let target = Value::Object(iterable);
    assert_eq!(
        realm.call(
            ObjectMethod::DefineGetter,
            target,
            &[key, Value::Object(getter)]
        ),
        Return(Value::Undefined)
    );
    assert_eq!(
        realm.call(ObjectMethod::GroupBy, Value::Null, &[target]),
        TYPE_ERROR
    );
    let args = [target, Value::Object(getter)];
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &args,
    };
    for method in [ObjectMethod::FromEntries, ObjectMethod::GroupBy] {
        let CallStep::Call {
            callee,
            receiver,
            resume,
            ..
        } = realm.begin(method, call)
        else {
            panic!()
        };
        assert_eq!(callee, getter);
        assert_eq!(receiver, target);
        let CallStep::Complete(step) = realm.resume(resume, call, Err(target)) else {
            panic!()
        };
        assert_eq!(step, BuiltinStep::Throw(target));
    }
}

/// Nonzero `BigInt` property keys request the retained intrinsic even when
/// the prototype's current `toString` property has been replaced.
#[test]
fn bigint_property() {
    let mut realm = Realm::new();
    let prototype = realm.heap.intrinsic(Intrinsic::BigIntPrototype).unwrap();
    realm.put(prototype, "toString", Value::Null);
    let object = realm.object(Value::Null);
    realm.put(object, "-123", Value::Undefined);
    let text = realm.text("-123");
    let key = Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(1));
    let args = [Value::Object(object), key];
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &args,
    };
    let CallStep::Call {
        callee,
        receiver,
        resume,
        ..
    } = realm.begin(ObjectMethod::HasOwn, call)
    else {
        panic!()
    };
    assert_eq!(
        callee,
        realm.heap.intrinsic(Intrinsic::BigIntToString).unwrap()
    );
    assert_eq!(receiver, key);
    let CallStep::Complete(step) = realm.resume(resume, call, Ok(text)) else {
        panic!()
    };
    assert_eq!(step, Return(Value::Boolean(true)));
}

/// The @@toStringTag getter receives a boxed object. A non-string result
/// uses the original built-in tag and an abrupt completion propagates.
#[test]
fn tag_getter() {
    let mut realm = Realm::new();
    let getter = realm.heap.intrinsic(Intrinsic::Object).unwrap();
    let proto = Value::Object(realm.heap.intrinsic(Intrinsic::BooleanPrototype).unwrap());
    let key = Value::Symbol(realm.heap.well_known(WellKnownSymbol::ToStringTag).unwrap());
    assert_eq!(
        realm.call(
            ObjectMethod::DefineGetter,
            proto,
            &[key, Value::Object(getter)]
        ),
        Return(Value::Undefined)
    );
    let call = Call {
        receiver: Value::Boolean(true),
        new_target: None,
        args: &[],
    };
    let custom_tag = realm.text("Customer");
    for (result, expected) in [
        (Ok(custom_tag), Return(realm.text("[object Customer]"))),
        (Ok(Value::Null), Return(realm.text("[object Boolean]"))),
        (Err(Value::Null), BuiltinStep::Throw(Value::Null)),
    ] {
        let CallStep::Call {
            callee,
            receiver: Value::Object(id),
            args: Arguments::None,
            resume,
        } = realm.begin(ObjectMethod::ToString, call)
        else {
            panic!()
        };
        assert_eq!(callee, getter);
        assert_eq!(realm.heap.kind(id).unwrap(), ObjectKind::Boolean(true));
        let CallStep::Complete(step) = realm.resume(resume, call, result) else {
            panic!()
        };
        assert_eq!(step, expected);
    }
}

/// Both the toString getter and the method it returns receive the original
/// primitive. The method receives no arguments and its result is uncoerced.
#[test]
fn locale_invoke() {
    let mut realm = Realm::new();
    let getter = realm.heap.intrinsic(Intrinsic::Number).unwrap();
    let method = realm.heap.intrinsic(Intrinsic::Object).unwrap();
    let proto = Value::Object(realm.heap.intrinsic(Intrinsic::NumberPrototype).unwrap());
    let key = realm.text("toString");
    assert_eq!(
        realm.call(
            ObjectMethod::DefineGetter,
            proto,
            &[key, Value::Object(getter)]
        ),
        Return(Value::Undefined)
    );
    let call = Call {
        receiver: Value::Number(7.0),
        new_target: None,
        args: &[Value::Null],
    };
    let CallStep::Call {
        callee,
        receiver,
        args: Arguments::None,
        resume,
    } = realm.begin(ObjectMethod::ToLocaleString, call)
    else {
        panic!()
    };
    assert_eq!(callee, getter);
    assert_eq!(receiver, call.receiver);
    let CallStep::Complete(step) = realm.resume(resume, call, Ok(Value::Null)) else {
        panic!()
    };
    assert_eq!(step, TYPE_ERROR);
    let CallStep::Call {
        callee,
        receiver,
        args: Arguments::None,
        resume,
    } = realm.resume(resume, call, Ok(Value::Object(method)))
    else {
        panic!()
    };
    assert_eq!(callee, method);
    assert_eq!(receiver, call.receiver);
    let CallStep::Complete(step) = realm.resume(resume, call, Ok(proto)) else {
        panic!()
    };
    assert_eq!(step, Return(proto));
}

/// Descriptor conversion is atomic. Failure to apply a later descriptor
/// leaves earlier writes intact, and symbols are ordinary definition keys.
#[test]
fn multiple_definitions() {
    let mut realm = Realm::new();
    let target = realm.object(Value::Null);
    let attrs = realm.object(Value::Null);
    let list = realm.object(Value::Null);
    realm.put(attrs, "value", Value::Number(3.0));
    realm.put(list, "first", Value::Object(attrs));
    realm.put(list, "second", Value::Null);
    let args = [Value::Object(target), Value::Object(list)];
    assert_eq!(
        realm.call(ObjectMethod::DefineProperties, Value::Null, &args),
        TYPE_ERROR
    );
    assert!(realm.descriptor(target, "first").is_none());
    assert!(!realm.heap.has_work());

    let symbol = PropertyKey::Symbol(realm.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    assert!(
        realm
            .heap
            .define(
                &Local,
                &mut realm.budget,
                list,
                symbol,
                Descriptor::data(Value::Object(attrs)).into()
            )
            .unwrap()
    );
    realm.put(list, "second", Value::Object(attrs));
    let key = realm.key("second");
    assert!(
        realm
            .heap
            .define(
                &Local,
                &mut realm.budget,
                target,
                key,
                jillclimb_property::Partial::value(Value::Null)
            )
            .unwrap()
    );
    assert_eq!(
        realm.call(ObjectMethod::DefineProperties, Value::Null, &args),
        TYPE_ERROR
    );
    let first = realm.descriptor(target, "first").unwrap();
    assert!(!first.configurable && !first.enumerable);
    assert!(matches!(
        first.kind,
        Kind::Data {
            value: Value::Number(3.0),
            writable: false
        }
    ));
    assert!(
        realm
            .heap
            .own(&Local, &mut realm.budget, target, symbol)
            .unwrap()
            .is_none()
    );
    assert!(!realm.heap.has_work());

    let Return(Value::Object(id)) = realm.call(ObjectMethod::Create, Value::Null, &args) else {
        panic!()
    };
    assert_eq!(realm.heap.prototype(id).unwrap(), Some(target));
    assert!(
        realm
            .heap
            .own(&Local, &mut realm.budget, id, symbol)
            .unwrap()
            .is_some()
    );
    assert!(!realm.heap.has_work());
}

/// Getters observe the unmodified target. Replacing an earlier descriptor,
/// deleting a later key and adding a new name cannot change the saved list.
#[test]
fn staged_getters() {
    let mut realm = Realm::new();
    let target = realm.object(Value::Null);
    let attrs = realm.object(Value::Null);
    let later = realm.object(Value::Null);
    let list = realm.object(Value::Null);
    realm.put(attrs, "value", Value::Number(1.0));
    realm.put(list, "first", Value::Object(attrs));
    let getter = realm.heap.intrinsic(Intrinsic::Object).unwrap();
    for (obj, name) in [(list, "second"), (later, "value")] {
        let name = realm.text(name);
        assert_eq!(
            realm.call(
                ObjectMethod::DefineGetter,
                Value::Object(obj),
                &[name, Value::Object(getter)]
            ),
            Return(Value::Undefined)
        );
    }
    realm.put(list, "third", Value::Null);
    let args = [Value::Object(target), Value::Object(list)];
    let call = Call {
        receiver: Value::Null,
        new_target: None,
        args: &args,
    };
    let CallStep::Call {
        receiver: Value::Object(id),
        resume,
        ..
    } = realm.begin(ObjectMethod::DefineProperties, call)
    else {
        panic!()
    };
    assert_eq!(id, list);
    assert!(realm.descriptor(target, "first").is_none());
    let CallStep::Complete(step) = realm.resume(resume, call, Err(Value::Null)) else {
        panic!()
    };
    assert_eq!(step, BuiltinStep::Throw(Value::Null));
    assert!(!realm.heap.has_work());
    let CallStep::Call { resume, .. } = realm.begin(ObjectMethod::DefineProperties, call) else {
        panic!()
    };
    realm.put(attrs, "value", Value::Number(4.0));
    realm.put(list, "extra", Value::Null);
    let key = realm.key("third");
    assert!(
        realm
            .heap
            .delete(&Local, &mut realm.budget, list, key)
            .unwrap()
    );
    let delivered = resume;
    let CallStep::Call {
        receiver: Value::Object(id),
        resume,
        ..
    } = realm.resume(resume, call, Ok(Value::Object(later)))
    else {
        panic!()
    };
    assert_eq!(id, later);
    assert!(realm.descriptor(target, "first").is_none());
    // The property and its value getter have the same key. A stale
    // property reply must not commit a substitute descriptor.
    let fuel = realm.budget.used(Resource::Fuel);
    let stale = ready(jillclimb_object_builtin::resume(
        &Local,
        &mut realm.budget,
        &mut realm.heap,
        delivered,
        call.args,
        Ok(Value::Object(attrs)),
    ));
    assert!(matches!(stale, Err(Fault::InvalidState)));
    assert_eq!(realm.budget.used(Resource::Fuel), fuel);
    assert!(realm.descriptor(target, "second").is_none());
    let CallStep::Complete(step) = realm.resume(resume, call, Ok(Value::Number(2.0))) else {
        panic!()
    };
    assert_eq!(step, Return(Value::Object(target)));
    for (name, expected) in [("first", 1.0), ("second", 2.0)] {
        let Kind::Data { value, .. } = realm.descriptor(target, name).unwrap().kind else {
            panic!()
        };
        assert_eq!(value, Value::Number(expected));
    }
    assert!(realm.descriptor(target, "extra").is_none());
    assert!(realm.descriptor(target, "third").is_none());
    assert!(!realm.heap.has_work());
}

/// Prototype queries coerce the key before checking the receiver. Static
/// methods reject nullish targets first, and preserve symbols from hooks.
#[test]
fn property_coercion_order() {
    let mut realm = Realm::new();
    let key = realm.object(Value::Null);
    let getter = realm.heap.intrinsic(Intrinsic::Object).unwrap();
    realm.put(key, "toString", Value::Object(getter));
    let args = [Value::Object(key)];
    let call = Call {
        receiver: Value::Null,
        new_target: None,
        args: &args,
    };
    for method in [
        ObjectMethod::HasOwnProperty,
        ObjectMethod::PropertyIsEnumerable,
    ] {
        let CallStep::Call {
            callee,
            receiver,
            resume,
            ..
        } = realm.begin(method, call)
        else {
            panic!()
        };
        assert_eq!(callee, getter);
        assert_eq!(receiver, Value::Object(key));
        let CallStep::Complete(step) = realm.resume(resume, call, Err(Value::Number(3.0))) else {
            panic!()
        };
        assert_eq!(step, BuiltinStep::Throw(Value::Number(3.0)));
    }
    assert_eq!(
        realm.call(
            ObjectMethod::HasOwn,
            Value::Null,
            &[Value::Null, Value::Object(key)]
        ),
        TYPE_ERROR
    );
    let attrs = realm.object(Value::Null);
    let value_key = realm.text("value");
    realm.call(
        ObjectMethod::DefineGetter,
        Value::Object(attrs),
        &[value_key, Value::Object(getter)],
    );
    let target = Value::Object(realm.object(Value::Null));
    let symbol = Value::Symbol(realm.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    let args = [target, Value::Object(key), Value::Object(attrs)];
    let call = Call {
        args: &args,
        ..call
    };
    let CallStep::Call { resume, .. } = realm.begin(ObjectMethod::DefineProperty, call) else {
        panic!()
    };
    let CallStep::Call {
        receiver, resume, ..
    } = realm.resume(resume, call, Ok(symbol))
    else {
        panic!()
    };
    assert_eq!(receiver, Value::Object(attrs));
    let CallStep::Complete(step) = realm.resume(resume, call, Ok(Value::Null)) else {
        panic!()
    };
    assert_eq!(step, Return(target));
    assert_eq!(
        realm.list(ObjectMethod::GetOwnPropertySymbols, target),
        [symbol]
    );
}

/// A distinct new target's prototype getter runs with the constructor
/// receiver and a primitive result falls back to the realm's original.
#[test]
fn constructor_getter() {
    let mut realm = Realm::new();
    let name = realm.text("prototype");
    let getter = realm.heap.intrinsic(Intrinsic::Object).unwrap();
    let parent = realm.object(Value::Null);
    assert_eq!(
        realm.call(
            ObjectMethod::DefineGetter,
            Value::Object(parent),
            &[name, Value::Object(getter)]
        ),
        Return(Value::Undefined)
    );
    let target = realm
        .heap
        .create_object(
            &Local,
            &mut realm.budget,
            ObjectKind::Builtin(jillclimb_intrinsic::Builtin::Object(
                ObjectMethod::Constructor,
            )),
            Some(parent),
        )
        .unwrap();
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(target),
        args: &[Value::Number(42.0)],
    };
    for value in [Value::Null, Value::Object(parent)] {
        let CallStep::Call {
            callee,
            receiver,
            resume,
            ..
        } = realm.begin(ObjectMethod::Constructor, call)
        else {
            panic!()
        };
        assert_eq!(callee, getter);
        assert_eq!(receiver, Value::Object(target));
        let CallStep::Complete(Return(Value::Object(object))) =
            realm.resume(resume, call, Ok(value))
        else {
            panic!()
        };
        assert_eq!(realm.heap.kind(object).unwrap(), ObjectKind::Ordinary);
        let expected = if let Value::Object(id) = value {
            id
        } else {
            realm.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap()
        };
        assert_eq!(realm.heap.prototype(object).unwrap(), Some(expected));
    }
}

/// A nested self-assignment runs inside a values getter. Its failed write
/// leaves the outer list active and the earlier observed values unchanged.
#[test]
fn nested_lists() {
    let mut r = Realm::new();
    let target = r.object(Value::Null);
    let value = Value::Object(target);
    let getter = Value::Object(r.heap.intrinsic(Intrinsic::Object).unwrap());
    let key = r.text("z");
    r.put(target, "2", Value::Number(7.0));
    assert_eq!(
        r.call(ObjectMethod::DefineGetter, value, &[key, getter]),
        Return(Value::Undefined)
    );
    let sym = Value::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    assert_eq!(
        r.call(ObjectMethod::DefineGetter, value, &[sym, getter]),
        Return(Value::Undefined)
    );
    let outer = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[value],
    };
    let CallStep::Call { resume: a, .. } = r.begin(ObjectMethod::Values, outer) else {
        panic!()
    };
    let inner = Call {
        args: &[value, value],
        ..outer
    };
    let CallStep::Call { resume: b, .. } = r.begin(ObjectMethod::Assign, inner) else {
        panic!()
    };
    assert!(matches!(
        r.resume(b, inner, Ok(Value::Null)),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    assert!(r.heap.has_work());
    r.put(target, "2", Value::Number(9.0));
    let CallStep::Complete(Return(output)) = r.resume(a, outer, Ok(value)) else {
        panic!()
    };
    assert_eq!(r.items(output), [Value::Number(7.0), value]);
    assert!(!r.heap.has_work());
}

/// Name and symbol enumeration preserve proxy order even for absent
/// properties. Neither operation asks for a descriptor or a value.
#[test]
fn proxy_names() {
    let mut r = Realm::new();
    let proxy = r.proxy();
    let symbol = Value::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let a = r.text("2");
    let b = r.text("1");
    let list = r.array(&[a, symbol, b]);
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[proxy],
    };
    for (method, expected) in [
        (ObjectMethod::GetOwnPropertyNames, &[a, b][..]),
        (ObjectMethod::GetOwnPropertySymbols, &[symbol][..]),
    ] {
        let step = r.begin(method, call);
        let next = r.request(step, Intrinsic::ReflectOwnKeys, &[proxy]);
        let CallStep::Complete(Return(array)) = r.resume(next, call, Ok(list)) else {
            panic!()
        };
        assert_eq!(r.items(array), expected);
        assert!(!r.heap.has_work());
    }
}

/// A proxy can report a data descriptor and return a different value.
/// Only enumerable string properties receive a separate Get request.
#[test]
fn proxy_enumeration() {
    let mut r = Realm::new();
    let proxy = r.proxy();
    let symbol = Value::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let a = r.text("a");
    let b = r.text("b");
    let c = r.text("c");
    let list = r.array(&[a, symbol, b, c]);
    let hidden = r.attrs(false);
    let visible = r.attrs(true);
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[proxy],
    };
    let step = r.begin(ObjectMethod::Entries, call);
    let next = r.request(step, Intrinsic::ReflectOwnKeys, &[proxy]);
    let mut step = r.resume(next, call, Ok(list));
    for (key, desc) in [(a, hidden), (b, Value::Undefined), (c, visible)] {
        let next = r.attributes(step, proxy, key);
        step = r.resume(next, call, Ok(desc));
    }
    let next = r.request(step, Intrinsic::ReflectGet, &[proxy, c]);
    let CallStep::Complete(Return(array)) = r.resume(next, call, Ok(proxy)) else {
        panic!()
    };
    let entries = r.items(array);
    assert_eq!(entries.len(), 1);
    assert_eq!(r.items(entries[0]), [c, proxy]);
    assert!(!r.heap.has_work());
}

/// Bulk descriptors process symbols and skip deleted properties.
/// A trap exception releases the entire unfinished descriptor list.
#[test]
fn proxy_descriptors() {
    let mut r = Realm::new();
    let proxy = r.proxy();
    let symbol = r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap();
    let gone = r.text("gone");
    let list = r.array(&[Value::Symbol(symbol), gone]);
    let desc = r.attrs(false);
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[proxy],
    };
    for result in [Ok(Value::Undefined), Err(proxy)] {
        let step = r.begin(ObjectMethod::GetOwnPropertyDescriptors, call);
        let next = r.request(step, Intrinsic::ReflectOwnKeys, &[proxy]);
        let step = r.resume(next, call, Ok(list));
        let next = r.request(
            step,
            Intrinsic::ReflectGetOwnPropertyDescriptor,
            &[proxy, Value::Symbol(symbol)],
        );
        let step = r.resume(next, call, Ok(desc));
        let next = r.request(
            step,
            Intrinsic::ReflectGetOwnPropertyDescriptor,
            &[proxy, gone],
        );
        let CallStep::Complete(outcome) = r.resume(next, call, result) else {
            panic!()
        };
        if result.is_err() {
            assert_eq!(outcome, BuiltinStep::Throw(proxy));
        } else {
            let Return(Value::Object(output)) = outcome else {
                panic!()
            };
            assert!(r.descriptor(output, "gone").is_none());
            let Value::Object(copy) = r.read(output, PropertyKey::Symbol(symbol)) else {
                panic!()
            };
            let key = r.key("enumerable");
            assert_eq!(r.read(copy, key), Value::Boolean(false));
        }
        assert!(!r.heap.has_work());
    }
}

/// Repeated prototype visits must consult the proxy again. Even a
/// cyclic report can become a match or a throw on the second visit.
#[test]
fn proxy_prototype_chain() {
    let mut r = Realm::new();
    let proxy = r.proxy();
    let child = Value::Object(r.object(proxy));
    let wanted = Value::Object(r.object(Value::Null));
    let call = Call {
        receiver: wanted,
        new_target: None,
        args: &[child],
    };
    for result in [Ok(wanted), Err(child)] {
        let step = r.begin(ObjectMethod::IsPrototypeOf, call);
        let next = r.request(step, Intrinsic::ReflectGetPrototypeOf, &[proxy]);
        let step = r.resume(next, call, Ok(child));
        let next = r.request(step, Intrinsic::ReflectGetPrototypeOf, &[proxy]);
        let CallStep::Complete(outcome) = r.resume(next, call, result) else {
            panic!()
        };
        assert_eq!(
            outcome,
            if result.is_ok() {
                Return(Value::Boolean(true))
            } else {
                BuiltinStep::Throw(child)
            }
        );
    }
    assert_eq!(r.call(ObjectMethod::ValueOf, proxy, &[]), Return(proxy));
}

/// Only null ends a prototype walk. A malformed internal Reflect reply
/// must not be mistaken for absence or wrapped as a primitive object.
#[test]
fn prototype_reply_shapes() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::with_policy(&policy);
        let proxy = r.proxy();
        let key = r.text("missing");
        for (method, arg, expected) in [
            (ObjectMethod::GetPrototypeOf, proxy, Value::Null),
            (ObjectMethod::IsPrototypeOf, proxy, Value::Boolean(false)),
            (ObjectMethod::LookupGetter, key, Value::Undefined),
        ] {
            let call = Call {
                receiver: proxy,
                new_target: None,
                args: &[arg],
            };
            for reply in [Value::Undefined, Value::Null] {
                let mut step = r.begin(method, call);
                if method == ObjectMethod::LookupGetter {
                    let next = r.attributes(step, proxy, key);
                    step = r.resume(next, call, Ok(Value::Undefined));
                }
                let next = r.request(step, Intrinsic::ReflectGetPrototypeOf, &[proxy]);
                if reply == Value::Null {
                    assert!(
                        matches!(r.resume(next, call, Ok(reply)), CallStep::Complete(Return(v)) if v == expected)
                    );
                } else {
                    r.reject_reply(next, call, reply);
                }
            }
        }
    }
}

/// The original Reflect methods return boolean statuses. A truthy
/// non-boolean cannot authorize a mutation or advance a seal operation.
#[test]
fn mutation_reply_shapes() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::with_policy(&policy);
        let proxy = r.proxy();
        let key = r.text("field");
        let define = [proxy, key, r.attrs(true)];
        let set = [proxy, Value::Null];
        let call = Call {
            receiver: Value::Undefined,
            new_target: None,
            args: &[proxy],
        };
        for (method, trap, args) in [
            (
                ObjectMethod::SetPrototypeOf,
                Intrinsic::ReflectSetPrototypeOf,
                &set[..],
            ),
            (
                ObjectMethod::DefineProperty,
                Intrinsic::ReflectDefineProperty,
                &define[..],
            ),
            (
                ObjectMethod::Seal,
                Intrinsic::ReflectPreventExtensions,
                call.args,
            ),
        ] {
            let call = Call { args, ..call };
            let step = r.begin(method, call);
            let next = r.request(step, trap, args);
            r.reject_reply(next, call, Value::Number(1.0));
        }
        let keys = r.array(&[key]);
        let step = r.begin(ObjectMethod::Seal, call);
        let prevent = r.request(step, Intrinsic::ReflectPreventExtensions, &[proxy]);
        let step = r.resume(prevent, call, Ok(Value::Boolean(true)));
        let own = r.request(step, Intrinsic::ReflectOwnKeys, &[proxy]);
        let step = r.resume(own, call, Ok(keys));
        let (next, _) = r.definition(step, proxy, key);
        r.reject_reply(next, call, Value::Number(1.0));
        assert!(!r.heap.has_work());
    }
}

/// A static Object method rejects construction before requesting proxy
/// effects. An ordinary call without a guest dispatcher declines the trap.
#[test]
fn seal_needs_dispatch_only_when_called() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::with_policy(&policy);
        let target = r.proxy();
        let slots = r.heap.slot_count().unwrap();
        let call = Call {
            receiver: Value::Undefined,
            new_target: Some(r.heap.intrinsic(Intrinsic::Object).unwrap()),
            args: &[target],
        };
        assert!(matches!(
            r.begin(ObjectMethod::Seal, call),
            CallStep::Complete(TYPE_ERROR)
        ));
        let call = Call {
            new_target: None,
            ..call
        };
        let result = ready(jillclimb_object_builtin::call(
            &Local,
            &mut r.budget,
            &mut r.heap,
            ObjectMethod::Seal,
            call,
        ));
        assert_eq!(result, Err(Fault::Unsupported));
        assert!(!r.heap.has_work());
        assert_eq!(r.heap.slot_count().unwrap(), slots);
    }
}

/// A namespace cannot acquire a new property. A malformed reply releases
/// only the inner descriptor list. The outer rejection remains a guest error.
#[test]
fn nested_namespace_definitions() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::with_policy(&policy);
        let id = ready(r.heap.create_namespace(&Local, &mut r.budget, 0)).unwrap();
        let target = Value::Object(id);
        let key = r.text("missing");
        let attrs = r.attrs(true);
        let source = r.object(Value::Null);
        r.put(source, "missing", attrs);
        let method = ObjectMethod::DefineProperties;
        let call = Call {
            receiver: Value::Undefined,
            new_target: None,
            args: &[target, Value::Object(source)],
        };
        assert_eq!(
            ready(jillclimb_object_builtin::call(
                &Local,
                &mut r.budget,
                &mut r.heap,
                method,
                call
            )),
            Err(Fault::Unsupported)
        );
        assert!(!r.heap.has_work());
        let step = r.begin(method, call);
        let (outer, _) = r.definition(step, target, key);
        let step = r.begin(method, call);
        let (inner, _) = r.definition(step, target, key);
        r.reject_reply(inner, call, Value::Number(1.0));
        assert!(r.heap.has_work());
        assert!(matches!(
            r.resume(outer, call, Ok(Value::Boolean(false))),
            CallStep::Complete(TYPE_ERROR)
        ));
        assert!(!r.heap.has_work());
        assert!(r.descriptor(id, "missing").is_none());
    }
}

/// Static and legacy prototype setters reject the same failed trap
/// but only the static one returns the object after success.
#[test]
fn proxy_prototype_setters() {
    let mut r = Realm::new();
    let proxy = r.proxy();
    // A successful setter must not return a nonexistent slot in a peer.
    let mut peer = Realm::new();
    assert!(peer.heap.check_value(proxy).is_err());
    let args = [proxy, Value::Null];
    for (method, arguments, success) in [
        (ObjectMethod::SetPrototypeOf, &args[..], proxy),
        (ObjectMethod::ProtoSet, &args[1..], Value::Undefined),
    ] {
        let call = Call {
            receiver: proxy,
            new_target: None,
            args: arguments,
        };
        for applied in [true, false] {
            let step = r.begin(method, call);
            let next = r.request(step, Intrinsic::ReflectSetPrototypeOf, &args);
            let fuel = peer.budget.used(Resource::Fuel);
            peer.reject_reply(next, call, Value::Boolean(applied));
            assert_eq!(peer.budget.used(Resource::Fuel), fuel);
            let CallStep::Complete(outcome) = r.resume(next, call, Ok(Value::Boolean(applied)))
            else {
                panic!()
            };
            if applied {
                assert_eq!(outcome, Return(success));
            } else {
                r.diagnostic(outcome, "object rejected the prototype change");
            }
        }
    }
}

/// Prototype queries retain no unobservable primitive wrapper, even
/// on exhaustion. A primitive receiver still visits intercepted parents.
#[test]
fn primitive_prototype_queries() {
    let mut r = Realm::new();
    let proxy = r.proxy();
    let setup_fuel = r.budget.used(Resource::Fuel);
    let receiver = Value::Number(5.0);
    let number = Value::Object(r.heap.intrinsic(Intrinsic::NumberPrototype).unwrap());
    let slots = r.heap.slot_count().unwrap();
    for method in [ObjectMethod::ProtoGet, ObjectMethod::GetPrototypeOf] {
        assert_eq!(r.call(method, receiver, &[receiver]), Return(number));
    }
    let call = Call {
        receiver,
        new_target: None,
        args: &[proxy],
    };
    let step = r.begin(ObjectMethod::IsPrototypeOf, call);
    let next = r.request(step, Intrinsic::ReflectGetPrototypeOf, &[proxy]);
    assert!(matches!(
        r.resume(next, call, Ok(number)),
        CallStep::Complete(Return(Value::Boolean(false)))
    ));
    assert_eq!(r.heap.slot_count().unwrap(), slots);
    for (fuel, argument) in [(0, proxy), (1, number)] {
        let mut policy = Policy::default();
        policy.set(Resource::Fuel, Limit::Finite(setup_fuel + fuel));
        let mut bounded = Realm::with_policy(&policy);
        assert_eq!(bounded.proxy(), proxy);
        let result = ready(jillclimb_object_builtin::begin(
            &Local,
            &mut bounded.budget,
            &mut bounded.heap,
            ObjectMethod::IsPrototypeOf,
            Call {
                args: &[argument],
                ..call
            },
        ));
        assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
        assert_eq!(bounded.heap.slot_count().unwrap(), slots);
    }
}

/// Seal defines every key without a descriptor read. Freeze skips a
/// missing property and writes the writable flag only for data properties.
#[test]
fn proxy_integrity_changes() {
    let mut r = Realm::new();
    let target = r.proxy();
    let sym = Value::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let data = r.text("data");
    let gone = r.text("gone");
    let keys = r.array(&[gone, data, sym]);
    let desc = r.attrs(false);
    let accessor = r.object(Value::Null);
    r.put(accessor, "configurable", Value::Boolean(true));
    r.put(accessor, "enumerable", Value::Boolean(false));
    r.put(accessor, "get", Value::Undefined);
    r.put(accessor, "set", Value::Undefined);
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[target],
    };
    for method in [ObjectMethod::Seal, ObjectMethod::Freeze] {
        let step = r.begin(method, call);
        let next = r.request(step, Intrinsic::ReflectPreventExtensions, &[target]);
        let step = r.resume(next, call, Ok(Value::Boolean(true)));
        let next = r.request(step, Intrinsic::ReflectOwnKeys, &[target]);
        let mut step = r.resume(next, call, Ok(keys));
        for (key, attrs) in [
            (gone, Value::Undefined),
            (data, desc),
            (sym, Value::Object(accessor)),
        ] {
            if method == ObjectMethod::Freeze {
                let next = r.attributes(step, target, key);
                step = r.resume(next, call, Ok(attrs));
                if key == gone {
                    continue;
                }
            }
            let (next, attrs) = r.definition(step, target, key);
            let flag = r.key("configurable");
            assert_eq!(r.read(attrs, flag), Value::Boolean(false));
            let locked = method == ObjectMethod::Freeze && key == data;
            assert_eq!(
                r.heap.own_key_count(&Local, &mut r.budget, attrs).unwrap(),
                if locked { 2 } else { 1 }
            );
            if locked {
                let flag = r.key("writable");
                assert_eq!(r.read(attrs, flag), Value::Boolean(false));
            }
            step = r.resume(next, call, Ok(Value::Boolean(true)));
        }
        let CallStep::Complete(outcome) = step else {
            panic!()
        };
        assert_eq!(outcome, Return(target));
    }
}

/// A rejected prevention or definition raises `TypeError`. Integrity tests
/// stop at the first disqualifying property, including a writable symbol.
#[test]
fn proxy_integrity_short_circuits() {
    let mut r = Realm::new();
    let target = r.proxy();
    let sym = Value::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let tail = r.text("tail");
    let keys = r.array(&[sym, tail]);
    let desc = r.attrs(false);
    let Value::Object(id) = desc else { panic!() };
    r.put(id, "configurable", Value::Boolean(false));
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[target],
    };
    for method in [
        ObjectMethod::Seal,
        ObjectMethod::Freeze,
        ObjectMethod::PreventExtensions,
    ] {
        let step = r.begin(method, call);
        let next = r.request(step, Intrinsic::ReflectPreventExtensions, &[target]);
        let CallStep::Complete(outcome) = r.resume(next, call, Ok(Value::Boolean(false))) else {
            panic!()
        };
        r.diagnostic(outcome, "could not prevent extensions on this object");
    }
    let step = r.begin(ObjectMethod::Seal, call);
    let next = r.request(step, Intrinsic::ReflectPreventExtensions, &[target]);
    let step = r.resume(next, call, Ok(Value::Boolean(true)));
    let next = r.request(step, Intrinsic::ReflectOwnKeys, &[target]);
    let step = r.resume(next, call, Ok(keys));
    let (next, _) = r.definition(step, target, sym);
    let CallStep::Complete(outcome) = r.resume(next, call, Ok(Value::Boolean(false))) else {
        panic!()
    };
    assert_eq!(outcome, TYPE_ERROR);
    for method in [ObjectMethod::IsFrozen, ObjectMethod::IsSealed] {
        let step = r.begin(method, call);
        let next = r.request(step, Intrinsic::ReflectIsExtensible, &[target]);
        let step = r.resume(next, call, Ok(Value::Boolean(false)));
        let next = r.request(step, Intrinsic::ReflectOwnKeys, &[target]);
        let step = r.resume(next, call, Ok(keys));
        let next = r.attributes(step, target, sym);
        let step = r.resume(next, call, Ok(desc));
        if method == ObjectMethod::IsFrozen {
            assert!(matches!(
                step,
                CallStep::Complete(Return(Value::Boolean(false)))
            ));
        } else {
            let next = r.attributes(step, target, tail);
            assert!(matches!(
                r.resume(next, call, Ok(Value::Undefined)),
                CallStep::Complete(Return(Value::Boolean(true)))
            ));
        }
    }
}

/// Only an absent own property permits a legacy accessor lookup to
/// visit a proxy's parent. A data property shadows inherited accessors.
#[test]
fn proxy_accessor_lookup() {
    let mut r = Realm::new();
    let proxy = r.proxy();
    let child = Value::Object(r.object(proxy));
    let parent = Value::Object(r.object(Value::Null));
    let key = r.text("item");
    let getter = Value::Object(r.heap.intrinsic(Intrinsic::Object).unwrap());
    assert_eq!(
        r.call(ObjectMethod::DefineGetter, parent, &[key, getter]),
        Return(Value::Undefined)
    );
    let call = Call {
        receiver: child,
        new_target: None,
        args: &[key],
    };
    let data = r.attrs(true);
    for desc in [Value::Undefined, data] {
        let step = r.begin(ObjectMethod::LookupGetter, call);
        let next = r.attributes(step, proxy, key);
        let mut step = r.resume(next, call, Ok(desc));
        let expected = if matches!(desc, Value::Undefined) {
            let next = r.request(step, Intrinsic::ReflectGetPrototypeOf, &[proxy]);
            step = r.resume(next, call, Ok(parent));
            getter
        } else {
            Value::Undefined
        };
        let CallStep::Complete(outcome) = step else {
            panic!()
        };
        assert_eq!(outcome, Return(expected));
    }
}

/// Own checks distinguish absence from non-enumerability. A definition
/// passes the original attributes through for a single conversion.
#[test]
fn proxy_single_property() {
    let mut r = Realm::new();
    let proxy = r.proxy();
    let key = Value::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let desc = r.attrs(false);
    let args = [proxy, key, desc];
    let call = Call {
        receiver: proxy,
        new_target: None,
        args: &args,
    };
    for (method, inputs, expected) in [
        (ObjectMethod::HasOwn, &args[..2], Value::Boolean(true)),
        (
            ObjectMethod::HasOwnProperty,
            &args[1..2],
            Value::Boolean(true),
        ),
        (
            ObjectMethod::PropertyIsEnumerable,
            &args[1..2],
            Value::Boolean(false),
        ),
        (ObjectMethod::GetOwnPropertyDescriptor, &args[..2], desc),
    ] {
        let call = Call {
            args: inputs,
            ..call
        };
        let step = r.begin(method, call);
        let next = if method == ObjectMethod::GetOwnPropertyDescriptor {
            r.request(step, Intrinsic::ReflectGetOwnPropertyDescriptor, &args[..2])
        } else {
            r.attributes(step, proxy, key)
        };
        let CallStep::Complete(outcome) = r.resume(next, call, Ok(desc)) else {
            panic!()
        };
        assert_eq!(outcome, Return(expected));
    }
    for applied in [true, false] {
        let step = r.begin(ObjectMethod::DefineProperty, call);
        let next = r.request(step, Intrinsic::ReflectDefineProperty, &args);
        let CallStep::Complete(outcome) = r.resume(next, call, Ok(Value::Boolean(applied))) else {
            panic!()
        };
        if applied {
            assert_eq!(outcome, Return(proxy));
        } else {
            r.diagnostic(outcome, "object rejected the property definition");
        }
    }
    let getter = Value::Object(r.heap.intrinsic(Intrinsic::Object).unwrap());
    let call = Call {
        args: &[key, getter],
        ..call
    };
    let step = r.begin(ObjectMethod::DefineGetter, call);
    let (next, attrs) = r.definition(step, proxy, key);
    let get = r.key("get");
    assert_eq!(r.read(attrs, get), getter);
    assert!(r.descriptor(attrs, "set").is_none());
    assert!(matches!(
        r.resume(next, call, Ok(Value::Boolean(true))),
        CallStep::Complete(Return(Value::Undefined))
    ));
}

/// Ordinary misses, invalid attributes and temporary accessor installs
/// must not retain a new name on each call.
#[test]
fn unobserved_names() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::with_policy(&policy);
        let receiver = Value::Object(r.object(Value::Null));
        let getter = Value::Object(r.heap.intrinsic(Intrinsic::Object).unwrap());
        let sealed = r.object(Value::Null);
        r.heap
            .prevent_extensions(&Local, &mut r.budget, sealed)
            .unwrap();
        let before = r.heap.slot_count().unwrap();
        for number in 701_000..701_064 {
            let key = Value::Number(f64::from(number));
            let args = [receiver, key, Value::Null];
            assert_eq!(
                r.call(ObjectMethod::HasOwn, Value::Undefined, &args),
                Return(Value::Boolean(false))
            );
            assert_eq!(
                r.call(
                    ObjectMethod::GetOwnPropertyDescriptor,
                    Value::Undefined,
                    &args
                ),
                Return(Value::Undefined)
            );
            assert_eq!(
                r.call(ObjectMethod::DefineProperty, Value::Undefined, &args),
                TYPE_ERROR
            );
            assert_eq!(
                r.call(
                    ObjectMethod::DefineProperty,
                    Value::Undefined,
                    &[Value::Object(sealed), key, receiver],
                ),
                TYPE_ERROR
            );
            assert_eq!(
                r.call(ObjectMethod::LookupGetter, receiver, &[key]),
                Return(Value::Undefined)
            );
            assert_eq!(
                r.call(ObjectMethod::HasOwnProperty, Value::Null, &[key]),
                TYPE_ERROR
            );
            assert_eq!(
                r.call(
                    ObjectMethod::DefineGetter,
                    Value::Boolean(false),
                    &[key, getter]
                ),
                Return(Value::Undefined)
            );
        }
        assert_eq!(r.heap.slot_count().unwrap(), before);
    }
}

/// A numeric virtual string index is observable without a stored name.
/// Failed accessor installs on primitives and boxed strings discard it.
#[test]
fn virtual_numeric_names() {
    let mut r = Realm::new();
    let text = r.text(&"a".repeat(1024));
    let Return(wrapper @ Value::Object(_)) =
        r.call(ObjectMethod::Constructor, Value::Undefined, &[text])
    else {
        panic!("missing wrapper");
    };
    let getter = Value::Object(r.heap.intrinsic(Intrinsic::Object).unwrap());
    let index = Value::Number(787.0);
    assert!(
        r.heap
            .find_index(&Local, &mut r.budget, 787)
            .unwrap()
            .is_none()
    );
    let before = r.heap.slot_count().unwrap();
    for receiver in [text, wrapper] {
        assert_eq!(
            r.call(ObjectMethod::PropertyIsEnumerable, receiver, &[index]),
            Return(Value::Boolean(true))
        );
        assert_eq!(
            r.call(ObjectMethod::DefineGetter, receiver, &[index, getter]),
            TYPE_ERROR
        );
        assert_eq!(r.heap.slot_count().unwrap(), before);
    }
    let Return(Value::Object(copy)) = r.call(
        ObjectMethod::GetOwnPropertyDescriptor,
        Value::Undefined,
        &[text, index],
    ) else {
        panic!("missing virtual property");
    };
    let value = r.key("value");
    assert_eq!(r.read(copy, value), r.text("a"));
    assert!(
        r.heap
            .find_index(&Local, &mut r.budget, 787)
            .unwrap()
            .is_none()
    );
}

/// A numeric accessor and its new name commit together. Every exhausted
/// fuel prefix leaves both absent, including the final heap write.
#[test]
fn accessor_publication() {
    for policy in [Policy::default(), Policy::permissive()] {
        let setup = |policy: &Policy| {
            let mut r = Realm::with_policy(policy);
            let target = Value::Object(r.object(Value::Null));
            let getter = Value::Object(r.heap.intrinsic(Intrinsic::Object).unwrap());
            ready(r.heap.reserve(&Local, &mut r.budget, 2, 6)).unwrap();
            (r, target, getter)
        };
        let arg = Value::Number(984_307.0);
        let (mut sample, target, getter) = setup(&policy);
        let start = sample.budget.used(Resource::Fuel);
        assert_eq!(
            sample.call(ObjectMethod::DefineGetter, target, &[arg, getter]),
            Return(Value::Undefined)
        );
        let cost = sample.budget.used(Resource::Fuel) - start;
        for limit in 0..=cost {
            let mut bounded = policy.clone();
            bounded.set(Resource::Fuel, Limit::Finite(start + limit));
            let (mut r, target, getter) = setup(&bounded);
            assert_eq!(r.budget.used(Resource::Fuel), start);
            let args = [arg, getter];
            let before = r.heap.slot_count().unwrap();
            let call = Call {
                receiver: target,
                new_target: None,
                args: &args,
            };
            match ready(jillclimb_object_builtin::call(
                &Local,
                &mut r.budget,
                &mut r.heap,
                ObjectMethod::DefineGetter,
                call,
            )) {
                Ok(Return(Value::Undefined)) => {
                    assert_eq!(limit, cost);
                    let result = ready(jillclimb_object_builtin::call(
                        &Local,
                        r.budget.host_setup().budget(),
                        &mut r.heap,
                        ObjectMethod::LookupGetter,
                        Call {
                            args: &[arg],
                            ..call
                        },
                    ))
                    .unwrap();
                    assert_eq!(result, Return(getter));
                }
                Err(Fault::Exhausted(Resource::Fuel)) => {
                    assert!(limit < cost);
                    assert_eq!(r.heap.slot_count().unwrap(), before);
                    assert!(
                        r.heap
                            .find_index(&Local, &mut Budget::new(&policy), 984_307)
                            .unwrap()
                            .is_none()
                    );
                }
                other => panic!("unexpected publication {other:?}"),
            }
        }
    }
}

/// Primitive queries and discarded accessor installs leave no wrapper.
/// String virtual indices remain enumerable and cannot be redefined.
#[test]
fn primitive_descriptor_queries() {
    let mut r = Realm::new();
    let text = r.text("A");
    let key = r.text("0");
    let getter = Value::Object(r.heap.intrinsic(Intrinsic::Object).unwrap());
    let before = r.heap.slot_count().unwrap();
    assert_eq!(
        r.call(ObjectMethod::PropertyIsEnumerable, text, &[key]),
        Return(Value::Boolean(true))
    );
    assert_eq!(
        r.call(ObjectMethod::DefineGetter, text, &[key, getter]),
        TYPE_ERROR
    );
    assert_eq!(
        r.call(
            ObjectMethod::DefineGetter,
            Value::Number(8.0),
            &[key, getter]
        ),
        Return(Value::Undefined)
    );
    assert_eq!(r.heap.slot_count().unwrap(), before);
    let Return(Value::Object(copy)) = r.call(
        ObjectMethod::GetOwnPropertyDescriptor,
        Value::Undefined,
        &[text, key],
    ) else {
        panic!()
    };
    let value = r.key("value");
    assert_eq!(r.read(copy, value), text);
}

/// An inherited proxy and the method it returns must both see the
/// primitive receiver. The temporary lookup object cannot escape.
#[test]
fn intercepted_locale_string() {
    let mut r = Realm::new();
    let proxy = r.proxy();
    let Value::Object(id) = proxy else { panic!() };
    let parent = r.heap.intrinsic(Intrinsic::NumberPrototype).unwrap();
    let target = r.heap.intrinsic(Intrinsic::Object).unwrap();
    let key = r.key("toString");
    let name = r.text("toString");
    assert!(r.heap.delete(&Local, &mut r.budget, parent, key).unwrap());
    assert!(
        r.heap
            .set_prototype(&Local, &mut r.budget, parent, Some(id))
            .unwrap()
    );
    let call = Call {
        receiver: Value::Number(7.0),
        new_target: None,
        args: &[],
    };
    let slots = r.heap.slot_count().unwrap();
    let step = r.begin(ObjectMethod::ToLocaleString, call);
    let next = r.request(step, Intrinsic::ReflectGet, &[proxy, name, call.receiver]);
    assert_eq!(slots, r.heap.slot_count().unwrap());
    // The getter already observed 7. A replacement invocation cannot
    // supply a different receiver to the method it returned.
    let replaced = Call {
        receiver: Value::Number(8.0),
        ..call
    };
    let CallStep::Call {
        callee,
        receiver,
        resume,
        args: Arguments::None,
    } = r.resume(next, replaced, Ok(Value::Object(target)))
    else {
        panic!()
    };
    assert_eq!(callee, target);
    assert_eq!(receiver, call.receiver);
    let mut peer = Realm::new();
    let fuel = peer.budget.used(Resource::Fuel);
    peer.reject_reply(next, call, Value::Object(target));
    peer.reject_reply(resume, call, Value::Null);
    assert_eq!(peer.budget.used(Resource::Fuel), fuel);
    assert!(matches!(
        r.resume(resume, call, Err(Value::Null)),
        CallStep::Complete(BuiltinStep::Throw(Value::Null))
    ));
}

/// Every source descriptor is converted before any target definition.
/// Later get traps cannot alter already converted fields.
#[test]
fn intercepted_bulk_definition() {
    let mut r = Realm::new();
    let source = r.proxy();
    let target = r.proxy();
    let Value::Object(proxy) = target else {
        panic!()
    };
    let ObjectKind::Proxy {
        slots: Some(slots), ..
    } = r.heap.kind(proxy).unwrap()
    else {
        panic!()
    };
    let a = r.text("a");
    let b = Value::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let gone = r.text("gone");
    let list = r.array(&[a, gone, b]);
    let visible = r.attrs(true);
    let input = r.object(Value::Null);
    let value = r.key("value");
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[target, source],
    };
    for valid in [false, true] {
        r.put(input, "value", a);
        let step = r.begin(ObjectMethod::DefineProperties, call);
        let next = r.request(step, Intrinsic::ReflectOwnKeys, &[source]);
        let mut step = r.resume(next, call, Ok(list));
        // The initial proxy reply cannot introduce more definitions while
        // the original list is checking its first property's descriptor.
        let extra = r.text("extra");
        let injected = r.array(&[extra]);
        let fuel = r.budget.used(Resource::Fuel);
        let memory = r.budget.used(Resource::MemoryBytes);
        let stale = ready(jillclimb_object_builtin::resume(
            &Local,
            &mut r.budget,
            &mut r.heap,
            next,
            call.args,
            Ok(injected),
        ));
        assert!(matches!(stale, Err(Fault::InvalidState)));
        assert_eq!(r.budget.used(Resource::Fuel), fuel);
        assert_eq!(r.budget.used(Resource::MemoryBytes), memory);
        for key in [a, gone, b] {
            let next = r.attributes(step, source, key);
            if key == gone {
                step = r.resume(next, call, Ok(Value::Undefined));
                continue;
            }
            step = r.resume(next, call, Ok(visible));
            let next = r.request(step, Intrinsic::ReflectGet, &[source, key]);
            if key == b {
                r.put(input, "value", b);
            }
            let attrs = if key == b && !valid {
                Value::Null
            } else {
                Value::Object(input)
            };
            step = r.resume(next, call, Ok(attrs));
        }
        if valid {
            for key in [a, b] {
                // The missing define trap forwards the sparse attributes to the target.
                let (next, attrs) = r.definition(step, Value::Object(slots.target), key);
                assert_eq!(r.read(attrs, value), key);
                assert_eq!(
                    r.heap.own_key_count(&Local, &mut r.budget, attrs).unwrap(),
                    1
                );
                step = r.resume(next, call, Ok(Value::Boolean(true)));
            }
        }
        let CallStep::Complete(outcome) = step else {
            panic!()
        };
        assert_eq!(outcome, if valid { Return(target) } else { TYPE_ERROR });
        assert!(!r.heap.has_work());
    }
}

/// Only a nonempty primitive string presents enumerable properties.
/// Its individual characters are invalid descriptor values.
#[test]
fn primitive_definition_list() {
    let mut r = Realm::new();
    let target = Value::Object(r.object(Value::Null));
    let empty = r.text("");
    let other = r.text("abc");
    let before = r.heap.slot_count().unwrap();
    for (source, expected) in [
        (empty, Return(target)),
        (Value::Boolean(true), Return(target)),
        (Value::Number(1.0), Return(target)),
        (other, TYPE_ERROR),
        (Value::Null, TYPE_ERROR),
        (Value::Undefined, TYPE_ERROR),
    ] {
        assert_eq!(
            r.call(
                ObjectMethod::DefineProperties,
                Value::Undefined,
                &[target, source]
            ),
            expected
        );
    }
    assert_eq!(r.heap.slot_count().unwrap(), before);
}

/// Dropping each kind of Object list resume before polling releases only
/// its own list. The suspended outer getter can still finish normally.
#[test]
fn unpolled_nested_resumes() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::with_policy(&policy);
        let object = Value::Object(r.object(Value::Null));
        let name = r.text("x");
        let getter = Value::Object(r.heap.intrinsic(Intrinsic::Object).unwrap());
        assert_eq!(
            r.call(ObjectMethod::DefineGetter, object, &[name, getter]),
            Return(Value::Undefined)
        );
        let call = Call {
            receiver: Value::Undefined,
            new_target: None,
            args: &[object, object],
        };
        let CallStep::Call { resume: outer, .. } = r.begin(ObjectMethod::Values, call) else {
            panic!()
        };
        for method in [
            ObjectMethod::Values,
            ObjectMethod::Assign,
            ObjectMethod::DefineProperties,
        ] {
            let CallStep::Call { resume, .. } = r.begin(method, call) else {
                panic!()
            };
            drop(jillclimb_object_builtin::resume(
                &Local,
                &mut r.budget,
                &mut r.heap,
                resume,
                call.args,
                Ok(Value::Null),
            ));
            assert!(r.heap.has_work());
        }
        let CallStep::Complete(Return(array)) = r.resume(outer, call, Ok(name)) else {
            panic!()
        };
        assert_eq!(r.items(array), [name]);
        assert!(!r.heap.has_work());
    }
}

// A key hook cannot redirect a pending definition onto the same numbered
// target in another heap or consume the peer's fuel.
#[test]
fn property_key_cannot_redirect_a_definition() {
    let setup = || {
        let mut realm = Realm::new();
        let target = realm.object(Value::Null);
        let attributes = realm.object(Value::Null);
        realm.put(attributes, "value", Value::Boolean(true));
        let key = realm.object(Value::Null);
        let f = realm.heap.intrinsic(Intrinsic::Object).unwrap();
        realm.put(key, "toString", Value::Object(f));
        let name = realm.text("property");
        (
            realm,
            target,
            [target, key, attributes].map(Value::Object),
            name,
        )
    };
    let (mut first, id, args, name) = setup();
    let (mut peer, target, other, key) = setup();
    assert_eq!((id, args, name), (target, other, key));
    let call = Call {
        receiver: Value::Null,
        args: &args,
        new_target: None,
    };
    let CallStep::Call { resume, .. } = first.begin(ObjectMethod::DefineProperty, call) else {
        panic!()
    };
    let CallStep::Call { resume: second, .. } = peer.begin(ObjectMethod::DefineProperty, call)
    else {
        panic!()
    };
    let fuel = peer.budget.used(Resource::Fuel);
    peer.reject_reply(resume, call, key);
    assert_eq!(peer.budget.used(Resource::Fuel), fuel);
    assert!(peer.descriptor(target, "property").is_none());
    for (r, next) in [(&mut first, resume), (&mut peer, second)] {
        let CallStep::Complete(result) = r.resume(next, call, Ok(name)) else {
            panic!()
        };
        assert_eq!(result, Return(Value::Object(id)));
        assert!(r.descriptor(id, "property").is_some());
    }
}

/// A proxy's initial ownKeys request reserves only its reply identity.
/// Equal slot numbers cannot transfer its target or selection to a peer.
#[test]
fn proxy_list_reply_keeps_its_source_heap() {
    for method in [
        ObjectMethod::DefineProperties,
        ObjectMethod::GetOwnPropertyDescriptors,
    ] {
        let fixture = || {
            let mut r = Realm::new();
            let source = r.proxy();
            let target = Value::Object(r.object(Value::Null));
            let list = r.array(&[]);
            (r, source, target, list)
        };
        let (mut r, source, target, list) = fixture();
        let (mut peer, other, other_target, other_list) = fixture();
        assert!(source.same_value(other) && target.same_value(other_target));
        let args = [target, source];
        let call = Call {
            receiver: Value::Undefined,
            new_target: None,
            args: if method == ObjectMethod::DefineProperties {
                &args
            } else {
                &args[1..]
            },
        };
        let step = r.begin(method, call);
        let next = r.request(step, Intrinsic::ReflectOwnKeys, &[source]);
        let before = peer.budget.used(Resource::MemoryBytes);
        let step = peer.begin(method, call);
        assert!(peer.heap.has_work());
        assert_eq!(peer.budget.used(Resource::MemoryBytes), before);
        let local = peer.request(step, Intrinsic::ReflectOwnKeys, &[other]);
        let name = peer.text("x");
        let foreign_reply = peer.array(&[name]);
        let fuel = peer.budget.used(Resource::Fuel);
        let held = peer.budget.used(Resource::MemoryBytes);
        peer.reject_reply(next, call, foreign_reply);
        let thrown = ready(jillclimb_object_builtin::resume(
            &Local,
            &mut peer.budget,
            &mut peer.heap,
            next,
            call.args,
            Err(Value::Null),
        ));
        assert!(matches!(thrown, Err(Fault::InvalidState)));
        assert_eq!(peer.budget.used(Resource::Fuel), fuel);
        assert!(peer.heap.has_work());
        assert_eq!(peer.budget.used(Resource::MemoryBytes), held);
        assert!(matches!(
            r.resume(next, call, Ok(list)),
            CallStep::Complete(Return(Value::Object(_)))
        ));
        assert!(matches!(
            peer.resume(local, call, Ok(other_list)),
            CallStep::Complete(Return(Value::Object(_)))
        ));
        assert!(!r.heap.has_work());
        assert!(!peer.heap.has_work());
    }
}

/// Intercepted integrity changes must never dispatch another write on a
/// peer's identically numbered object, even after reading its descriptors.
#[test]
fn proxy_integrity_replies_keep_the_original_target() {
    let setup = || {
        let mut r = Realm::new();
        let target = r.proxy();
        let key = r.text("data");
        let list = r.array(&[key]);
        let descriptor = r.attrs(false);
        (r, target, list, descriptor, key)
    };
    let (mut r, target, list, desc, key) = setup();
    let (mut peer, other, keys, attrs, other_key) = setup();
    assert_eq!((target, list, desc), (other, keys, attrs));
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[target],
    };
    let mut step = r.begin(ObjectMethod::Freeze, call);
    let mut local = peer.begin(ObjectMethod::Freeze, call);
    let yes = Value::Boolean(true);
    for value in [yes, list, desc, yes] {
        let (resume, own) = if value == desc {
            (
                r.attributes(step, target, key),
                peer.attributes(local, other, other_key),
            )
        } else {
            let CallStep::Call { resume, .. } = step else {
                panic!("expected an integrity trap, got {step:?}")
            };
            let CallStep::Call { resume: own, .. } = local else {
                panic!("expected an integrity trap, got {local:?}")
            };
            (resume, own)
        };
        let fuel = peer.budget.used(Resource::Fuel);
        peer.reject_reply(resume, call, value);
        assert_eq!(peer.budget.used(Resource::Fuel), fuel);
        step = r.resume(resume, call, Ok(value));
        local = peer.resume(own, call, Ok(value));
    }
    for result in [step, local] {
        let CallStep::Complete(outcome) = result else {
            panic!()
        };
        assert_eq!(outcome, Return(target));
    }
}

/// A delivered value cannot retire the getter waiting for the next key.
#[test]
fn delivered_values_cannot_release_the_next_getter() {
    let mut realm = Realm::new();
    let source = Value::Object(realm.object(Value::Null));
    let getter = Value::Object(realm.heap.intrinsic(Intrinsic::Object).unwrap());
    for name in ["one", "two"] {
        let key = realm.text(name);
        assert_eq!(
            realm.call(ObjectMethod::DefineGetter, source, &[key, getter]),
            Return(Value::Undefined)
        );
    }
    let CallStep::Call { resume: first, .. } = ready(jillclimb_own_properties::begin(
        &Local,
        &mut realm.budget,
        &mut realm.heap,
        source,
        Properties::Values,
    ))
    .unwrap() else {
        panic!("missing first getter")
    };
    let CallStep::Call { resume: second, .. } = ready(jillclimb_own_properties::resume(
        &Local,
        &mut realm.budget,
        &mut realm.heap,
        first,
        Ok(source),
    ))
    .unwrap() else {
        panic!("missing second getter")
    };
    let fuel = realm.budget.used(Resource::Fuel);
    let held = realm.budget.used(Resource::MemoryBytes);
    assert_eq!(
        first.abandon(&mut realm.budget, &mut realm.heap),
        Err(Fault::InvalidState)
    );
    assert!(matches!(
        ready(jillclimb_own_properties::resume(
            &Local,
            &mut realm.budget,
            &mut realm.heap,
            first,
            Err(getter)
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(realm.budget.used(Resource::Fuel), fuel);
    assert_eq!(realm.budget.used(Resource::MemoryBytes), held);
    let CallStep::Complete(Return(result)) = ready(jillclimb_own_properties::resume(
        &Local,
        &mut realm.budget,
        &mut realm.heap,
        second,
        Ok(getter),
    ))
    .unwrap() else {
        panic!("missing result")
    };
    assert_eq!(realm.items(result), [source, getter]);
    assert!(!realm.heap.has_work());
}

/// A shorter replay must not turn an unfinished integrity check into "frozen".
#[test]
fn integrity_answers_apply_to_one_question() {
    let mut r = Realm::new();
    let target = r.proxy();
    let key = r.text("data");
    let list = r.array(&[key]);
    let empty = r.array(&[]);
    let desc = r.attrs(false);
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[target],
    };
    let step = r.begin(ObjectMethod::IsFrozen, call);
    let status = r.request(step, Intrinsic::ReflectIsExtensible, &[target]);
    let step = r.resume(status, call, Ok(Value::Boolean(false)));
    let keys = r.request(step, Intrinsic::ReflectOwnKeys, &[target]);
    let step = r.resume(keys, call, Ok(list));
    let attrs = r.attributes(step, target, key);
    let fuel = r.budget.used(Resource::Fuel);
    r.reject_reply(keys, call, empty);
    assert_eq!(r.budget.used(Resource::Fuel), fuel);
    // A nested question can be canceled without consuming the outer answer.
    let step = r.begin(ObjectMethod::IsExtensible, call);
    let nested = r.request(step, Intrinsic::ReflectIsExtensible, &[target]);
    r.reject_reply(attrs, call, desc);
    drop(jillclimb_object_builtin::resume(
        &Local,
        &mut r.budget,
        &mut r.heap,
        nested,
        call.args,
        Ok(Value::Boolean(false)),
    ));
    assert!(matches!(
        r.resume(attrs, call, Ok(desc)),
        CallStep::Complete(Return(Value::Boolean(false)))
    ));
    r.reject_reply(attrs, call, Value::Undefined);
    assert!(!r.heap.has_work());
}
