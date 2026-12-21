#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bigint_store::BigInts;
use jillclimb_binary::ElementType;
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::Buffers;
use jillclimb_call::ErrorKind;
use jillclimb_heap::Heap;
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Policy, Resource};
use jillclimb_property::{Change, Partial};
use jillclimb_typed_array::Buffer;
use jillclimb_typed_index::Index;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::Views;

fn check(policy: &Policy, run: impl FnOnce(Views<'_, Local>, ObjectId)) {
    check_views(policy, false, run)
}

fn check_views(policy: &Policy, roots: bool, run: impl FnOnce(Views<'_, Local>, ObjectId)) {
    let mut budget = Budget::new(policy);
    let mut heap = Heap::new();
    let mut buffers = Buffers::new();
    let mut integers = BigInts::new();
    let shape = Buffer::new(16, Some(24)).unwrap();
    if roots {
        use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
        let count = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        ready(heap.reserve(&Local, &mut budget, count, 0)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
    }
    ready(heap.reserve(&Local, &mut budget, 10, 64)).unwrap();
    let prepared = ready(buffers.prepare(&Local, &mut budget, shape)).unwrap();
    let buffer = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
    run(
        Views {
            host: &Local,
            budget: &mut budget,
            heap: &mut heap,
            buffers: &mut buffers,
            integers: &mut integers,
        },
        buffer,
    );
}

fn object(
    state: &mut Views<'_, Local>,
    buffer: ObjectId,
    element: ElementType,
    length: Option<usize>,
) -> ObjectId {
    ready(state.heap.create_buffer_alias(
        &Local,
        state.budget,
        state.buffers,
        buffer,
        jillclimb_heap::BufferAlias::Elements {
            element,
            byte_offset: 8,
            length,
        },
        None,
    ))
    .unwrap()
    .unwrap()
}

/// Shrink, regrowth and detachment affect existing aliases immediately.
#[test]
fn fresh_witnesses() {
    check(&Policy::default(), |mut state, b| {
        let bytes = object(&mut state, b, ElementType::Uint8, None);
        let ints = object(&mut state, b, ElementType::Int32, Some(2));
        let zero = Index::At(0);
        state.set(ints, zero, Value::Number(-256.0)).unwrap();
        assert_eq!(
            ready(state.get(bytes, Index::At(1))).unwrap(),
            Some(Value::Number(255.0))
        );
        state.set(bytes, zero, Value::Number(260.0)).unwrap();
        assert_eq!(
            ready(state.get(ints, zero)).unwrap(),
            Some(Value::Number(-252.0))
        );
        let backing = state.indexed(bytes).unwrap().backing;
        ready(state.buffers.resize(
            &Local,
            state.budget,
            backing.id,
            backing.shape.resized(14).unwrap(),
        ))
        .unwrap();
        assert!(!state.has(ints, zero).unwrap());
        assert_eq!(ready(state.get(ints, zero)).unwrap(), None);
        assert!(state.has(bytes, Index::At(5)).unwrap());
        assert!(!state.has(bytes, Index::At(6)).unwrap());
        ready(state.buffers.resize(
            &Local,
            state.budget,
            backing.id,
            backing.shape.resized(24).unwrap(),
        ))
        .unwrap();
        assert!(state.has(ints, zero).unwrap());
        assert!(state.has(bytes, Index::At(15)).unwrap());
        state
            .buffers
            .detach(&Local, state.budget, backing.id)
            .unwrap();
        assert!(!state.has(bytes, zero).unwrap());
        assert_eq!(ready(state.get(ints, zero)).unwrap(), None);
    });
}

/// Missing elements are converted on direct Set, but rejected before conversion on Define.
#[test]
fn missing_elements() {
    for policy in [Policy::default(), Policy::permissive()] {
        check(&policy, |mut state, b| {
            let big = object(&mut state, b, ElementType::BigInt64, None);
            let n = Value::Number(1.0);
            for index in [Index::Invalid, Index::At(1), Index::At(usize::MAX)] {
                assert!(!state.has(big, index).unwrap());
                assert_eq!(ready(state.get(big, index)).unwrap(), None);
                assert!(matches!(
                    state.set(big, index, n),
                    Err(Failure::Guest(ErrorKind::Type))
                ));
                assert!(!state.define(big, index, Partial::value(n)).unwrap());
            }
        });
    }
}

/// Contradictory attributes and accessors cannot replace a typed element.
#[test]
fn descriptors() {
    check(&Policy::default(), |mut state, b| {
        let a = object(&mut state, b, ElementType::Int8, None);
        let index = Index::At(0);
        let value = Partial::value(Value::Number(255.0));
        for partial in [
            Partial {
                configurable: Some(false),
                ..value
            },
            Partial {
                enumerable: Some(false),
                ..value
            },
            Partial {
                change: Change::Getter(None),
                ..value
            },
            Partial {
                change: Change::Writable(false),
                ..value
            },
        ] {
            assert!(!state.define(a, index, partial).unwrap());
        }
        assert!(state.define(a, index, Partial::default()).unwrap());
        assert!(state.define(a, index, value).unwrap());
        assert_eq!(
            ready(state.get(a, index)).unwrap(),
            Some(Value::Number(-1.0))
        );
    });
}

/// A large decimal write uses no temporary heap integer. Signed and unsigned
/// reads of the same bytes produce distinct, interned integers.
#[test]
fn bigint_aliases() {
    check(&Policy::default(), |mut state, b| {
        let signed = object(&mut state, b, ElementType::BigInt64, None);
        let unsigned = object(&mut state, b, ElementType::BigUint64, None);
        let key = Index::At(0);
        let text = state
            .heap
            .intern_str(&Local, state.budget, "-18446744073709551617")
            .unwrap();
        let before = state.budget.used(Resource::MemoryBytes);
        state.set(signed, key, Value::String(text)).unwrap();
        assert_eq!(state.budget.used(Resource::MemoryBytes), before);
        let negative = ready(
            state
                .integers
                .intern64(&Local, state.budget, u64::MAX, true),
        )
        .unwrap();
        let positive = ready(
            state
                .integers
                .intern64(&Local, state.budget, u64::MAX, false),
        )
        .unwrap();
        assert_ne!(negative, positive);
        assert_eq!(
            ready(state.get(signed, key)).unwrap(),
            Some(Value::BigInt(negative))
        );
        assert_eq!(
            ready(state.get(unsigned, key)).unwrap(),
            Some(Value::BigInt(positive))
        );
    });
}

/// Immutable definitions require exact `SameValue`, including the sign
/// of zero. The signed and unsigned views agree only on their bits.
#[test]
fn immutable_descriptors() {
    for policy in [Policy::default(), Policy::permissive()] {
        check(&policy, |mut state, b| {
            let float = object(&mut state, b, ElementType::Float64, None);
            let index = Index::At(0);
            state.set(float, index, Value::Number(-0.0)).unwrap();
            let src = state.indexed(float).unwrap().backing;
            let plan = state
                .buffers
                .transfer(
                    &Local,
                    src.id,
                    Some(16),
                    jillclimb_typed_array::Transfer::Immutable,
                )
                .unwrap();
            let backing = ready(plan.prepare(state.budget)).unwrap();
            let buffer = ready(state.heap.publish_buffer(backing, None, None)).unwrap();
            let id = object(&mut state, buffer, ElementType::Float64, None);
            let same = Partial::value(Value::Number(-0.0));
            assert!(state.define(id, index, same).unwrap());
            for invalid in [
                Partial {
                    configurable: Some(true),
                    ..same
                },
                Partial {
                    enumerable: Some(false),
                    ..same
                },
                Partial::value(Value::Number(0.0)),
                Partial::value(Value::Object(b)),
            ] {
                assert!(!state.define(id, index, invalid).unwrap());
            }
            let signed = object(&mut state, buffer, ElementType::BigInt64, None);
            let unsigned = object(&mut state, buffer, ElementType::BigUint64, None);
            let value = ready(state.get(signed, index)).unwrap().unwrap();
            let before = state.budget.used(Resource::MemoryBytes);
            assert!(state.define(signed, index, Partial::value(value)).unwrap());
            assert!(
                !state
                    .define(unsigned, index, Partial::value(value))
                    .unwrap()
            );
            assert_eq!(state.budget.used(Resource::MemoryBytes), before);
            assert!(matches!(
                state.set(id, index, Value::Null),
                Err(Failure::Guest(ErrorKind::Type))
            ));
        });
    }
}

/// A descriptor getter must return to its original view even when a peer
/// heap uses identical object and buffer indices.
#[test]
fn reflected_getter_keeps_its_heap() {
    use jillclimb_call::{Call, CallStep};
    use jillclimb_heap::ObjectKind;
    use jillclimb_intrinsic::{Builtin, ReflectMethod};
    use jillclimb_policy::Fault;
    use jillclimb_property::{Descriptor, Kind};
    use jillclimb_value::PropertyKey;
    use jillclimb_view_reflect::{Target, resume};

    let setup = |state: &mut Views<'_, Local>, buffer| {
        let bytes = object(state, buffer, ElementType::Uint8, None);
        let heap = &mut state.heap;
        let budget = &mut state.budget;
        let attrs = heap
            .create_object(&Local, budget, ObjectKind::Ordinary, None)
            .unwrap();
        let kind = ObjectKind::Builtin(Builtin::Reflect(ReflectMethod::Get));
        let getter = heap.create_object(&Local, budget, kind, None).unwrap();
        let name = PropertyKey::String(heap.intern_str(&Local, budget, "value").unwrap());
        let descriptor = Descriptor {
            configurable: true,
            enumerable: true,
            kind: Kind::Accessor {
                get: Some(getter),
                set: None,
            },
        };
        assert!(
            heap.define(&Local, budget, attrs, name, descriptor.into())
                .unwrap()
        );
        (bytes, attrs)
    };
    let policy = Policy::default();
    check(&policy, |mut state, buffer| {
        let (bytes, attrs) = setup(&mut state, buffer);
        let call = Call {
            receiver: Value::Undefined,
            args: &[
                Value::Object(bytes),
                Value::Number(0.0),
                Value::Object(attrs),
            ],
            new_target: None,
        };
        let method = Builtin::Reflect(ReflectMethod::DefineProperty);
        let target = Target::select(&mut state, method, call).unwrap().unwrap();
        let CallStep::Call { resume: next, .. } = ready(target.begin()).unwrap() else {
            unreachable!()
        };
        let seven = Value::Number(7.0);
        check(&policy, |mut peer, buffer| {
            assert_eq!(setup(&mut peer, buffer), (bytes, attrs));
            let fuel = peer.budget.used(Resource::Fuel);
            for result in [Ok(seven), Err(seven)] {
                assert!(matches!(
                    ready(resume(&mut peer, next, result)),
                    Err(Fault::InvalidState)
                ));
            }
            assert_eq!(peer.budget.used(Resource::Fuel), fuel);
            assert_eq!(
                ready(peer.get(bytes, Index::At(0))).unwrap(),
                Some(Value::Number(0.0))
            );
        });
        ready(resume(&mut state, next, Ok(seven))).unwrap();
        assert_eq!(ready(state.get(bytes, Index::At(0))).unwrap(), Some(seven));
    });
}

fn setup_write(state: &mut Views<'_, Local>, buffer: ObjectId) -> (ObjectId, Value) {
    use jillclimb_heap::ObjectKind;
    use jillclimb_intrinsic::{Builtin, ReflectMethod, WellKnownSymbol};
    use jillclimb_property::Descriptor;
    use jillclimb_value::PropertyKey;

    let bytes = object(state, buffer, ElementType::Uint8, None);
    let heap = &mut state.heap;
    let budget = &mut state.budget;
    let symbol = heap
        .create_well_known(&Local, budget, WellKnownSymbol::ToPrimitive)
        .unwrap();
    let operand = heap
        .create_object(&Local, budget, ObjectKind::Ordinary, None)
        .unwrap();
    let kind = ObjectKind::Builtin(Builtin::Reflect(ReflectMethod::Get));
    let method = heap.create_object(&Local, budget, kind, None).unwrap();
    let hook = Descriptor::data(Value::Object(method));
    let key = PropertyKey::Symbol(symbol);
    assert!(
        heap.define(&Local, budget, operand, key, hook.into())
            .unwrap()
    );
    (bytes, Value::Object(operand))
}

/// An indexed reference cannot redirect a key or value conversion to a peer.
#[test]
fn converted_write_keeps_its_heap() {
    use jillclimb_access_vm::Action;
    use jillclimb_call::CallStep;
    use jillclimb_policy::Fault;
    use jillclimb_view_reference::{begin, resume};

    let policy = Policy::default();
    check_views(&policy, true, |mut state, buffer| {
        let (bytes, operand) = setup_write(&mut state, buffer);
        check_views(&policy, true, |mut peer, buffer| {
            assert_eq!(setup_write(&mut peer, buffer), (bytes, operand));
            let zero = Value::Number(0.0);
            let seven = Value::Number(7.0);
            let nine = Value::Number(9.0);
            for (key, value, reply, expected) in
                [(operand, seven, zero, seven), (zero, operand, nine, nine)]
            {
                let action = Action::Set {
                    value,
                    strict: true,
                };
                let step = ready(begin(&mut state, Value::Object(bytes), key, action)).unwrap();
                let CallStep::Call { resume: next, .. } = step else {
                    unreachable!()
                };
                let fuel = peer.budget.used(Resource::Fuel);
                for result in [Ok(reply), Err(reply)] {
                    assert!(matches!(
                        ready(resume(&mut peer, next, result)),
                        Err(Fault::InvalidState)
                    ));
                }
                assert_eq!(peer.budget.used(Resource::Fuel), fuel);
                assert_eq!(ready(peer.get(bytes, Index::At(0))).unwrap(), Some(zero));
                ready(resume(&mut state, next, Ok(reply))).unwrap();
                assert_eq!(
                    ready(state.get(bytes, Index::At(0))).unwrap(),
                    Some(expected)
                );
            }
        });
    });
}

/// A key callback can consume an integer even when the elements are numbers.
#[test]
fn property_callback_keeps_the_integer_table() {
    use jillclimb_access_vm::Action;
    use jillclimb_call::CallStep;
    use jillclimb_policy::Fault;
    use jillclimb_view_reference::{begin, resume};

    let zero = Value::Number(0.0);
    let seven = Value::Number(7.0);
    check_views(&Policy::default(), true, |mut state, buffer| {
        let (bytes, operand) = setup_write(&mut state, buffer);
        let wide = object(&mut state, buffer, ElementType::BigInt64, None);
        let mut peer = BigInts::new();
        let mut pair = |value, other| {
            let id = ready(state.integers.intern64(&Local, state.budget, value, true)).unwrap();
            let peer_id = ready(peer.intern64(&Local, state.budget, other, true)).unwrap();
            assert_eq!(id.index(), peer_id.index());
            assert_ne!(id, peer_id);
            Value::BigInt(id)
        };
        let bigint = pair(7, 19);
        let index = pair(1, 2);
        for (target, key, value, reply, slot) in [
            (wide, operand, bigint, zero, 0),
            (wide, zero, operand, bigint, 0),
            (bytes, operand, seven, index, 1),
        ] {
            state.set(bytes, Index::At(0), zero).unwrap();
            let action = Action::Set {
                value,
                strict: true,
            };
            let step = ready(begin(&mut state, Value::Object(target), key, action)).unwrap();
            let CallStep::Call { resume: next, .. } = step else {
                unreachable!()
            };
            core::mem::swap(state.integers, &mut peer);
            let fuel = state.budget.used(Resource::Fuel);
            for result in [Ok(reply), Err(reply)] {
                assert!(matches!(
                    ready(resume(&mut state, next, result)),
                    Err(Fault::InvalidState)
                ));
            }
            assert_eq!(state.budget.used(Resource::Fuel), fuel);
            for i in 0..3 {
                assert_eq!(ready(state.get(bytes, Index::At(i))).unwrap(), Some(zero));
            }
            core::mem::swap(state.integers, &mut peer);
            ready(resume(&mut state, next, Ok(reply))).unwrap();
            assert_eq!(
                ready(state.get(bytes, Index::At(slot))).unwrap(),
                Some(seven)
            );
        }
    });
}

/// Index conversion cannot make the saved search value name a peer's 19n
/// instead of 7n, even when both tables belong to the same payer.
#[test]
fn converted_search_keeps_its_integer_table() {
    use jillclimb_call::{BuiltinStep, Call, CallStep};
    use jillclimb_intrinsic::TypedArrayMethod;
    use jillclimb_policy::Fault;
    use jillclimb_typed_arguments::Arguments;

    check_views(&Policy::default(), true, |mut state, buffer| {
        let (_, operand) = setup_write(&mut state, buffer);
        let wide = object(&mut state, buffer, ElementType::BigInt64, None);
        let mut peer = BigInts::new();
        let id = ready(state.integers.intern64(&Local, state.budget, 7, true)).unwrap();
        let peer_id = ready(peer.intern64(&Local, state.budget, 19, true)).unwrap();
        assert_eq!(id.index(), peer_id.index());
        assert_ne!(id, peer_id);
        let wanted = Value::BigInt(id);
        state.set(wide, Index::At(0), wanted).unwrap();
        let call = Call {
            receiver: Value::Object(wide),
            new_target: None,
            args: &[wanted, operand],
        };
        let search = Arguments::select(TypedArrayMethod::IndexOf, call).unwrap();
        let CallStep::Call { resume, .. } = ready(search.begin(&mut state)).unwrap() else {
            panic!()
        };
        let zero = Value::Number(0.0);
        core::mem::swap(state.integers, &mut peer);
        let fuel = state.budget.used(Resource::Fuel);
        for reply in [Ok(zero), Err(wanted)] {
            let step = ready(resume.resume(&mut state, reply));
            assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
        }
        assert_eq!(state.budget.used(Resource::Fuel), fuel);
        core::mem::swap(state.integers, &mut peer);
        let CallStep::Complete(BuiltinStep::Return(index)) =
            ready(resume.resume(&mut state, Ok(zero))).unwrap()
        else {
            panic!()
        };
        assert_eq!(index, zero);
    });
}

/// A peer cannot pay the entry charge and observe a funded typed receiver.
#[test]
fn indexed_access_requires_its_heap_payer() {
    use jillclimb_call::Call;
    use jillclimb_policy::Fault;

    let policy = Policy::default();
    check(&policy, |mut views, buffer| {
        let target = object(&mut views, buffer, ElementType::Uint8, Some(1));
        let call = Call {
            receiver: Value::Object(target),
            new_target: None,
            args: &[],
        };
        let mut peer = Budget::new(&policy);
        let mut wrong = Views {
            host: views.host,
            budget: &mut peer,
            heap: views.heap,
            buffers: views.buffers,
            integers: views.integers,
        };
        let index = Index::At(0);
        let value = Value::Number(7.0);
        assert!(matches!(wrong.has(target, index), Err(Fault::InvalidState)));
        assert!(matches!(
            ready(wrong.get(target, index)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            ready(wrong.describe(target, index)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            wrong.prepare_define(target, index, Partial::value(value)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            wrong.set(target, index, value),
            Err(Failure::Fault(Fault::InvalidState))
        ));
        let result = wrong.receiver(call);
        assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
        assert_eq!(peer.used(Resource::Fuel), 0);
        let (id, len) = views.receiver(call).unwrap().unwrap();
        assert_eq!((id, len.get()), (target, 1));
        assert_eq!(
            ready(views.get(target, index)).unwrap(),
            Some(Value::Number(0.0))
        );
        views.set(target, index, value).unwrap();
        assert_eq!(ready(views.get(target, index)).unwrap(), Some(value));
    });
}

/// Matching positions in a second heap cannot consume a virtual key.
#[test]
fn virtual_keys_keep_their_owner() {
    use jillclimb_policy::Fault;

    let policy = Policy::default();
    check(&policy, |mut views, buffer| {
        let id = object(&mut views, buffer, ElementType::Uint8, Some(1));
        let (count, mut keys) = ready(views.heap.typed_keys(
            &Local,
            views.budget,
            id,
            views.buffers,
        ))
        .unwrap();
        assert_eq!(count, 1);
        check(&policy, |mut peer, other| {
            assert_eq!(object(&mut peer, other, ElementType::Uint8, Some(1)), id);
            let fuel = peer.budget.used(Resource::Fuel);
            assert!(matches!(
                ready(keys.next(&Local, peer.budget, peer.heap)),
                Err(Fault::InvalidState)
            ));
            assert!(matches!(
                ready(keys.next(&Local, peer.budget, views.heap)),
                Err(Fault::InvalidState)
            ));
            assert_eq!(peer.budget.used(Resource::Fuel), fuel);
        });
        let (index, _) = ready(keys.next(&Local, views.budget, views.heap))
            .unwrap()
            .unwrap();
        assert_eq!(index.get(), 0);
        assert!(
            ready(keys.next(&Local, views.budget, views.heap))
                .unwrap()
                .is_none()
        );
    });
}

/// A two-digit key needs storage even when its predecessors were immediate.
#[test]
fn virtual_key_allocation_failure_can_retry_the_same_index() {
    use jillclimb_heap::BufferAlias;
    use jillclimb_policy::Fault;

    const FIRST_ALLOCATED: u32 = 10;
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let mut buffers = Buffers::new();
    let shape = Buffer::new(11, None).unwrap();
    let prepared = ready(buffers.prepare(&Local, &mut budget, shape)).unwrap();
    let buffer = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
    let alias = BufferAlias::Elements {
        element: ElementType::Uint8,
        byte_offset: 0,
        length: None,
    };
    let id = ready(heap.create_buffer_alias(&Local, &mut budget, &buffers, buffer, alias, None))
        .unwrap()
        .unwrap();
    let (_, mut keys) = ready(heap.typed_keys(&Local, &mut budget, id, &buffers)).unwrap();
    for i in 0..FIRST_ALLOCATED {
        let (index, _) = ready(keys.next(&Local, &mut budget, &mut heap))
            .unwrap()
            .unwrap();
        assert_eq!(index.get(), i);
    }
    assert!(matches!(
        ready(keys.next(&Local, &mut budget, &mut heap)),
        Err(Fault::Capacity)
    ));
    ready(heap.reserve(&Local, &mut budget, 1, 2)).unwrap();
    let (index, _) = ready(keys.next(&Local, &mut budget, &mut heap))
        .unwrap()
        .unwrap();
    assert_eq!(index.get(), FIRST_ALLOCATED);
    assert!(
        ready(keys.next(&Local, &mut budget, &mut heap))
            .unwrap()
            .is_none()
    );
}

/// Element equality must not read an integer table funded by another budget.
#[test]
fn integer_comparison_requires_its_table_payer() {
    use jillclimb_binary::Numeric;
    use jillclimb_policy::Fault;

    let policy = Policy::default();
    check(&policy, |views, _| {
        let mut peer = Budget::new(&policy);
        let mut integers = BigInts::new();
        let id = ready(integers.intern_i128(&Local, &mut peer, -9)).unwrap();
        let wrong = Views {
            host: views.host,
            budget: views.budget,
            heap: views.heap,
            buffers: views.buffers,
            integers: &mut integers,
        };
        for n in [-9, -8] {
            assert!(matches!(
                wrong.same_value(Numeric::BigInt64(n), Value::BigInt(id)),
                Err(Fault::InvalidState)
            ));
        }
        let id = ready(views.integers.intern_i128(&Local, views.budget, -9)).unwrap();
        for n in [-9, -8] {
            assert_eq!(
                views
                    .same_value(Numeric::BigInt64(n), Value::BigInt(id))
                    .unwrap(),
                n == -9
            );
        }
    });
}

/// A foreign integer must not select a local element or spend local fuel.
#[test]
fn integer_index_requires_its_table_payer() {
    use jillclimb_policy::Fault;
    use jillclimb_view_reference::index;

    let policy = Policy::default();
    check(&policy, |mut views, _| {
        let mut peer = Budget::new(&policy);
        let mut integers = BigInts::new();
        let id = ready(integers.intern_i128(&Local, &mut peer, 3)).unwrap();
        let fuel = views.budget.used(Resource::Fuel);
        let mut wrong = Views {
            host: views.host,
            budget: views.budget,
            heap: views.heap,
            buffers: views.buffers,
            integers: &mut integers,
        };
        assert!(matches!(
            index(&mut wrong, Value::BigInt(id)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(views.budget.used(Resource::Fuel), fuel);
        let id = ready(views.integers.intern_i128(&Local, views.budget, 3)).unwrap();
        assert_eq!(
            index(&mut views, Value::BigInt(id)).unwrap(),
            Some(Index::At(3))
        );
    });
}
