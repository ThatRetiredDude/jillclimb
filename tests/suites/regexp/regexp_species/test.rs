#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind, Source};
use jillclimb_coerce::ascii_string;
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_host::{Local, run};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_regexp_instance::{LastIndex, create};
use jillclimb_regexp_species::{Constructed, Resume, Step, begin, construct, resume};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

fn instance(heap: &mut Heap<Local>, budget: &mut Budget, flags: &[u8]) -> ObjectId {
    let source = run(ascii_string(&Local, budget, heap, b"a+")).unwrap();
    let flags = run(ascii_string(&Local, budget, heap, flags)).unwrap();
    let BuiltinStep::Return(Value::Object(id)) =
        run(create(&Local, budget, heap, source, flags)).unwrap()
    else {
        panic!("expected a RegExp");
    };
    id
}

fn define(
    heap: &mut Heap<Local>,
    budget: &mut Budget,
    object: ObjectId,
    key: PropertyKey,
    value: Value,
) {
    run(heap.reserve(&Local, budget, 1, 0)).unwrap();
    assert!(
        heap.define(&Local, budget, object, key, Descriptor::data(value).into())
            .unwrap()
    );
}

fn slots(heap: &Heap<Local>, id: ObjectId) -> (StringId, StringId) {
    let ObjectKind::RegExp { source, flags, .. } = heap.kind(id).unwrap() else {
        panic!("wrong kind")
    };
    (source, flags)
}

/// Clones use the intrinsic constructor, retain the same source and
/// append y exactly once for split. The receiver stays unchanged.
#[test]
fn intrinsic_clone() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    for flags in [b"vg".as_slice(), b"vgy"] {
        let original = instance(&mut heap, &mut budget, flags);
        let expected = slots(&heap, original);
        for sticky in [false, true] {
            let result = run(construct(&Local, &mut budget, &mut heap, original, sticky)).unwrap();
            let Constructed::Matcher(id, modes) = result else {
                panic!("{result:?}")
            };
            assert_ne!(id, original);
            assert!(modes.global && modes.unicode);
            assert_eq!(modes.sticky, flags.contains(&b'y'));
            let (source, text) = slots(&heap, id);
            assert_eq!(source, expected.0);
            assert_eq!(slots(&heap, original), expected);
            assert_eq!(
                heap.prototype(id).unwrap(),
                Some(heap.intrinsic(Intrinsic::RegExpPrototype).unwrap())
            );
            let expected = if sticky || modes.sticky { "gvy" } else { "gv" };
            assert_eq!(
                heap.string(text).unwrap(),
                expected.encode_utf16().collect::<Vec<_>>()
            );
            assert_eq!(
                LastIndex::get(&Local, &mut budget, &heap, id)
                    .unwrap()
                    .value,
                Value::Number(0.0)
            );
        }
    }
}

/// Species is resolved before invalid flags. A null species selects the
/// original constructor, and an own flags property takes precedence.
#[test]
fn overrides() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let id = instance(&mut heap, &mut budget, b"g");
    let key = PropertyKey::String(
        run(ascii_string(&Local, &mut budget, &mut heap, b"constructor")).unwrap(),
    );
    let flags =
        PropertyKey::String(run(ascii_string(&Local, &mut budget, &mut heap, b"flags")).unwrap());
    let invalid = Value::String(run(ascii_string(&Local, &mut budget, &mut heap, b"uv")).unwrap());
    define(&mut heap, &mut budget, id, flags, invalid);
    define(&mut heap, &mut budget, id, key, Value::Null);
    let result = run(construct(&Local, &mut budget, &mut heap, id, false)).unwrap();
    assert!(matches!(
        result,
        Constructed::Abrupt(BuiltinStep::Error(ErrorKind::Type))
    ));
    run(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let ctor = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    define(&mut heap, &mut budget, id, key, Value::Object(ctor));
    let species = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
    define(&mut heap, &mut budget, ctor, species, Value::Object(ctor));
    let result = run(construct(&Local, &mut budget, &mut heap, id, false)).unwrap();
    assert!(matches!(
        result,
        Constructed::Abrupt(BuiltinStep::Error(ErrorKind::Type))
    ));
    define(&mut heap, &mut budget, ctor, species, Value::Null);
    let result = run(construct(&Local, &mut budget, &mut heap, id, true)).unwrap();
    assert!(matches!(
        result,
        Constructed::Abrupt(BuiltinStep::Error(ErrorKind::Syntax))
    ));
    let valid = Value::String(run(ascii_string(&Local, &mut budget, &mut heap, b"iy")).unwrap());
    define(&mut heap, &mut budget, id, flags, valid);
    let Constructed::Matcher(matcher, modes) =
        run(construct(&Local, &mut budget, &mut heap, id, true)).unwrap()
    else {
        panic!()
    };
    assert!(modes.sticky && !modes.global);
    assert_eq!(Value::String(slots(&heap, matcher).1), valid);
}

fn install_getter(
    heap: &mut Heap<Local>,
    budget: &mut Budget,
    object: ObjectId,
    key: PropertyKey,
    getter: ObjectId,
) {
    run(heap.reserve(&Local, budget, 1, 0)).unwrap();
    let descriptor = Descriptor {
        configurable: true,
        enumerable: false,
        kind: jillclimb_property::Kind::Accessor {
            get: Some(getter),
            set: None,
        },
    };
    assert!(
        heap.define(&Local, budget, object, key, descriptor.into())
            .unwrap()
    );
}

fn called(step: Step, getter: ObjectId, target: ObjectId) -> Resume {
    let Step::Other(CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    }) = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(callee, getter);
    assert_eq!(receiver, Value::Object(target));
    assert!(args.as_ref().is_empty());
    resume
}

/// A constructor getter runs on the receiver. The species getter runs
/// on that constructor and an invalid return prevents any flags lookup.
#[test]
fn ordered_callbacks() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let id = instance(&mut heap, &mut budget, b"g");
    let fun = heap.intrinsic(Intrinsic::String).unwrap();
    let ctor_key = PropertyKey::String(
        run(ascii_string(&Local, &mut budget, &mut heap, b"constructor")).unwrap(),
    );
    let flags_key =
        PropertyKey::String(run(ascii_string(&Local, &mut budget, &mut heap, b"flags")).unwrap());
    install_getter(&mut heap, &mut budget, id, ctor_key, fun);
    let step = run(begin(&Local, &mut budget, &mut heap, id)).unwrap();
    let ctor = called(step, fun, id);
    let step = run(resume(
        &Local,
        &mut budget,
        &mut heap,
        ctor,
        Ok(Value::Null),
    ))
    .unwrap();
    assert!(matches!(
        step,
        Step::Other(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)))
    ));
    let sym = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
    let object = heap.intrinsic(Intrinsic::Object).unwrap();
    install_getter(&mut heap, &mut budget, object, sym, fun);
    let step = run(resume(
        &Local,
        &mut budget,
        &mut heap,
        ctor,
        Ok(Value::Object(object)),
    ))
    .unwrap();
    let species = called(step, fun, object);
    install_getter(&mut heap, &mut budget, id, flags_key, fun);
    let step = run(resume(
        &Local,
        &mut budget,
        &mut heap,
        species,
        Ok(Value::Object(id)),
    ))
    .unwrap();
    assert!(matches!(
        step,
        Step::Other(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)))
    ));
    let step = run(resume(
        &Local,
        &mut budget,
        &mut heap,
        species,
        Ok(Value::Object(fun)),
    ))
    .unwrap();
    let flags = called(step, fun, id);
    let text = run(ascii_string(&Local, &mut budget, &mut heap, b"?vgg")).unwrap();
    // Later mutations must not trigger a second species read.
    define(&mut heap, &mut budget, id, ctor_key, Value::Null);
    let step = run(resume(
        &Local,
        &mut budget,
        &mut heap,
        flags,
        Ok(Value::String(text)),
    ))
    .unwrap();
    let Step::Ready(request) = step else {
        panic!("{step:?}")
    };
    assert!(request.modes.global && request.modes.unicode && !request.modes.sticky);
    let CallStep::Forward {
        callee,
        receiver,
        new_target,
        args: Source::Values(args),
        resume: 42,
    } = request.forward(42)
    else {
        panic!()
    };
    assert_eq!(callee, fun);
    assert_eq!(new_target, Some(fun));
    assert_eq!(receiver, Value::Undefined);
    assert_eq!(args.as_ref(), [Value::Object(id), Value::String(text)]);
    for after in [ctor, species, flags] {
        let step = run(resume(
            &Local,
            &mut budget,
            &mut heap,
            after,
            Err(Value::Object(id)),
        ))
        .unwrap();
        assert!(
            matches!(step,Step::Other(CallStep::Complete(BuiltinStep::Throw(Value::Object(thrown)))) if thrown==id)
        );
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(0));
        let fault = run(resume(
            &Local,
            &mut Budget::new(&policy),
            &mut heap,
            after,
            Ok(Value::Null),
        ));
        assert!(matches!(fault, Err(Fault::Exhausted(Resource::Fuel))));
    }
}

/// Flags conversion preserves the string hint, the original object's
/// identity and the intrinsic default selected for a null species.
#[test]
fn flags_conversion_after_default_species() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let id = instance(&mut heap, &mut budget, b"g");
    let object = heap.intrinsic(Intrinsic::Object).unwrap();
    let fun = heap.intrinsic(Intrinsic::String).unwrap();
    let ctor = PropertyKey::String(
        run(ascii_string(&Local, &mut budget, &mut heap, b"constructor")).unwrap(),
    );
    define(&mut heap, &mut budget, id, ctor, Value::Object(object));
    let sym = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
    define(&mut heap, &mut budget, object, sym, Value::Null);
    let flags =
        PropertyKey::String(run(ascii_string(&Local, &mut budget, &mut heap, b"flags")).unwrap());
    define(&mut heap, &mut budget, id, flags, Value::Object(object));
    let exotic = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    define(&mut heap, &mut budget, object, exotic, Value::Object(fun));
    let step = run(begin(&Local, &mut budget, &mut heap, id)).unwrap();
    let Step::Other(CallStep::Call {
        callee,
        receiver,
        args,
        resume: after,
    }) = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(callee, fun);
    assert_eq!(receiver, Value::Object(object));
    let [Value::String(hint)] = args.as_ref() else {
        panic!()
    };
    assert_eq!(heap.string(*hint).unwrap(), b"string".map(u16::from));
    let step = run(resume(
        &Local,
        &mut budget,
        &mut heap,
        after,
        Ok(Value::Number(3.0)),
    ))
    .unwrap();
    let Step::Ready(request) = step else {
        panic!("{step:?}")
    };
    assert_eq!(
        request.constructor,
        heap.intrinsic(Intrinsic::RegExp).unwrap()
    );
    assert_eq!(heap.string(request.flags).unwrap(), [51]);
    assert_eq!(request.modes, Default::default());
}

/// A VM that owns the code table decides guest constructability before
/// any flag getter. An inert caller cannot infer it from callability.
#[test]
fn ask_before_flags() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let id = instance(&mut heap, &mut budget, b"g");
    let func = heap.intrinsic(Intrinsic::String).unwrap();
    let flags =
        PropertyKey::String(run(ascii_string(&Local, &mut budget, &mut heap, b"flags")).unwrap());
    let ctor = PropertyKey::String(
        run(ascii_string(&Local, &mut budget, &mut heap, b"constructor")).unwrap(),
    );
    let species = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
    install_getter(&mut heap, &mut budget, id, flags, func);
    define(&mut heap, &mut budget, id, ctor, Value::Object(id));
    for kind in [
        ObjectKind::Function {
            program: 0,
            function: 0,
            environment: 0,
            home: None,
        },
        ObjectKind::BoundFunction {
            target: func,
            count: 0,
        },
    ] {
        run(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
        let target = heap.create_object(&Local, &mut budget, kind, None).unwrap();
        define(&mut heap, &mut budget, id, species, Value::Object(target));
        assert!(matches!(
            run(begin(&Local, &mut budget, &mut heap, id)),
            Err(Fault::Unsupported)
        ));
        let rejected = run(jillclimb_regexp_species::begin_with(
            &Local,
            &mut budget,
            &mut heap,
            id,
            |_, _, object| {
                assert_eq!(object, target);
                Ok(false)
            },
        ))
        .unwrap();
        assert!(matches!(
            rejected,
            Step::Other(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)))
        ));
        let step = run(jillclimb_regexp_species::begin_with(
            &Local,
            &mut budget,
            &mut heap,
            id,
            |_, _, object| {
                assert_eq!(object, target);
                Ok(true)
            },
        ))
        .unwrap();
        let after = called(step, func, id);
        // Once the constructor has passed its check, do not repeat it.
        let step = run(jillclimb_regexp_species::resume_with(
            &Local,
            &mut budget,
            &mut heap,
            after,
            Ok(Value::Undefined),
            |_, _, _| panic!(),
        ))
        .unwrap();
        let Step::Ready(request) = step else {
            panic!("{step:?}")
        };
        assert_eq!(request.constructor, target);
        install_getter(&mut heap, &mut budget, id, species, func);
        let step = run(jillclimb_regexp_species::begin_with(
            &Local,
            &mut budget,
            &mut heap,
            id,
            |_, _, _| panic!(),
        ))
        .unwrap();
        let after = called(step, func, id);
        let result = run(jillclimb_regexp_species::resume_with(
            &Local,
            &mut budget,
            &mut heap,
            after,
            Ok(Value::Object(target)),
            |_, _, obj| {
                assert_eq!(obj, target);
                Err(Fault::Exhausted(Resource::Fuel))
            },
        ));
        assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
    }
}
