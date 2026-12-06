#![cfg(test)]
#![forbid(unsafe_code)]

use call::{BuiltinStep, ErrorKind};
use coerce::ascii_string;
use heap::{Heap, ObjectKind};
use host::{Local, run};
use intrinsic::{Intrinsic, WellKnownSymbol};
use policy::{Budget, Policy};
use property::Descriptor;
use regexp_instance::{LastIndex, create};
use regexp_species::{Constructed, construct};
use value::{ObjectId, PropertyKey, StringId, Value};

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
    let ObjectKind::RegExp { source, flags } = heap.kind(id).unwrap() else {
        panic!("wrong kind")
    };
    (source, flags)
}

/// Clones use the intrinsic constructor, retain the same source and
/// append y exactly once for split. The receiver stays unchanged.
#[test]
fn intrinsic_clone() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = run(bootstrap::initialize(&Local, &mut budget)).unwrap();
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
    let mut heap = run(bootstrap::initialize(&Local, &mut budget)).unwrap();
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
