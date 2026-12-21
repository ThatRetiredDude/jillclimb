#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{
    BigIntMethod, Builtin, Intrinsic, ReflectMethod, StringMethod, WellKnownSymbol,
};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Change, Descriptor, Partial};
use jillclimb_string_arguments::Method;
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, Value};

const TYPE: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
    convert: ObjectId,
}

impl Realm {
    fn new() -> Self {
        Self::with_policy(&Policy::default())
    }

    fn with_policy(policy: &Policy) -> Self {
        let mut heap = Heap::new();
        let mut budget = Budget::new(policy);
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        ready(heap.reserve(&Local, &mut budget, roots + 64, 512)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        for &name in WellKnownSymbol::ALL {
            heap.create_well_known(&Local, &mut budget, name).unwrap();
        }
        let proto = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::StringPrototype, proto)
            .unwrap();
        let convert = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Builtin(Builtin::String(StringMethod::Constructor)),
                None,
            )
            .unwrap();
        Self {
            heap,
            budget,
            convert,
        }
    }

    fn object(&mut self) -> Value {
        let object = self
            .heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap();
        let symbol = self.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap();
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    object,
                    PropertyKey::Symbol(symbol),
                    Descriptor::data(Value::Object(self.convert)).into(),
                )
                .unwrap()
        );
        Value::Object(object)
    }

    fn property(&mut self, object: Value, name: &str, data: Option<Value>) {
        let Value::Object(object) = object else {
            panic!()
        };
        let key = self
            .heap
            .intern_str(&Local, &mut self.budget, name)
            .unwrap();
        let desc = if let Some(value) = data {
            Descriptor::data(value).into()
        } else {
            Partial {
                change: Change::Getter(Some(self.convert)),
                ..Partial::default()
            }
        };
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    object,
                    PropertyKey::String(key),
                    desc
                )
                .unwrap()
        );
    }

    fn text(&mut self, units: &[u16]) -> Value {
        Value::String(self.heap.intern(&Local, &mut self.budget, units).unwrap())
    }

    fn drive(
        &mut self,
        method: StringMethod,
        receiver: Value,
        args: &[Value],
        trace: &[Effect],
    ) -> BuiltinStep {
        let call = Call {
            receiver,
            new_target: None,
            args,
        };
        let mut step = ready(jillclimb_string_arguments::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            Method::select(method).unwrap(),
            call,
        ))
        .unwrap();
        let mut expected = trace.iter();
        let mut registers = Vec::new();
        loop {
            let (resume, result) = match step {
                WorkStep::Run(CallStep::Complete(done)) => {
                    assert!(expected.next().is_none());
                    return done;
                }
                WorkStep::Prepare { slots, resume } => {
                    assert!(registers.is_empty() && slots > 0);
                    registers.resize(slots, Value::Boolean(false));
                    (resume, Ok(Value::Undefined))
                }
                WorkStep::Run(CallStep::Call {
                    callee,
                    receiver,
                    args,
                    resume,
                }) => {
                    let Effect(object, hint, outcome) = expected.next().unwrap();
                    let target = if matches!(object, Value::BigInt(_)) {
                        self.heap.intrinsic(Intrinsic::BigIntToString).unwrap()
                    } else {
                        self.convert
                    };
                    assert_eq!(callee, target);
                    assert_eq!(*object, receiver);
                    if hint.is_empty() {
                        assert!(args.as_ref().is_empty());
                    } else {
                        let [Value::String(id)] = args.as_ref() else {
                            panic!()
                        };
                        assert_eq!(
                            self.heap.string(*id).unwrap(),
                            hint.encode_utf16().collect::<Vec<_>>()
                        );
                    }
                    (resume, *outcome)
                }
                WorkStep::Run(CallStep::Forward { .. }) => panic!(),
            };
            step = ready(jillclimb_string_arguments::resume(
                &Local,
                &mut self.budget,
                &mut self.heap,
                call.args,
                &mut registers,
                resume,
                result,
            ))
            .unwrap();
        }
    }
}

struct Effect(Value, &'static str, Result<Value, Value>);

/// An intercepted raw template requests Get for every literal, even
/// an absent one. Every inherited read uses the original receiver.
#[test]
fn intercepted_raw_template() {
    let mut r = Realm::new();
    let get = r
        .heap
        .create_object(
            &Local,
            &mut r.budget,
            ObjectKind::Builtin(Builtin::Reflect(ReflectMethod::Get)),
            None,
        )
        .unwrap();
    r.heap
        .install_intrinsic(Intrinsic::ReflectGet, get)
        .unwrap();
    let kind = ObjectKind::Proxy {
        kind: ProxyKind::Constructor,
        slots: Some(ProxySlots {
            target: r.convert,
            handler: get,
        }),
    };
    let proxy = r
        .heap
        .create_object(&Local, &mut r.budget, kind, None)
        .unwrap();
    let object = r
        .heap
        .create_object(&Local, &mut r.budget, ObjectKind::Ordinary, Some(proxy))
        .unwrap();
    let value = Value::Object(object);
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[value, Value::Number(43.)],
    };
    let first = r.text(&[95]);
    let mut step = ready(jillclimb_string_arguments::begin(
        &Local,
        &mut r.budget,
        &mut r.heap,
        Method::Raw,
        call,
    ))
    .unwrap();
    let mut window = Vec::new();
    for (name, result) in [
        ("raw", value),
        ("length", Value::Number(2.5)),
        ("0", first),
        ("1", Value::Undefined),
    ] {
        if let WorkStep::Prepare { slots, resume } = step {
            assert_eq!(slots, 3);
            window.resize(slots, Value::Undefined);
            step = ready(jillclimb_string_arguments::resume(
                &Local,
                &mut r.budget,
                &mut r.heap,
                call.args,
                &mut window,
                resume,
                Ok(Value::Undefined),
            ))
            .unwrap();
        }
        let WorkStep::Run(CallStep::Call {
            callee,
            args,
            resume,
            ..
        }) = step
        else {
            panic!("{step:?}")
        };
        let key = r.heap.intern_str(&Local, &mut r.budget, name).unwrap();
        assert_eq!(callee, get);
        assert_eq!(
            args.as_ref(),
            [Value::Object(proxy), Value::String(key), value]
        );
        step = ready(jillclimb_string_arguments::resume(
            &Local,
            &mut r.budget,
            &mut r.heap,
            call.args,
            &mut window,
            resume,
            Ok(result),
        ))
        .unwrap();
    }
    let WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::String(id)))) = step else {
        panic!("{step:?}")
    };
    assert_eq!(r.heap.string(id).unwrap(), b"_43undefined".map(u16::from));
}

/// Invalid code points throw before subsequent guest conversions. Valid
/// supplementary and unpaired surrogate inputs preserve their UTF-16 form.
#[test]
fn constructors() {
    let mut r = Realm::new();
    let a = r.object();
    let b = r.object();
    let expected = r.text(&[0xd83d, 0xde00, 65, 0xdfff]);
    let method = StringMethod::FromCodePoint;
    assert_eq!(
        r.drive(
            method,
            Value::Null,
            &[a, Value::Number(65.0), b],
            &[
                Effect(a, "number", Ok(Value::Number(128_512.0))),
                Effect(b, "number", Ok(Value::Number(57_343.0))),
            ]
        ),
        BuiltinStep::Return(expected)
    );
    assert_eq!(
        r.drive(
            method,
            Value::Null,
            &[a, b],
            &[Effect(a, "number", Ok(Value::Number(65.1)))]
        ),
        BuiltinStep::Error(ErrorKind::Range)
    );
    let expected = r.text(&[1, 0xffff]);
    assert_eq!(
        r.drive(
            StringMethod::FromCharCode,
            Value::Null,
            &[a, b],
            &[
                Effect(a, "number", Ok(Value::Number(65537.5))),
                Effect(b, "number", Ok(Value::Number(-1.0))),
            ]
        ),
        BuiltinStep::Return(expected)
    );
}

/// A late exception must preserve throw identity and leave no partial
/// concatenation in the heap. A Symbol stops later argument conversion.
#[test]
fn abrupt_concat() {
    let mut r = Realm::new();
    let subject = r.object();
    let x = r.object();
    let y = r.object();
    let a = r.text(&[97]);
    let symbol = Value::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let method = StringMethod::Concat;
    assert_eq!(
        r.drive(
            method,
            subject,
            &[x, y],
            &[
                Effect(subject, "string", Ok(a)),
                Effect(x, "string", Ok(Value::Number(5.0))),
                Effect(y, "string", Err(symbol)),
            ]
        ),
        BuiltinStep::Throw(symbol)
    );
    assert!(
        r.heap
            .find(&Local, &mut r.budget, &[97, 53])
            .unwrap()
            .is_none()
    );
    assert_eq!(r.drive(method, a, &[symbol, x], &[]), TYPE);
    let expected = r.text(&b"aundefinednull".map(u16::from));
    assert_eq!(
        r.drive(
            method,
            a,
            &[x, y],
            &[
                Effect(x, "string", Ok(Value::Undefined)),
                Effect(y, "string", Ok(Value::Null)),
            ]
        ),
        BuiltinStep::Return(expected)
    );
}

/// Raw getters, an object length, literal conversion and interpolation
/// happen in order. Extra substitutions are never converted.
#[test]
fn raw_getters() {
    let mut r = Realm::new();
    let template = r.object();
    let raw = r.object();
    let length = r.object();
    let literal = r.object();
    let sub = r.object();
    r.property(template, "raw", None);
    r.property(raw, "length", None);
    r.property(raw, "0", None);
    let tail = r.text(&b"tail".map(u16::from));
    r.property(raw, "1", Some(tail));
    let unused = Value::Symbol(r.heap.well_known(WellKnownSymbol::Match).unwrap());
    let expected = r.text(&b"undefinednulltail".map(u16::from));
    assert_eq!(
        r.drive(
            StringMethod::Raw,
            Value::Null,
            &[template, sub, unused],
            &[
                Effect(template, "", Ok(raw)),
                Effect(raw, "", Ok(length)),
                Effect(length, "number", Ok(Value::Number(2.75))),
                Effect(raw, "", Ok(literal)),
                Effect(literal, "string", Ok(Value::Undefined)),
                Effect(sub, "string", Ok(Value::Null)),
            ]
        ),
        BuiltinStep::Return(expected)
    );
}

/// After running out of substitutions, all the remaining raw entries
/// retain their order, including lone surrogates and missing properties.
#[test]
fn raw_trailing_literals() {
    let mut r = Realm::new();
    let template = r.object();
    let raw = r.text(&[0xd800, 0xdc00, 65, 66]);
    r.property(template, "raw", Some(raw));
    let method = StringMethod::Raw;
    let expected = r.text(&[0xd800, 48, 0xdc00, 65, 66]);
    assert_eq!(
        r.drive(method, Value::Null, &[template, Value::Number(0.0)], &[]),
        BuiltinStep::Return(expected)
    );
    let raw = r.object();
    r.property(raw, "length", Some(Value::Number(2.0)));
    r.property(template, "raw", Some(raw));
    let expected = r.text(&b"undefinedundefined".map(u16::from));
    assert_eq!(
        r.drive(method, Value::Undefined, &[template], &[]),
        BuiltinStep::Return(expected)
    );
    r.property(raw, "length", Some(Value::Number(-1.0)));
    let expected = r.text(&[]);
    assert_eq!(
        r.drive(method, Value::Undefined, &[template, raw], &[]),
        BuiltinStep::Return(expected)
    );
}

/// Reject an invalid or truncated register window. A pending operation
/// cannot grant additional fuel or translate exhaustion into a guest throw.
#[test]
fn prepared_registers() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(100_000));
    let mut r = Realm::with_policy(&policy);
    let args = [r.object()];
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &args,
    };
    let step = ready(jillclimb_string_arguments::begin(
        &Local,
        &mut r.budget,
        &mut r.heap,
        Method::select(StringMethod::FromCodePoint).unwrap(),
        call,
    ))
    .unwrap();
    let WorkStep::Prepare { slots: 1, resume } = step else {
        panic!()
    };
    for size in [0, 2] {
        let mut window = vec![Value::Undefined; size];
        assert!(matches!(
            ready(jillclimb_string_arguments::resume(
                &Local,
                &mut r.budget,
                &mut r.heap,
                call.args,
                &mut window,
                resume,
                Ok(Value::Undefined)
            )),
            Err(Fault::Capacity)
        ));
    }
    let mut window = [Value::Undefined];
    let step = ready(jillclimb_string_arguments::resume(
        &Local,
        &mut r.budget,
        &mut r.heap,
        call.args,
        &mut window,
        resume,
        Ok(Value::Undefined),
    ))
    .unwrap();
    let WorkStep::Run(CallStep::Call { resume, .. }) = step else {
        panic!()
    };
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    assert!(matches!(
        ready(jillclimb_string_arguments::resume(
            &Local,
            &mut Budget::new(&policy),
            &mut r.heap,
            call.args,
            &mut window,
            resume,
            Err(Value::Null)
        )),
        Err(Fault::InvalidState)
    ));
    let remaining = 100_000 - r.budget.used(Resource::Fuel);
    r.budget.charge(&Local, Resource::Fuel, remaining).unwrap();
    assert!(matches!(
        ready(jillclimb_string_arguments::resume(
            &Local,
            &mut r.budget,
            &mut r.heap,
            call.args,
            &mut window,
            resume,
            Err(Value::Null)
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// String argument work rejects construction and invalid prepare replies.
/// A truncated argument view must fail before any register write or callback.
#[test]
fn invalid_dispatch_and_replies() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::with_policy(&policy);
        let arg = r.object();
        let call = Call {
            receiver: Value::Number(1.0),
            new_target: None,
            args: &[arg],
        };
        let target = r.convert;
        let slots = r.heap.slot_count().unwrap();
        let mut peer = ready(r.heap.duplicate(&Local, r.budget.host_setup().budget())).unwrap();
        let bytes = r.budget.used(Resource::MemoryBytes);
        let mut begin = |method, call| {
            ready(jillclimb_string_arguments::begin(
                &Local,
                &mut r.budget,
                &mut r.heap,
                Method::select(method).unwrap(),
                call,
            ))
        };
        for method in [
            StringMethod::Raw,
            StringMethod::Concat,
            StringMethod::FromCharCode,
            StringMethod::FromCodePoint,
        ] {
            let step = begin(
                method,
                Call {
                    new_target: Some(target),
                    ..call
                },
            )
            .unwrap();
            assert!(matches!(
                step,
                WorkStep::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)))
            ));
        }
        assert!(Method::select(StringMethod::Slice).is_none());
        let method = StringMethod::FromCodePoint;
        let WorkStep::Prepare { slots: 1, resume } = begin(method, call).unwrap() else {
            panic!()
        };
        let mut window = [Value::Boolean(false)];
        let mut other = Budget::new(&policy);
        for (payer, heap) in [(&mut r.budget, &mut peer), (&mut other, &mut r.heap)] {
            let fuel = payer.used(Resource::Fuel);
            let attempt = ready(jillclimb_string_arguments::resume(
                &Local,
                payer,
                heap,
                call.args,
                &mut window,
                resume,
                Ok(Value::Undefined),
            ));
            assert!(matches!(attempt, Err(Fault::InvalidState)), "{attempt:?}");
            assert_eq!(window, [Value::Boolean(false)]);
            assert_eq!(payer.used(Resource::Fuel), fuel);
        }
        for (view, reply) in [
            (call, Ok(Value::Null)),
            (call, Err(arg)),
            (Call { args: &[], ..call }, Ok(Value::Undefined)),
            (
                Call {
                    args: &[arg, arg],
                    ..call
                },
                Ok(Value::Undefined),
            ),
        ] {
            assert!(matches!(
                ready(jillclimb_string_arguments::resume(
                    &Local,
                    &mut r.budget,
                    &mut r.heap,
                    view.args,
                    &mut window,
                    resume,
                    reply,
                )),
                Err(Fault::InvalidState)
            ));
            assert_eq!(window, [Value::Boolean(false)]);
        }
        assert_eq!(r.heap.slot_count().unwrap(), slots);
        assert_eq!(r.budget.used(Resource::MemoryBytes), bytes);
        let expected = r.text(&[0xdbff, 0xdfff]);
        assert_eq!(
            r.drive(
                method,
                call.receiver,
                call.args,
                &[Effect(arg, "number", Ok(Value::Number(1_114_111.0)))]
            ),
            BuiltinStep::Return(expected)
        );
    }
}

/// Nullish raw templates and invalid receiver conversions stop before
/// later operands. An exotic conversion returning an object is abrupt.
#[test]
fn invalid_conversions() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::with_policy(&policy);
        let arg = r.object();
        let later = r.object();
        r.property(arg, "raw", None);
        let symbol = Value::Symbol(r.heap.well_known(WellKnownSymbol::Match).unwrap());
        for value in [Value::Null, Value::Undefined] {
            assert_eq!(
                r.drive(StringMethod::Raw, Value::Null, &[value, later], &[]),
                TYPE
            );
            assert_eq!(
                r.drive(
                    StringMethod::Raw,
                    Value::Null,
                    &[arg, later],
                    &[Effect(arg, "", Ok(value))]
                ),
                TYPE
            );
            assert_eq!(r.drive(StringMethod::Concat, value, &[later], &[]), TYPE);
        }
        assert_eq!(
            r.drive(
                StringMethod::Concat,
                arg,
                &[later],
                &[Effect(arg, "string", Ok(symbol))]
            ),
            TYPE
        );
        for (method, hint) in [
            (StringMethod::Concat, "string"),
            (StringMethod::FromCodePoint, "number"),
        ] {
            assert_eq!(
                r.drive(
                    method,
                    Value::Boolean(true),
                    &[arg, later],
                    &[Effect(arg, hint, Ok(later))]
                ),
                TYPE
            );
        }
    }
}

/// Zero `BigInt` spells "0" in concatenation and raw interpolation without
/// a formatter call. It still fails numeric conversion before the next operand.
#[test]
fn zero_integer_conversion() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::with_policy(&policy);
        let zero = Value::BigInt(BigIntId::ZERO);
        let arg = r.object();
        let expected = BuiltinStep::Return(r.text(&[48, 48, 48]));
        assert_eq!(
            r.drive(
                StringMethod::Concat,
                zero,
                &[arg, zero],
                &[Effect(arg, "string", Ok(zero))]
            ),
            expected
        );
        let raw = r.object();
        r.property(arg, "raw", Some(raw));
        r.property(raw, "length", Some(Value::Number(2.0)));
        r.property(raw, "0", None);
        r.property(raw, "1", Some(zero));
        assert_eq!(
            r.drive(
                StringMethod::Raw,
                Value::Null,
                &[arg, zero],
                &[Effect(raw, "", Ok(zero))]
            ),
            expected
        );
        for method in [StringMethod::FromCharCode, StringMethod::FromCodePoint] {
            assert_eq!(
                r.drive(
                    method,
                    Value::Null,
                    &[arg, raw],
                    &[Effect(arg, "number", Ok(zero))]
                ),
                TYPE
            );
        }
    }
}

/// Concat and raw use the saved `BigInt` formatter on direct operands and
/// on getter results. Character constructors reject numeric `BigInt` operands.
#[test]
fn integer_operands_and_getter_results() {
    let mut r = Realm::new();
    let f = r
        .heap
        .create_object(
            &Local,
            &mut r.budget,
            ObjectKind::Builtin(Builtin::BigInt(BigIntMethod::ToString)),
            None,
        )
        .unwrap();
    r.heap
        .install_intrinsic(Intrinsic::BigIntToString, f)
        .unwrap();
    let integer = Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(1));
    let digits = r.text(&[49, 50, 51]);
    let pair = r.text(&[49, 50, 51, 49, 50, 51]);
    assert_eq!(
        r.drive(
            StringMethod::Concat,
            integer,
            &[integer],
            &[
                Effect(integer, "", Ok(digits)),
                Effect(integer, "", Ok(digits))
            ]
        ),
        BuiltinStep::Return(pair)
    );
    let template = r.object();
    let raw = r.object();
    r.property(template, "raw", Some(raw));
    r.property(raw, "length", Some(Value::Number(1.0)));
    r.property(raw, "0", None);
    assert_eq!(
        r.drive(
            StringMethod::Raw,
            Value::Null,
            &[template],
            &[
                Effect(raw, "", Ok(integer)),
                Effect(integer, "", Ok(digits))
            ]
        ),
        BuiltinStep::Return(digits)
    );
    let object = r.object();
    assert_eq!(
        r.drive(
            StringMethod::FromCodePoint,
            Value::Null,
            &[object, integer],
            &[Effect(object, "number", Ok(integer))]
        ),
        TYPE
    );
}

/// Primitive raw templates leave no unobservable wrapper in the heap on
/// an abrupt substitution, including failures after several literals.
#[test]
fn raw_primitive_rollback() {
    let mut r = Realm::new();
    let template = r.object();
    let raw = r.text(&[0xd800, 0xdc00, 65]);
    let symbol = Value::Symbol(r.heap.well_known(WellKnownSymbol::Match).unwrap());
    r.property(template, "raw", Some(raw));
    let slots = r.heap.slot_count().unwrap();
    let memory = r.budget.used(Resource::MemoryBytes);
    assert_eq!(
        r.drive(
            StringMethod::Raw,
            Value::Undefined,
            &[template, Value::Null, symbol],
            &[]
        ),
        TYPE
    );
    assert_eq!(r.heap.slot_count().unwrap(), slots);
    assert_eq!(r.budget.used(Resource::MemoryBytes), memory);
}

/// Numeric concat receivers must not leave intermediate guest strings
/// behind when a later argument cannot be converted to a string.
#[test]
fn concat_primitive_rollback() {
    let mut r = Realm::new();
    let symbol = Value::Symbol(r.heap.well_known(WellKnownSymbol::Match).unwrap());
    let slots = r.heap.slot_count().unwrap();
    assert_eq!(
        r.drive(StringMethod::Concat, Value::Number(899.0), &[symbol], &[]),
        TYPE
    );
    assert_eq!(r.heap.slot_count().unwrap(), slots);
}

/// A prepared conversion cannot redirect an operand to an equal foreign slot.
#[test]
fn preparation_binds_heap_and_frame_length() {
    let mut a = Realm::new();
    let mut b = Realm::new();
    let arg = a.object();
    assert_eq!(b.object(), arg);
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[arg],
    };
    let WorkStep::Prepare { slots: 1, resume } = ready(jillclimb_string_arguments::begin(
        &Local,
        &mut a.budget,
        &mut a.heap,
        Method::select(StringMethod::FromCodePoint).unwrap(),
        call,
    ))
    .unwrap() else {
        panic!()
    };
    let mut window = [Value::Boolean(false)];
    let mut step = |realm: &mut Realm, call: Call<'_>| {
        ready(jillclimb_string_arguments::resume(
            &Local,
            &mut realm.budget,
            &mut realm.heap,
            call.args,
            &mut window,
            resume,
            Ok(Value::Undefined),
        ))
    };
    let before = b.budget.used(Resource::Fuel);
    let wrong = step(&mut b, call);
    assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
    assert_eq!(b.budget.used(Resource::Fuel), before);
    let before = a.budget.used(Resource::Fuel);
    assert!(matches!(
        step(
            &mut a,
            Call {
                args: &[arg, Value::Null],
                ..call
            }
        ),
        Err(Fault::InvalidState)
    ));
    assert_eq!(a.budget.used(Resource::Fuel), before);
    assert!(matches!(
        step(&mut a, call),
        Ok(WorkStep::Run(CallStep::Call { .. }))
    ));
    assert_eq!(window, [Value::Boolean(false)]);
}
