#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intl_builtin::{Resume, begin, resume};
use jillclimb_intrinsic::{IntlMethod, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Policy};
use jillclimb_property::{Change, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Guest {
    heap: Heap<Local>,
    budget: Budget,
}

impl Guest {
    fn new(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 64, 256)).unwrap();
        Self { heap, budget }
    }

    fn object(&mut self) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap()
    }

    fn text(&mut self, s: &str) -> Value {
        Value::String(self.heap.intern_str(&Local, &mut self.budget, s).unwrap())
    }

    fn getter(&mut self, target: ObjectId, name: &str, callee: ObjectId) {
        let prop = self
            .heap
            .intern_str(&Local, &mut self.budget, name)
            .unwrap();
        let descriptor = Partial {
            change: Change::Accessor {
                get: Some(Some(callee)),
                set: None,
            },
            ..Partial::default()
        };
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    target,
                    PropertyKey::String(prop),
                    descriptor
                )
                .unwrap()
        );
    }

    fn conversion(&mut self, callee: ObjectId) -> ObjectId {
        let object = self.object();
        let key = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    object,
                    key,
                    Partial::value(Value::Object(callee))
                )
                .unwrap()
        );
        object
    }

    fn begin(&mut self, method: IntlMethod, call: Call<'_>) -> CallStep<Resume> {
        ready(begin(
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
        next: Resume,
        call: Call<'_>,
        value: Result<Value, Value>,
    ) -> CallStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            next,
            call,
            value,
        ))
        .unwrap()
    }
}

fn returned(step: CallStep<Resume>) -> ObjectId {
    let CallStep::Complete(BuiltinStep::Return(Value::Object(id))) = step else {
        panic!("expected object, got {step:?}")
    };
    id
}

fn pending(
    step: CallStep<Resume>,
    function: ObjectId,
    target: ObjectId,
    expected: &[Value],
) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("missing call, got {step:?}")
    };
    assert_eq!(callee, function);
    assert_eq!(receiver, Value::Object(target));
    assert_eq!(args.as_ref(), expected);
    resume
}

/// Construction reads prototype, locales, matcher and granularity in order.
/// No subsequent getter runs on a throw or an invalid converted matcher.
#[test]
fn constructor_order() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut g = Guest::new(&policy);
        let function = g.heap.intrinsic(Intrinsic::Number).unwrap();
        let second = g.heap.intrinsic(Intrinsic::String).unwrap();
        let target = g.object();
        let prototype = g.object();
        let list = g.object();
        let options = g.object();
        let convertible = g.conversion(function);
        let english = g.text("en");
        let lookup = g.text("lookup");
        let word = g.text("word");
        let hint = g.text("string");
        g.getter(target, "prototype", function);
        g.getter(list, "length", function);
        g.getter(list, "0", second);
        g.getter(options, "localeMatcher", function);
        g.getter(options, "granularity", second);
        let call = Call {
            receiver: Value::Undefined,
            new_target: Some(target),
            args: &[Value::Object(list), Value::Object(options)],
        };
        let mut step = g.begin(IntlMethod::Segmenter, call);
        for (receiver, callee, args, answer) in [
            (target, function, &[][..], Value::Object(prototype)),
            (list, function, &[], Value::Number(1.0)),
            (list, second, &[], english),
            (options, function, &[], Value::Object(convertible)),
            (convertible, function, &[hint], lookup),
            (options, second, &[], word),
        ] {
            let next = pending(step, callee, receiver, args);
            let count = g.heap.slot_count().unwrap();
            if receiver == target {
                // The resumed prototype getter cannot grant a missing heap slot.
                let missing = Value::Object(ObjectId::new(u32::MAX));
                for reply in [Ok(missing), Err(missing)] {
                    assert!(matches!(
                        ready(resume(
                            &Local,
                            &mut g.budget,
                            &mut g.heap,
                            next,
                            call,
                            reply
                        )),
                        Err(Fault::InvalidState)
                    ));
                    assert_eq!(g.heap.slot_count().unwrap(), count);
                }
            }
            assert!(
                matches!(g.resume(next,call,Err(Value::Object(list))),CallStep::Complete(BuiltinStep::Throw(Value::Object(id))) if id==list)
            );
            if receiver == convertible {
                assert!(matches!(
                    g.resume(next, call, Ok(Value::Undefined)),
                    CallStep::Complete(BuiltinStep::Error(ErrorKind::Range))
                ));
            }
            assert_eq!(g.heap.slot_count().unwrap(), count);
            step = g.resume(next, call, Ok(answer));
        }
        let id = returned(step);
        assert_eq!(g.heap.prototype(id).unwrap(), Some(prototype));
        let ObjectKind::Segmenter {
            locale,
            granularity,
        } = g.heap.kind(id).unwrap()
        else {
            panic!("missing Segmenter brand")
        };
        assert_eq!(Value::String(locale), english);
        assert_eq!(Value::String(granularity), word);
    }
}

/// Incompatible receivers cannot invoke argument hooks. Compatible calls
/// preserve the string and number hints and the resulting guest values.
#[test]
fn method_conversion() {
    let mut g = Guest::new(&Policy::default());
    let ctor = g.heap.intrinsic(Intrinsic::Segmenter).unwrap();
    let function = g.heap.intrinsic(Intrinsic::Number).unwrap();
    let input = g.conversion(function);
    let string = g.text("string");
    let number = g.text("number");
    let text = g.text("a🪁");
    let segmenter = returned(g.begin(
        IntlMethod::Segmenter,
        Call {
            receiver: Value::Undefined,
            new_target: Some(ctor),
            args: &[],
        },
    ));
    let mut call = Call {
        receiver: Value::Object(input),
        new_target: None,
        args: &[Value::Object(input)],
    };
    for method in [IntlMethod::Segment, IntlMethod::Containing] {
        assert!(matches!(
            g.begin(method, call),
            CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
        ));
    }
    let key = g.text("unit");
    let next = pending(
        g.begin(IntlMethod::SupportedValuesOf, call),
        function,
        input,
        &[string],
    );
    let units = returned(g.resume(next, call, Ok(key)));
    assert!(matches!(
        g.heap.kind(units).unwrap(),
        ObjectKind::Array { length: 45, .. }
    ));
    call.receiver = Value::Object(segmenter);
    // The single-step adapter cannot silently skip a guest conversion.
    assert!(matches!(
        ready(jillclimb_intl_builtin::call(
            &Local,
            &mut g.budget,
            &mut g.heap,
            IntlMethod::Segment,
            call
        )),
        Err(Fault::Unsupported)
    ));
    let next = pending(
        g.begin(IntlMethod::Segment, call),
        function,
        input,
        &[string],
    );
    // Neither brand established before suspension applies to a changed receiver.
    let wrong = Call {
        receiver: Value::Object(input),
        ..call
    };
    assert!(matches!(
        g.resume(next, wrong, Ok(text)),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    let segments = returned(g.resume(next, call, Ok(text)));
    call.receiver = Value::Object(segments);
    let next = pending(
        g.begin(IntlMethod::Containing, call),
        function,
        input,
        &[number],
    );
    assert!(matches!(
        g.resume(next, wrong, Ok(Value::Number(2.0))),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    let _ = returned(g.resume(next, call, Ok(Value::Number(2.0))));
    assert!(matches!(
        g.resume(next, call, Ok(Value::Number(3.0))),
        CallStep::Complete(BuiltinStep::Return(Value::Undefined))
    ));
}

/// Resuming nested guest conversions never recurses on the native stack.
#[test]
fn bounded_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(constructor_order)
        .unwrap()
        .join()
        .unwrap();
}
