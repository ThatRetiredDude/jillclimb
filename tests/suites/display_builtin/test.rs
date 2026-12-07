//! Continuations and atomic publication at display name built-in boundaries.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_display_builtin::{Resume, begin, resume};
use jillclimb_display_style::{Fallback, Kind, LanguageDisplay, Settings, Style};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, DisplayNamesMethod, Intrinsic, ObjectMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Change, Partial};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

fn getter(heap: &mut Heap<Local>, budget: &mut Budget, object: ObjectId, key: &str) -> ObjectId {
    let function = ObjectKind::Builtin(Builtin::Object(ObjectMethod::ValueOf));
    let id = heap.create_object(&Local, budget, function, None).unwrap();
    let key = PropertyKey::String(heap.intern_str(&Local, budget, key).unwrap());
    let descriptor = Partial {
        change: Change::Accessor {
            get: Some(Some(id)),
            set: None,
        },
        ..Partial::default()
    };
    assert!(
        heap.define(&Local, budget, object, key, descriptor)
            .unwrap()
    );
    id
}

fn reply(
    heap: &mut Heap<Local>,
    budget: &mut Budget,
    step: CallStep<Resume>,
    expected: ObjectId,
    receiver: ObjectId,
    value: Value,
) -> CallStep<Resume> {
    let CallStep::Call {
        callee,
        receiver: Value::Object(object),
        resume: waiting,
        ..
    } = step
    else {
        panic!("guest callback required, got {step:?}")
    };
    assert_eq!((callee, object), (expected, receiver));
    let before = heap.slot_count().unwrap();
    let invalid = Value::String(StringId::new(u32::MAX));
    for result in [Ok(invalid), Err(invalid)] {
        let fault = ready(resume(&Local, budget, heap, waiting, result)).unwrap_err();
        assert!(matches!(fault, Fault::InvalidState));
    }
    let thrown = ready(resume(
        &Local,
        budget,
        heap,
        waiting,
        Err(Value::Object(object)),
    ))
    .unwrap();
    assert!(
        matches!(thrown,CallStep::Complete(BuiltinStep::Throw(Value::Object(id))) if id==object)
    );
    assert_eq!(heap.slot_count().unwrap(), before);
    ready(resume(&Local, budget, heap, waiting, Ok(value))).unwrap()
}

/// Each getter observes its own receiver, runs once in specification order,
/// and preserves thrown values. Code conversion requires a branded receiver.
#[test]
fn ordered_reads_and_conversion() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 96, 256)).unwrap();
        let target = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Builtin(Builtin::DisplayNames(DisplayNamesMethod::Constructor)),
                None,
            )
            .unwrap();
        let locales = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let options = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let proto = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
        let prototype = getter(&mut heap, &mut budget, target, "prototype");
        let mut reads = vec![(target, prototype, Value::Object(proto))];
        for (object, key, answer) in [
            (locales, "length", "2"),
            (locales, "0", "en"),
            (locales, "1", "fr"),
            (options, "localeMatcher", "lookup"),
            (options, "style", "short"),
            (options, "type", "language"),
            (options, "fallback", "none"),
            (options, "languageDisplay", "standard"),
        ] {
            let callee = getter(&mut heap, &mut budget, object, key);
            let value = Value::String(heap.intern_str(&Local, &mut budget, answer).unwrap());
            reads.push((object, callee, value));
        }
        let call = Call {
            receiver: Value::Undefined,
            new_target: Some(target),
            args: &[Value::Object(locales), Value::Object(options)],
        };
        let mut step = ready(begin(
            &Local,
            &mut budget,
            &mut heap,
            DisplayNamesMethod::Constructor,
            call,
        ))
        .unwrap();
        for (receiver, callee, value) in reads {
            step = reply(&mut heap, &mut budget, step, callee, receiver, value);
        }
        let CallStep::Complete(BuiltinStep::Return(Value::Object(id))) = step else {
            panic!("{step:?}")
        };
        assert_eq!(heap.prototype(id).unwrap(), Some(proto));
        let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
        assert!(
            heap.define(
                &Local,
                &mut budget,
                options,
                key,
                Partial::value(Value::Object(prototype))
            )
            .unwrap()
        );
        let mut call = Call {
            receiver: Value::Object(proto),
            new_target: None,
            args: &[Value::Object(options)],
        };
        let wrong = ready(begin(
            &Local,
            &mut budget,
            &mut heap,
            DisplayNamesMethod::Of,
            call,
        ))
        .unwrap();
        assert!(matches!(
            wrong,
            CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
        ));
        call.receiver = Value::Object(id);
        let step = ready(begin(
            &Local,
            &mut budget,
            &mut heap,
            DisplayNamesMethod::Of,
            call,
        ))
        .unwrap();
        let answer = Value::String(heap.intern_str(&Local, &mut budget, "en-GB").unwrap());
        let step = reply(&mut heap, &mut budget, step, prototype, options, answer);
        let CallStep::Complete(BuiltinStep::Return(Value::String(result))) = step else {
            panic!("{step:?}")
        };
        assert_eq!(heap.string(result).unwrap(), b"English (UK)".map(u16::from));
    }
}

fn render(policy: &Policy, complete: bool) -> (usize, usize) {
    let mut budget = Budget::new(policy);
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 3, 32)).unwrap();
    let kind = ObjectKind::DisplayNames(Settings {
        locale: jillclimb_display_style::Locale::English,
        kind: Kind::Language(LanguageDisplay::Standard),
        style: Style::Short,
        fallback: Fallback::Code,
    });
    let id = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    let arg = heap.intern_str(&Local, &mut budget, "en-UK").unwrap();
    let call = Call {
        receiver: Value::Object(id),
        new_target: None,
        args: &[Value::String(arg)],
    };
    let slots = heap.slot_count().unwrap();
    let fuel = budget.used(Resource::Fuel);
    let bytes = budget.used(Resource::MemoryBytes);
    let result = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        DisplayNamesMethod::Of,
        call,
    ));
    if complete {
        let CallStep::Complete(BuiltinStep::Return(Value::String(value))) = result.unwrap() else {
            panic!("missing display name")
        };
        assert_eq!(heap.string(value).unwrap(), b"English (UK)".map(u16::from));
        assert_eq!(heap.slot_count().unwrap(), slots + 1);
    } else {
        assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
        assert!(matches!(
            budget.check(&Local),
            Err(Fault::Exhausted(Resource::Fuel))
        ));
        assert_eq!(heap.slot_count().unwrap(), slots);
    }
    assert_eq!(heap.string(arg).unwrap(), b"en-UK".map(u16::from));
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    assert_eq!(budget.used(Resource::HostOperations), 0);
    (fuel, budget.used(Resource::Fuel))
}

/// Every cutoff before the exact fuel boundary leaves the original heap
/// intact, including a cutoff during the second pass over the canonical code.
#[test]
fn fuel_cutoffs() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let (start, end) = render(&policy, true);
        assert!(end > start);
        for limit in start..=end {
            policy.set(Resource::Fuel, Limit::Finite(limit));
            render(&policy, limit == end);
        }
    }
}
