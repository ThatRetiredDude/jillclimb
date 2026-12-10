#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bytecode::{Function, FunctionId, FunctionKind, FunctionShape, Register, Target};
use jillclimb_environment::{EnvironmentId, Environments};
use jillclimb_functions::{Closure, Construction, Heritage, Invocation, rest};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_programs::CodeId;
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const FUNCTION: Function = Function {
    kind: FunctionKind::Normal,
    strict: false,
    entry: Target(3),
    registers: 2,
    length: 1,
    name: None,
    source_start: 0,
    source_end: 0,
};

const CLOSURE: Closure = Closure {
    code: CodeId(5),
    function: FunctionId(2),
    environment: EnvironmentId::GLOBAL,
};

fn setup() -> (Heap<Local>, Budget) {
    let mut budget = Budget::new(&Policy::default());
    let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    (heap, budget)
}

fn get(heap: &Heap<Local>, budget: &mut Budget, object: ObjectId, key: &str) -> Option<Descriptor> {
    let units: Vec<_> = key.encode_utf16().collect();
    let id = heap.find(&Local, budget, &units).unwrap()?;
    heap.own(&Local, budget, object, PropertyKey::String(id))
        .unwrap()
}

fn data(
    heap: &Heap<Local>,
    budget: &mut Budget,
    object: ObjectId,
    key: &str,
    writable: bool,
    configurable: bool,
) -> Value {
    let descriptor = get(heap, budget, object, key).unwrap();
    let Kind::Data {
        value,
        writable: can_write,
    } = descriptor.kind
    else {
        panic!("expected data descriptor")
    };
    assert!(!descriptor.enumerable);
    assert_eq!(can_write, writable);
    assert_eq!(descriptor.configurable, configurable);
    value
}

fn call(callee: ObjectId, receiver: Value) -> Invocation<Construction> {
    Invocation {
        callee,
        receiver,
        new_target: None,
        destination: Some(Register(4)),
    }
}

/// Ordinary constructors carry a fresh prototype with a backlink. Construct
/// returns the new instance for a primitive result, but preserves object results.
#[test]
fn constructor_objects() {
    let (mut heap, mut budget) = setup();
    let mut scopes = Environments::<Local>::new();
    let f = ready(CLOSURE.create(&Local, &mut budget, &mut heap, FUNCTION, None)).unwrap();
    assert_eq!(
        data(&heap, &mut budget, f, "length", false, true),
        Value::Number(1.0)
    );
    let Value::String(name) = data(&heap, &mut budget, f, "name", false, true) else {
        panic!()
    };
    assert!(heap.string(name).unwrap().is_empty());
    let Value::Object(proto) = data(&heap, &mut budget, f, "prototype", true, false) else {
        panic!()
    };
    assert_eq!(
        data(&heap, &mut budget, proto, "constructor", true, true),
        Value::Object(f)
    );
    let invocation = Invocation {
        new_target: Some(Construction::Base {
            target: f,
            prototype: proto,
        }),
        ..call(f, Value::Null)
    };
    let cursor = ready(CLOSURE.enter(
        &Local,
        &mut budget,
        &mut heap,
        &mut scopes,
        FUNCTION,
        invocation,
    ))
    .unwrap()
    .unwrap();
    assert_eq!(cursor.pc, FUNCTION.entry);
    let Value::Object(instance) = cursor
        .returned(&Local, &mut budget, &scopes, Value::Number(7.0))
        .unwrap()
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        cursor
            .returned(&Local, &mut budget, &scopes, Value::Object(f))
            .unwrap()
            .unwrap(),
        Value::Object(f)
    );
    assert_eq!(heap.prototype(instance).unwrap(), Some(proto));
    let binding = scopes
        .this(&Local, &mut budget, cursor.base)
        .unwrap()
        .unwrap();
    assert_eq!(binding.new_target, Some(f));
    assert_eq!(binding.callee, Some(f));
    assert_eq!(binding.receiver(), Some(Value::Object(instance)));
    let arrow = Closure {
        environment: cursor.base,
        function: FunctionId(3),
        ..CLOSURE
    };
    for kind in [FunctionKind::Arrow, FunctionKind::AsyncArrow] {
        let meta = Function { kind, ..FUNCTION };
        let g = ready(arrow.create(&Local, &mut budget, &mut heap, meta, None)).unwrap();
        assert!(get(&heap, &mut budget, g, "prototype").is_none());
        let lexical = ready(arrow.enter(
            &Local,
            &mut budget,
            &mut heap,
            &mut scopes,
            meta,
            call(g, Value::Null),
        ))
        .unwrap()
        .unwrap();
        let inherited = scopes
            .this(&Local, &mut budget, lexical.base)
            .unwrap()
            .unwrap();
        assert_eq!(inherited.receiver(), binding.receiver());
        assert_eq!(inherited.callee, Some(f));
        assert_eq!(inherited.new_target, binding.new_target);
        assert_eq!(
            lexical
                .returned(&Local, &mut budget, &scopes, Value::Null)
                .unwrap()
                .unwrap(),
            Value::Null
        );
        let invalid = Invocation {
            new_target: Some(Construction::Base {
                target: g,
                prototype: proto,
            }),
            ..call(g, Value::Null)
        };
        assert!(
            ready(arrow.enter(&Local, &mut budget, &mut heap, &mut scopes, meta, invalid))
                .unwrap()
                .is_none()
        );
    }
}

/// Sloppy methods use the realm global for nullish receivers and box
/// primitives. Strict functions retain exactly the supplied receiver.
#[test]
fn receivers() {
    let (mut heap, mut budget) = setup();
    let mut scopes = Environments::<Local>::new();
    for strict in [true, false] {
        let meta = Function {
            kind: FunctionKind::Method,
            strict,
            ..FUNCTION
        };
        let f = ready(CLOSURE.create(&Local, &mut budget, &mut heap, meta, None)).unwrap();
        for receiver in [Value::Number(5.0), Value::Null, Value::Undefined] {
            let cursor = ready(CLOSURE.enter(
                &Local,
                &mut budget,
                &mut heap,
                &mut scopes,
                meta,
                call(f, receiver),
            ))
            .unwrap()
            .unwrap();
            let binding = scopes
                .this(&Local, &mut budget, cursor.base)
                .unwrap()
                .unwrap();
            if strict {
                assert_eq!(binding.receiver(), Some(receiver));
            } else if let Value::Number(number) = receiver {
                let Some(Value::Object(object)) = binding.receiver() else {
                    panic!()
                };
                assert_eq!(heap.kind(object).unwrap(), ObjectKind::Number(number));
            } else {
                assert_eq!(
                    binding.receiver(),
                    Some(Value::Object(heap.intrinsic(Intrinsic::Global).unwrap()))
                );
            }
        }
    }
}

/// Rest creates own indexed data properties even for explicit undefined.
/// A start beyond the actual arguments creates a fresh empty array.
#[test]
fn rest_array() {
    let (mut heap, mut budget) = setup();
    let args = [Value::Number(1.0), Value::Undefined, Value::Null];
    let array = ready(rest(&Local, &mut budget, &mut heap, &args, 1)).unwrap();
    assert_eq!(
        heap.kind(array).unwrap(),
        ObjectKind::Array {
            length: 2,
            writable: true
        }
    );
    let descriptor = get(&heap, &mut budget, array, "0").unwrap();
    assert!(descriptor.enumerable && descriptor.configurable);
    assert!(matches!(
        descriptor.kind,
        Kind::Data {
            value: Value::Undefined,
            writable: true
        }
    ));
    let empty = ready(rest(&Local, &mut budget, &mut heap, &args, u32::MAX)).unwrap();
    assert_ne!(array, empty);
    assert_eq!(
        heap.kind(empty).unwrap(),
        ObjectKind::Array {
            length: 0,
            writable: true
        }
    );
}

/// A base class constructor rejects plain calls before entering its body.
/// Its own prototype property is fixed while the backlink remains writable.
#[test]
fn base_class() {
    let (mut heap, mut budget) = setup();
    let mut scopes = Environments::<Local>::new();
    let meta = Function {
        kind: FunctionKind::Class,
        strict: true,
        ..FUNCTION
    };
    let constructor = ready(CLOSURE.create(&Local, &mut budget, &mut heap, meta, None)).unwrap();
    let Value::Object(prototype) = data(&heap, &mut budget, constructor, "prototype", false, false)
    else {
        panic!()
    };
    assert_eq!(
        data(&heap, &mut budget, prototype, "constructor", true, true),
        Value::Object(constructor)
    );
    let mut invocation = call(constructor, Value::Undefined);
    assert!(
        ready(CLOSURE.enter(
            &Local,
            &mut budget,
            &mut heap,
            &mut scopes,
            meta,
            invocation
        ))
        .unwrap()
        .is_none()
    );
    invocation.new_target = Some(Construction::Base {
        target: constructor,
        prototype,
    });
    let cursor = ready(CLOSURE.enter(
        &Local,
        &mut budget,
        &mut heap,
        &mut scopes,
        meta,
        invocation,
    ))
    .unwrap()
    .unwrap();
    let Value::Object(instance) = cursor
        .returned(&Local, &mut budget, &scopes, Value::Undefined)
        .unwrap()
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(heap.prototype(instance).unwrap(), Some(prototype));
}

/// Sync and async generators have a fresh prototype with no own
/// constructor link. Generator methods have the same shape.
#[test]
fn generator_prototypes() {
    let (mut heap, mut budget) = setup();
    let mut scopes = Environments::<Local>::new();
    for kind in [
        FunctionKind::Generator,
        FunctionKind::GeneratorMethod,
        FunctionKind::AsyncGenerator,
        FunctionKind::AsyncGeneratorMethod,
    ] {
        let meta = Function { kind, ..FUNCTION };
        let f = ready(CLOSURE.create(&Local, &mut budget, &mut heap, meta, None)).unwrap();
        let (parent, root) = if kind.is_async() {
            (
                Intrinsic::AsyncGeneratorFunctionPrototype,
                Intrinsic::AsyncGeneratorPrototype,
            )
        } else {
            (
                Intrinsic::GeneratorFunctionPrototype,
                Intrinsic::GeneratorPrototype,
            )
        };
        assert_eq!(
            heap.prototype(f).unwrap(),
            Some(heap.intrinsic(parent).unwrap())
        );
        let Value::Object(proto) = data(&heap, &mut budget, f, "prototype", true, false) else {
            panic!()
        };
        assert_eq!(
            heap.prototype(proto).unwrap(),
            Some(heap.intrinsic(root).unwrap())
        );
        assert!(get(&heap, &mut budget, proto, "constructor").is_none());
        let mut invocation = call(f, Value::Null);
        let cursor = ready(CLOSURE.enter(
            &Local,
            &mut budget,
            &mut heap,
            &mut scopes,
            meta,
            invocation,
        ))
        .unwrap()
        .unwrap();
        assert!(cursor.generator.is_none());
        invocation.new_target = Some(Construction::Base {
            target: f,
            prototype: proto,
        });
        assert!(
            ready(CLOSURE.enter(
                &Local,
                &mut budget,
                &mut heap,
                &mut scopes,
                meta,
                invocation
            ))
            .unwrap()
            .is_none()
        );
    }
}

/// A field initializer uses the exact instance receiver. It cannot
/// construct objects and does not introduce its own prototype property.
#[test]
fn initializer() {
    let (mut heap, mut budget) = setup();
    let mut scopes = Environments::<Local>::new();
    let meta = Function {
        kind: FunctionKind::Initializer,
        strict: true,
        length: 0,
        ..FUNCTION
    };
    let f = ready(CLOSURE.create(&Local, &mut budget, &mut heap, meta, None)).unwrap();
    assert!(get(&heap, &mut budget, f, "prototype").is_none());
    let receiver = Value::Object(heap.intrinsic(Intrinsic::ObjectPrototype).unwrap());
    let mut invocation = call(f, receiver);
    let cursor = ready(CLOSURE.enter(
        &Local,
        &mut budget,
        &mut heap,
        &mut scopes,
        meta,
        invocation,
    ))
    .unwrap()
    .unwrap();
    let binding = scopes
        .this(&Local, &mut budget, cursor.base)
        .unwrap()
        .unwrap();
    assert_eq!(binding.receiver(), Some(receiver));
    assert_eq!(binding.new_target, None);
    invocation.new_target = Some(Construction::Base {
        target: f,
        prototype: f,
    });
    assert!(
        ready(CLOSURE.enter(
            &Local,
            &mut budget,
            &mut heap,
            &mut scopes,
            meta,
            invocation
        ))
        .unwrap()
        .is_none()
    );
}

/// An activation belongs to the callee's retained program, function and
/// lexical environment. Mismatches must leave existing bindings intact.
#[test]
fn entry_rejects_unrelated_closures() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let mut scopes = Environments::<Local>::new();
        let f = ready(CLOSURE.create(&Local, &mut budget, &mut heap, FUNCTION, None)).unwrap();
        let object = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
        let first = call(f, Value::Object(object));
        let cursor =
            ready(CLOSURE.enter(&Local, &mut budget, &mut heap, &mut scopes, FUNCTION, first))
                .unwrap()
                .unwrap();

        let bad_code = Closure {
            code: CodeId(6),
            ..CLOSURE
        };
        let bad_function = Closure {
            function: FunctionId(3),
            ..CLOSURE
        };
        let bad_environment = Closure {
            environment: cursor.base,
            ..CLOSURE
        };
        let slots = heap.slot_count().unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        let wrong_mode = Invocation {
            new_target: Some(Construction::Derived(f)),
            ..first
        };
        for (closure, attempt) in [
            (CLOSURE, call(object, Value::Null)),
            (CLOSURE, wrong_mode),
            (bad_code, first),
            (bad_function, first),
            (bad_environment, first),
        ] {
            let got = ready(closure.enter(
                &Local,
                &mut budget,
                &mut heap,
                &mut scopes,
                FUNCTION,
                attempt,
            ));
            assert!(matches!(got, Err(Fault::InvalidState)));
            assert_eq!(budget.used(Resource::MemoryBytes), memory);
            assert_eq!(heap.slot_count().unwrap(), slots);
        }
        let retry = call(f, Value::Object(f));
        let next =
            ready(CLOSURE.enter(&Local, &mut budget, &mut heap, &mut scopes, FUNCTION, retry))
                .unwrap()
                .unwrap();
        assert_ne!(cursor.base, next.base);
        for (scope, receiver) in [(cursor.base, object), (next.base, f)] {
            let binding = scopes.this(&Local, &mut budget, scope).unwrap().unwrap();
            assert_eq!(binding.callee, Some(f));
            assert_eq!(binding.receiver(), Some(Value::Object(receiver)));
        }
    }
}

/// Only a derived constructor accepts heritage. It must enter with an
/// uninitialized receiver even when the selected heritage is null.
#[test]
fn derived_creation_and_entry_require_matching_construction() {
    let derived = Function {
        kind: FunctionKind::DerivedClass,
        strict: true,
        ..FUNCTION
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let mut scopes = Environments::<Local>::new();
        let (slots, units) = Closure::capacity(derived.kind);
        ready(heap.reserve(&Local, &mut budget, slots, units)).unwrap();
        let count = heap.slot_count().unwrap();
        let null = Some(Heritage::Null);
        for (meta, heritage) in [(derived, None), (FUNCTION, null)] {
            let result = CLOSURE.create_with_heritage(
                &Local,
                &mut budget,
                &mut heap.batch(),
                meta,
                None,
                heritage,
            );
            assert!(matches!(result, Err(Fault::InvalidState)));
            assert_eq!(heap.slot_count().unwrap(), count);
        }
        let mut batch = heap.batch();
        let f = CLOSURE
            .create_with_heritage(&Local, &mut budget, &mut batch, derived, None, null)
            .unwrap();
        batch.commit();
        let Value::Object(prototype) = data(&heap, &mut budget, f, "prototype", false, false)
        else {
            panic!()
        };
        assert_eq!(heap.prototype(prototype).unwrap(), None);

        let mut call = call(f, Value::Undefined);
        call.new_target = Some(Construction::Base {
            target: f,
            prototype,
        });
        let count = heap.slot_count().unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        let got = ready(CLOSURE.enter(&Local, &mut budget, &mut heap, &mut scopes, derived, call));
        assert!(matches!(got, Err(Fault::InvalidState)));
        assert_eq!(heap.slot_count().unwrap(), count);
        assert_eq!(budget.used(Resource::MemoryBytes), memory);

        call.new_target = Some(Construction::Derived(f));
        let cursor =
            ready(CLOSURE.enter(&Local, &mut budget, &mut heap, &mut scopes, derived, call))
                .unwrap()
                .unwrap();
        let binding = scopes
            .this(&Local, &mut budget, cursor.base)
            .unwrap()
            .unwrap();
        assert_eq!(binding.callee, Some(f));
        assert_eq!(binding.new_target, Some(f));
        assert_eq!(binding.receiver(), None);
        assert_eq!(heap.slot_count().unwrap(), count);
    }
}

/// Each decoded function kind fits its declared slot bound and receives
/// the correct intrinsic parent and own prototype, including derived classes.
#[test]
fn function_shapes_match_created_objects() {
    let kinds = [
        (FunctionKind::Normal, FunctionShape::Constructor),
        (FunctionKind::Class, FunctionShape::Constructor),
        (FunctionKind::DerivedClass, FunctionShape::Constructor),
        (FunctionKind::Arrow, FunctionShape::Plain),
        (FunctionKind::Method, FunctionShape::Plain),
        (FunctionKind::Initializer, FunctionShape::Plain),
        (FunctionKind::Async, FunctionShape::Async),
        (FunctionKind::AsyncMethod, FunctionShape::Async),
        (FunctionKind::AsyncArrow, FunctionShape::Async),
        (FunctionKind::Generator, FunctionShape::Generator),
        (FunctionKind::GeneratorMethod, FunctionShape::Generator),
        (FunctionKind::AsyncGenerator, FunctionShape::AsyncGenerator),
        (
            FunctionKind::AsyncGeneratorMethod,
            FunctionShape::AsyncGenerator,
        ),
    ];
    let (mut heap, mut budget) = setup();
    let base = ready(CLOSURE.create(&Local, &mut budget, &mut heap, FUNCTION, None)).unwrap();
    let Value::Object(root) = data(&heap, &mut budget, base, "prototype", true, false) else {
        panic!()
    };
    let name = heap.intern_str(&Local, &mut budget, "constructor").unwrap();
    for (index, (kind, shape)) in (10..).zip(kinds) {
        assert_eq!(kind.shape(), shape);
        assert_eq!(kind.is_constructor(), shape == FunctionShape::Constructor);
        assert_eq!(
            kind.is_async(),
            matches!(shape, FunctionShape::Async | FunctionShape::AsyncGenerator)
        );
        assert_eq!(
            kind.is_generator(),
            matches!(
                shape,
                FunctionShape::Generator | FunctionShape::AsyncGenerator
            )
        );
        let (parent, prototype) = match shape {
            FunctionShape::Plain => (Intrinsic::FunctionPrototype, None),
            FunctionShape::Async => (Intrinsic::AsyncFunctionPrototype, None),
            FunctionShape::Constructor => (
                Intrinsic::FunctionPrototype,
                Some(Intrinsic::ObjectPrototype),
            ),
            FunctionShape::Generator => (
                Intrinsic::GeneratorFunctionPrototype,
                Some(Intrinsic::GeneratorPrototype),
            ),
            FunctionShape::AsyncGenerator => (
                Intrinsic::AsyncGeneratorFunctionPrototype,
                Some(Intrinsic::AsyncGeneratorPrototype),
            ),
        };
        let mut parent = heap.intrinsic(parent).unwrap();
        let mut prototype = prototype.map(|id| heap.intrinsic(id).unwrap());
        let heritage = if kind == FunctionKind::DerivedClass {
            parent = base;
            prototype = Some(root);
            Some(Heritage::Constructor { parent, prototype })
        } else {
            None
        };
        let meta = Function {
            kind,
            strict: true,
            ..FUNCTION
        };
        let closure = Closure {
            function: FunctionId(index),
            ..CLOSURE
        };
        let before = heap.slot_count().unwrap();
        let (slots, units) = Closure::capacity(kind);
        ready(heap.reserve(&Local, &mut budget, slots, units)).unwrap();
        let mut batch = heap.batch();
        let object = closure
            .create_with_heritage(&Local, &mut budget, &mut batch, meta, Some(name), heritage)
            .unwrap();
        batch.commit();
        assert!(usize::try_from(heap.slot_count().unwrap() - before).unwrap() <= slots);
        assert_eq!(heap.prototype(object).unwrap(), Some(parent));
        assert_eq!(
            data(&heap, &mut budget, object, "name", false, true),
            Value::String(name)
        );
        if let Some(root) = prototype {
            let Value::Object(own) = data(
                &heap,
                &mut budget,
                object,
                "prototype",
                !kind.is_class(),
                false,
            ) else {
                panic!()
            };
            assert_eq!(heap.prototype(own).unwrap(), Some(root));
        } else {
            assert!(get(&heap, &mut budget, object, "prototype").is_none());
        }
    }
}
