#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_array_species::{Resume, array_create, begin, resume};
use jillclimb_bootstrap::initialize;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind, Source};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

fn complete(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(done) = step else {
        panic!("unexpected {step:?}")
    };
    done
}

fn object(step: BuiltinStep) -> ObjectId {
    let BuiltinStep::Return(Value::Object(id)) = step else {
        panic!("unexpected {step:?}")
    };
    id
}

fn constructor(heap: &Heap<Local>, budget: &mut Budget) -> PropertyKey {
    PropertyKey::String(
        heap.find(&Local, budget, &b"constructor".map(u16::from))
            .unwrap()
            .unwrap(),
    )
}

/// Ordinary receivers ignore their constructor. A null constructor on an
/// Array throws, while a null species returns an intrinsic Array.
#[test]
fn species_selection() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 12, 0)).unwrap();
    let array = object(ready(array_create(&Local, &mut budget, &mut heap, 3, None)).unwrap());
    let ordinary = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let key = constructor(&heap, &mut budget);
    let species = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
    let pristine = object(complete(
        ready(begin(&Local, &mut budget, &mut heap, array, 0)).unwrap(),
    ));
    assert_eq!(
        heap.kind(pristine).unwrap(),
        ObjectKind::Array {
            length: 0,
            writable: true
        }
    );
    for id in [array, ordinary] {
        assert!(
            heap.define(
                &Local,
                &mut budget,
                id,
                key,
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
        );
    }
    assert_eq!(
        complete(ready(begin(&Local, &mut budget, &mut heap, array, 2)).unwrap()),
        BuiltinStep::Error(ErrorKind::Type)
    );
    assert_eq!(
        complete(ready(begin(&Local, &mut budget, &mut heap, ordinary, 1 << 32)).unwrap()),
        BuiltinStep::Error(ErrorKind::Range)
    );
    assert!(
        heap.define(
            &Local,
            &mut budget,
            array,
            key,
            Descriptor::data(Value::Object(ordinary)).into()
        )
        .unwrap()
    );
    assert!(
        heap.define(
            &Local,
            &mut budget,
            ordinary,
            species,
            Descriptor::data(Value::Null).into()
        )
        .unwrap()
    );
    let fresh = object(complete(
        ready(begin(&Local, &mut budget, &mut heap, array, 2)).unwrap(),
    ));
    assert_eq!(
        heap.kind(fresh).unwrap(),
        ObjectKind::Array {
            length: 2,
            writable: true
        }
    );
    assert_ne!(fresh, array);
    assert_eq!(
        heap.prototype(fresh).unwrap(),
        Some(heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
    );
}

/// Reusing a slot cannot turn a stale constructor reply into a different object.
#[test]
fn collected_reply() {
    use jillclimb_gc::{Gc, GcSlot, Space};

    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 5, 0)).unwrap();
    let array = object(ready(array_create(&Local, &mut budget, &mut heap, 0, None)).unwrap());
    let ctor = heap.intrinsic(Intrinsic::Object).unwrap();
    let species = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
    let key = constructor(&heap, &mut budget);
    for (id, key) in [(array, key), (ctor, species)] {
        let value = Descriptor::data(Value::Object(ctor));
        assert!(
            heap.define(&Local, &mut budget, id, key, value.into())
                .unwrap()
        );
    }
    let step = ready(begin(&Local, &mut budget, &mut heap, array, 4)).unwrap();
    let CallStep::Forward {
        resume: pending, ..
    } = step
    else {
        panic!("expected custom constructor");
    };
    // Compaction can replace a valid returned object with another at
    // the same index. Only a new call may accept the replacement.
    let returned = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let live = object(ready(array_create(&Local, &mut budget, &mut heap, 37, None)).unwrap());
    let count = heap.slot_count().unwrap();
    let mut slots = vec![GcSlot::default(); count as usize];
    let mut gc = Gc::new(&mut slots, [count as usize, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    let trace = heap.gc_roots(&mut gc).unwrap();
    for index in 0..count {
        if index != returned.index() {
            gc.index(Space::Heap, index).unwrap();
        }
    }
    while let Some((space, index)) = gc.pop().unwrap() {
        assert!(space == Space::Heap);
        trace.visit(index, &mut gc).unwrap();
    }
    gc.plan().unwrap();
    trace.compact(&mut gc, &mut budget).unwrap();
    assert_eq!(
        gc.index(Space::Heap, live.index()).unwrap(),
        returned.index()
    );
    let reply = Ok(Value::Object(returned));
    let spent = budget.used(Resource::Fuel);
    let stale = ready(resume(&Local, &mut budget, &mut heap, pending, reply));
    assert!(matches!(stale, Err(Fault::InvalidState)), "{stale:?}");
    assert_eq!(budget.used(Resource::Fuel), spent);
    let step = ready(begin(&Local, &mut budget, &mut heap, array, 4)).unwrap();
    let CallStep::Forward {
        resume: current, ..
    } = step
    else {
        panic!("expected custom constructor after collection");
    };
    let step = ready(resume(&Local, &mut budget, &mut heap, current, reply)).unwrap();
    assert_eq!(object(complete(step)), returned);
}

/// Only a direct foreign intrinsic constructor bypasses its species
/// getter. An explicitly chosen foreign species still constructs there.
#[test]
fn foreign_species() {
    use core::num::NonZeroU32;
    use jillclimb_value::RealmId;

    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let (slots, units) = jillclimb_bootstrap::additional_capacity().unwrap();
    ready(heap.reserve(&Local, &mut budget, slots, units)).unwrap();
    let batch =
        jillclimb_bootstrap::populate(&Local, &mut budget, heap.batch(), NonZeroU32::MIN).unwrap();
    batch.commit();
    let array = object(ready(array_create(&Local, &mut budget, &mut heap, 0, None)).unwrap());
    let foreign = heap.intrinsic(Intrinsic::Array).unwrap();
    let species = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
    let forbidden = Descriptor {
        kind: Kind::Accessor {
            get: Some(heap.intrinsic(Intrinsic::ThrowTypeError).unwrap()),
            set: None,
        },
        ..Descriptor::data(Value::Null)
    };
    assert!(
        heap.define(&Local, &mut budget, foreign, species, forbidden.into())
            .unwrap()
    );
    heap.enter_realm(RealmId::PRIMARY).unwrap();
    let result = object(complete(
        ready(begin(&Local, &mut budget, &mut heap, array, 4)).unwrap(),
    ));
    assert_eq!(
        heap.prototype(result).unwrap(),
        Some(heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
    );
    ready(heap.reserve(&Local, &mut budget, 3, 0)).unwrap();
    let owner = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let key = constructor(&heap, &mut budget);
    assert!(
        heap.define(
            &Local,
            &mut budget,
            array,
            key,
            Descriptor::data(Value::Object(owner)).into()
        )
        .unwrap()
    );
    assert!(
        heap.define(
            &Local,
            &mut budget,
            owner,
            species,
            Descriptor::data(Value::Object(foreign)).into()
        )
        .unwrap()
    );
    let step = ready(begin(&Local, &mut budget, &mut heap, array, 4)).unwrap();
    assert!(
        matches!(step, CallStep::Forward { callee, new_target, .. } if callee == foreign && new_target == Some(foreign))
    );
}

/// Constructor and species getters receive their respective owner. Custom
/// construction receives one full Number length and preserves thrown values.
#[test]
fn resumption() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 10, 0)).unwrap();
    let array = object(ready(array_create(&Local, &mut budget, &mut heap, 0, None)).unwrap());
    let owner = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let ctor = heap.intrinsic(Intrinsic::Object).unwrap();
    let getter = Descriptor {
        kind: Kind::Accessor {
            get: Some(ctor),
            set: None,
        },
        ..Descriptor::data(Value::Null)
    };
    let key = constructor(&heap, &mut budget);
    let species = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
    assert!(
        heap.define(&Local, &mut budget, array, key, getter.into())
            .unwrap()
    );
    let mut step = ready(begin(&Local, &mut budget, &mut heap, array, (1 << 32) + 1)).unwrap();
    // The first getter can install or change the second.
    assert!(
        heap.define(&Local, &mut budget, owner, species, getter.into())
            .unwrap()
    );
    // Identical local IDs and a shared payer cannot redirect either getter
    // or the resulting constructor to a peer with a different species.
    let mut peer = ready(heap.duplicate(&Local, &mut budget)).unwrap();
    let other = peer.intrinsic(Intrinsic::Function).unwrap();
    assert!(
        peer.define(
            &Local,
            &mut budget,
            owner,
            species,
            Descriptor::data(Value::Object(other)).into()
        )
        .unwrap()
    );
    for (target, returns) in [(array, owner), (owner, ctor)] {
        let CallStep::Call {
            callee,
            receiver,
            args: Arguments::None,
            resume: request,
        } = step
        else {
            panic!("unexpected {step:?}")
        };
        assert_eq!(callee, ctor);
        assert_eq!(receiver, Value::Object(target));
        let spent = budget.used(Resource::Fuel);
        let foreign = ready(resume(
            &Local,
            &mut budget,
            &mut peer,
            request,
            Ok(Value::Object(returns)),
        ));
        assert!(matches!(foreign, Err(Fault::InvalidState)), "{foreign:?}");
        assert_eq!(budget.used(Resource::Fuel), spent);
        let error = Value::Object(array);
        assert_eq!(
            complete(ready(resume(&Local, &mut budget, &mut heap, request, Err(error))).unwrap()),
            BuiltinStep::Throw(error)
        );
        step = ready(resume(
            &Local,
            &mut budget,
            &mut heap,
            request,
            Ok(Value::Object(returns)),
        ))
        .unwrap();
    }
    let CallStep::Forward {
        callee,
        new_target,
        args: Source::Values(args),
        resume: request,
        ..
    } = step
    else {
        panic!("unexpected {step:?}")
    };
    assert_eq!(callee, ctor);
    assert_eq!(new_target, Some(ctor));
    assert_eq!(args.as_ref(), [Value::Number(4_294_967_297.0)]);
    let spent = budget.used(Resource::Fuel);
    for reply in [Err(Value::Object(array)), Ok(Value::Object(owner))] {
        assert!(matches!(
            ready(resume(&Local, &mut budget, &mut peer, request, reply)),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(budget.used(Resource::Fuel), spent);
    assert_eq!(
        object(complete(
            ready(resume(
                &Local,
                &mut budget,
                &mut heap,
                request,
                Ok(Value::Object(owner))
            ))
            .unwrap()
        )),
        owner
    );
    // A foreign account cannot continue construction, even on a throw.
    let mut foreign = Budget::new(&Policy::default());
    assert!(matches!(
        ready(resume(
            &Local,
            &mut foreign,
            &mut heap,
            request,
            Err(Value::Null)
        )),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        ready(begin(&Local, &mut foreign, &mut heap, array, 1)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(foreign.used(Resource::Fuel), 0);
    // A valid continuation must still honor its issuing account's limit.
    let Limit::Finite(max) = budget.policy().limit(Resource::Fuel) else {
        panic!("expected a bounded meter");
    };
    let remaining = max - budget.used(Resource::Fuel);
    budget.charge(&Local, Resource::Fuel, remaining).unwrap();
    assert!(matches!(
        ready(resume(
            &Local,
            &mut budget,
            &mut heap,
            request,
            Err(Value::Null)
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// A proxy around an array intercepts its constructor read. A proxy
/// returned for that constructor intercepts the separate species read.
#[test]
fn proxy_reads() {
    use jillclimb_heap::{ProxyKind, ProxySlots};
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 8, 0)).unwrap();
    let target = object(ready(array_create(&Local, &mut budget, &mut heap, 1, None)).unwrap());
    let handler = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let (proxy, revoker) = heap
        .create_revocable_proxy(
            &Local,
            &mut budget,
            ProxyKind::Object,
            ProxySlots { target, handler },
            None,
        )
        .unwrap();
    let PropertyKey::String(ctor) = constructor(&heap, &mut budget) else {
        panic!()
    };
    let species = Value::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
    let mut step = ready(begin(&Local, &mut budget, &mut heap, proxy, 3)).unwrap();
    let source = Value::Object(proxy);
    for (key, read) in [(Value::String(ctor), source), (species, Value::Null)] {
        let CallStep::Call {
            callee,
            args,
            resume: next,
            ..
        } = step
        else {
            panic!("unexpected {step:?}")
        };
        assert_eq!(callee, heap.intrinsic(Intrinsic::ReflectGet).unwrap());
        assert_eq!(args.as_ref(), [source, key, source]);
        step = ready(resume(&Local, &mut budget, &mut heap, next, Ok(read))).unwrap();
    }
    let array = object(complete(step));
    assert!(matches!(
        heap.kind(array).unwrap(),
        ObjectKind::Array { length: 3, .. }
    ));
    heap.revoke_proxy(&Local, &mut budget, revoker).unwrap();
    assert_eq!(
        complete(ready(begin(&Local, &mut budget, &mut heap, proxy, 1)).unwrap()),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// A revoked constructor inside a bound chain throws before an own species
/// getter runs. A callable without [[Construct]] still runs that getter.
#[test]
fn revoked_bound_constructor() {
    use jillclimb_heap::{ProxyKind, ProxySlots};
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let array = object(ready(array_create(&Local, &mut budget, &mut heap, 1, None)).unwrap());
    let key = constructor(&heap, &mut budget);
    let species = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
    let handler = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    let getter = heap.intrinsic(Intrinsic::Object).unwrap();
    for (kind, target) in [
        (ProxyKind::Constructor, getter),
        (
            ProxyKind::Function,
            heap.intrinsic(Intrinsic::ReflectGet).unwrap(),
        ),
    ] {
        ready(heap.reserve(&Local, &mut budget, 8, 0)).unwrap();
        let (proxy, revoker) = heap
            .create_revocable_proxy(
                &Local,
                &mut budget,
                kind,
                ProxySlots { target, handler },
                None,
            )
            .unwrap();
        let bound = heap
            .create_bound_function(&Local, &mut budget, proxy, None, Value::Null, &[])
            .unwrap();
        let bound = heap
            .create_bound_function(&Local, &mut budget, bound, None, Value::Null, &[])
            .unwrap();
        let descriptor = Descriptor {
            kind: Kind::Accessor {
                get: Some(getter),
                set: None,
            },
            ..Descriptor::data(Value::Null)
        };
        assert!(
            heap.define(&Local, &mut budget, bound, species, descriptor.into())
                .unwrap()
        );
        assert!(
            heap.define(
                &Local,
                &mut budget,
                array,
                key,
                Descriptor::data(Value::Object(bound)).into()
            )
            .unwrap()
        );
        heap.revoke_proxy(&Local, &mut budget, revoker).unwrap();
        let step = ready(begin(&Local, &mut budget, &mut heap, array, 0)).unwrap();
        if kind == ProxyKind::Constructor {
            assert_eq!(complete(step), BuiltinStep::Error(ErrorKind::Type));
        } else {
            let CallStep::Call {
                callee, receiver, ..
            } = step
            else {
                panic!("unexpected {step:?}")
            };
            assert_eq!(callee, getter);
            assert_eq!(receiver, Value::Object(bound));
        }
    }
}
