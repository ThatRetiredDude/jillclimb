#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bytecode::{Function, FunctionId, FunctionKind, MethodKind, Target};
use jillclimb_environment::EnvironmentId;
use jillclimb_functions::Closure;
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_method::{Definition, create_function};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_programs::CodeId;
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const METHOD: Function = Function {
    kind: FunctionKind::Method,
    strict: true,
    entry: Target(1),
    registers: 1,
    length: 0,
    name: None,
    source_start: 0,
    source_end: 0,
};

const CLOSURE: Closure = Closure {
    code: CodeId(0),
    function: FunctionId(0),
    environment: EnvironmentId::GLOBAL,
};

struct Sample {
    budget: Budget,
    heap: Heap<Local>,
    target: ObjectId,
}

impl Sample {
    fn new(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 8, 64)).unwrap();
        let target = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        Self {
            heap,
            budget,
            target,
        }
    }

    fn install(&mut self, key: PropertyKey, kind: MethodKind) -> Descriptor {
        let definition = Definition::Public {
            object: self.target,
            key,
            kind,
        };
        assert!(
            ready(definition.install(&Local, &mut self.budget, &mut self.heap, CLOSURE, METHOD))
                .unwrap()
        );
        self.heap
            .own(&Local, &mut self.budget, self.target, key)
            .unwrap()
            .unwrap()
    }

    fn name(&mut self, method: ObjectId) -> &[u16] {
        let key = self
            .heap
            .find(
                &Local,
                &mut self.budget,
                &"name".encode_utf16().collect::<Vec<_>>(),
            )
            .unwrap()
            .unwrap();
        let name = self
            .heap
            .own(&Local, &mut self.budget, method, PropertyKey::String(key))
            .unwrap()
            .unwrap();
        let Kind::Data {
            value: Value::String(id),
            writable: false,
        } = name.kind
        else {
            panic!()
        };
        assert!(name.configurable && !name.enumerable);
        self.heap.string(id).unwrap()
    }
}

/// Getter and setter definitions preserve their counterpart. A data method
/// replaces both. Object methods are enumerable and class methods are hidden.
#[test]
fn descriptors() {
    let mut s = Sample::new(&Policy::default());
    let key = PropertyKey::String(s.heap.intern_str(&Local, &mut s.budget, "f").unwrap());
    for (get_kind, set_kind, method_kind, enumerable) in [
        (
            MethodKind::ObjectGetter,
            MethodKind::ObjectSetter,
            MethodKind::ObjectMethod,
            true,
        ),
        (
            MethodKind::ClassGetter,
            MethodKind::ClassSetter,
            MethodKind::ClassMethod,
            false,
        ),
    ] {
        let Kind::Accessor {
            get: Some(first),
            set: None,
        } = s.install(key, get_kind).kind
        else {
            panic!()
        };
        let pair = s.install(key, set_kind);
        assert!(pair.configurable);
        assert_eq!(pair.enumerable, enumerable);
        let Kind::Accessor {
            get: Some(get),
            set: Some(set),
        } = pair.kind
        else {
            panic!()
        };
        assert_eq!(first, get);
        assert!(s.name(get).iter().copied().eq("get f".encode_utf16()));
        assert!(s.name(set).iter().copied().eq("set f".encode_utf16()));
        let Kind::Accessor {
            get: Some(next),
            set: Some(same),
        } = s.install(key, get_kind).kind
        else {
            panic!()
        };
        assert_ne!(next, get);
        assert_eq!(same, set);
        let descriptor = s.install(key, method_kind);
        assert!(descriptor.configurable);
        assert_eq!(descriptor.enumerable, enumerable);
        let Kind::Data {
            value: Value::Object(method),
            writable: true,
        } = descriptor.kind
        else {
            panic!()
        };
        assert_eq!(s.name(method), &[u16::from(b'f')]);
        for original in [get, set, next, method] {
            assert_eq!(s.heap.home(original), Ok(Some(s.target)));
        }
    }
}

/// A symbol with no description gives an empty name. Descriptions including
/// the empty string and lone surrogates are wrapped in brackets.
#[test]
fn symbol_names() {
    let mut s = Sample::new(&Policy::default());
    let empty = s.heap.intern(&Local, &mut s.budget, &[]).unwrap();
    let lone = s.heap.intern(&Local, &mut s.budget, &[0xd800]).unwrap();
    for (description, expected) in [
        (None, &[][..]),
        (Some(empty), &[91, 93][..]),
        (Some(lone), &[91, 0xd800, 93][..]),
    ] {
        ready(s.heap.reserve(&Local, &mut s.budget, 1, 0)).unwrap();
        let key = PropertyKey::Symbol(
            s.heap
                .create_symbol(&Local, &mut s.budget, description)
                .unwrap(),
        );
        let method = s.install(key, MethodKind::ObjectMethod);
        let Kind::Data {
            value: Value::Object(method),
            ..
        } = method.kind
        else {
            panic!()
        };
        assert_eq!(s.name(method), expected);
        let getter = s.install(key, MethodKind::ClassGetter);
        let Kind::Accessor { get: Some(get), .. } = getter.kind else {
            panic!()
        };
        assert!(
            s.name(get)
                .iter()
                .copied()
                .eq("get ".encode_utf16().chain(expected.iter().copied()))
        );
    }
}

/// Rejecting a computed static method named prototype leaves the fixed
/// class prototype intact and discards the staged function and its name.
#[test]
fn rejected_definition() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut s = Sample::new(&policy);
        let class = Function {
            kind: FunctionKind::Class,
            ..METHOD
        };
        let class = ready(CLOSURE.create(&Local, &mut s.budget, &mut s.heap, class, None)).unwrap();
        let units: Vec<_> = "prototype".encode_utf16().collect();
        let key = PropertyKey::String(s.heap.find(&Local, &mut s.budget, &units).unwrap().unwrap());
        let original = s
            .heap
            .own(&Local, &mut s.budget, class, key)
            .unwrap()
            .unwrap();
        let Kind::Data {
            value: prototype, ..
        } = original.kind
        else {
            panic!()
        };
        let definition = Definition::Public {
            object: class,
            key,
            kind: MethodKind::ClassGetter,
        };
        assert!(
            !ready(definition.install(&Local, &mut s.budget, &mut s.heap, CLOSURE, METHOD))
                .unwrap()
        );
        let name: Vec<_> = "get prototype".encode_utf16().collect();
        assert!(s.heap.find(&Local, &mut s.budget, &name).unwrap().is_none());
        let current = s
            .heap
            .own(&Local, &mut s.budget, class, key)
            .unwrap()
            .unwrap();
        let Kind::Data {
            value,
            writable: false,
        } = current.kind
        else {
            panic!()
        };
        assert_eq!(value, prototype);
        assert_eq!(
            s.heap.home(class).unwrap().map(Value::Object),
            Some(prototype)
        );
        s.install(key, MethodKind::ObjectGetter);
    }
}

/// Charge the final definition before publishing anything. One fewer fuel
/// unit must leave the receiver unchanged and the terminal error latched.
#[test]
fn fuel_boundary() {
    let mut policy = Policy::permissive();
    let run = |policy: &Policy| {
        let mut s = Sample::new(policy);
        let key = PropertyKey::String(s.heap.intern_str(&Local, &mut s.budget, "quota").unwrap());
        let definition = Definition::Public {
            object: s.target,
            key,
            kind: MethodKind::ClassGetter,
        };
        let result = ready(definition.install(&Local, &mut s.budget, &mut s.heap, CLOSURE, METHOD));
        (s, key, result)
    };
    let (s, _, outcome) = run(&policy);
    assert!(outcome.unwrap());
    let fuel = s.budget.used(Resource::Fuel);
    policy.set(Resource::Fuel, Limit::Finite(fuel));
    assert!(run(&policy).2.unwrap());
    policy.set(Resource::Fuel, Limit::Finite(fuel - 1));
    let (s, key, outcome) = run(&policy);
    assert!(matches!(outcome, Err(Fault::Exhausted(Resource::Fuel))));
    assert!(s.budget.status::<()>().is_err());
    let mut inspection = Budget::new(&Policy::permissive());
    assert!(
        s.heap
            .own(&Local, &mut inspection, s.target, key)
            .unwrap()
            .is_none()
    );
    let text: Vec<_> = "get quota".encode_utf16().collect();
    assert!(
        s.heap
            .find(&Local, &mut inspection, &text)
            .unwrap()
            .is_none()
    );
}

/// Inferred names use the same UTF-16 rules as methods, with enough
/// capacity for the properties of constructors and generators.
#[test]
fn computed_closure_name() {
    let mut s = Sample::new(&Policy::default());
    let text = s.heap.intern(&Local, &mut s.budget, &[0xdc00]).unwrap();
    let key = PropertyKey::Symbol(
        s.heap
            .create_symbol(&Local, &mut s.budget, Some(text))
            .unwrap(),
    );
    for kind in [
        FunctionKind::Normal,
        FunctionKind::Class,
        FunctionKind::Arrow,
        FunctionKind::Generator,
    ] {
        let meta = Function { kind, ..METHOD };
        let f = ready(create_function(
            &Local,
            &mut s.budget,
            &mut s.heap,
            CLOSURE,
            meta,
            jillclimb_method::FunctionName::Inferred(key),
            None,
        ))
        .unwrap();
        assert_eq!(s.name(f), &[91, 0xdc00, 93]);
    }
    let definition = Definition::Public {
        object: s.target,
        key,
        kind: MethodKind::ClassMethod,
    };
    let generator = Function {
        kind: FunctionKind::GeneratorMethod,
        ..METHOD
    };
    assert!(
        ready(definition.install(&Local, &mut s.budget, &mut s.heap, CLOSURE, generator)).unwrap()
    );
    let property = s
        .heap
        .own(&Local, &mut s.budget, s.target, key)
        .unwrap()
        .unwrap();
    let Kind::Data {
        value: Value::Object(f),
        ..
    } = property.kind
    else {
        panic!()
    };
    assert_eq!(s.name(f), &[91, 0xdc00, 93]);
}
