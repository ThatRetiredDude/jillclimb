#![forbid(unsafe_code)]
#![cfg(test)]

use array_species::{Resume, array_create, begin, resume};
use bootstrap::initialize;
use call::{Arguments, BuiltinStep, CallStep, ErrorKind, Source};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Intrinsic, WellKnownSymbol};
use policy::{Budget, Fault, Limit, Policy, Resource};
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, Value};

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
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    assert!(matches!(
        ready(resume(
            &Local,
            &mut Budget::new(&policy),
            &mut heap,
            request,
            Err(Value::Null)
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}
