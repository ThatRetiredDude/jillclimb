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
use jillclimb_string_call::{Ordinary, Replacement, Resume, WorkResume};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
    convert: ObjectId,
}

impl Realm {
    fn new() -> Self {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&Policy::default());
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        ready(heap.reserve(&Local, &mut budget, roots + 64, 512)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        for &name in WellKnownSymbol::ALL {
            heap.create_well_known(&Local, &mut budget, name).unwrap();
        }
        let array = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::ArrayPrototype, array)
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

    fn add_getter(&mut self, object: Value, name: WellKnownSymbol) {
        let Value::Object(object) = object else {
            panic!()
        };
        let key = PropertyKey::Symbol(self.heap.well_known(name).unwrap());
        let descriptor = Partial {
            change: Change::Getter(Some(self.convert)),
            ..Partial::default()
        };
        assert!(
            self.heap
                .define(&Local, &mut self.budget, object, key, descriptor)
                .unwrap()
        );
    }

    fn called<R>(&self, step: CallStep<R>, subject: Value, arguments: &[Value]) -> R
    where
        R: Copy + core::fmt::Debug,
    {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, self.convert);
        assert_eq!(receiver, subject);
        assert_eq!(args.as_ref(), arguments);
        resume
    }

    fn text(&mut self, text: &str) -> Value {
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }

    fn begin(&mut self, method: StringMethod, call: Call<'_>) -> CallStep<Resume> {
        ready(jillclimb_string_call::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            Ordinary::select(method).unwrap(),
            call,
        ))
        .unwrap()
    }

    fn resume(
        &mut self,
        state: Resume,
        args: &[Value],
        result: Result<Value, Value>,
    ) -> CallStep<Resume> {
        ready(jillclimb_string_call::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            state,
            args,
            result,
        ))
        .unwrap()
    }

    fn reject_resume(&mut self, state: Resume, args: &[Value], reply: Result<Value, Value>) {
        let slots = self.heap.slot_count().unwrap();
        let bytes = self.budget.used(Resource::MemoryBytes);
        let result = ready(jillclimb_string_call::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            state,
            args,
            reply,
        ));
        assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
        assert_eq!(self.heap.slot_count().unwrap(), slots);
        assert_eq!(self.budget.used(Resource::MemoryBytes), bytes);
    }

    fn pending<R>(&self, step: CallStep<R>, subject: Value, hint: &str) -> R
    where
        R: Copy + core::fmt::Debug,
    {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, self.convert);
        assert_eq!(receiver, subject);
        let [Value::String(name)] = args.as_ref() else {
            panic!()
        };
        assert_eq!(
            self.heap.string(*name).unwrap(),
            hint.encode_utf16().collect::<Vec<_>>()
        );
        resume
    }

    fn work(
        &mut self,
        registers: &mut [Value],
        resume: WorkResume,
        result: Value,
    ) -> WorkStep<WorkResume> {
        ready(jillclimb_string_call::resume_work(
            &Local,
            &mut self.budget,
            &mut self.heap,
            registers,
            resume,
            Ok(result),
        ))
        .unwrap()
    }
}

fn invoke(receiver: Value, args: &[Value]) -> Call<'_> {
    Call {
        receiver,
        new_target: None,
        args,
    }
}

fn done<R>(step: CallStep<R>) -> BuiltinStep
where
    R: Copy + core::fmt::Debug,
{
    let CallStep::Complete(outcome) = step else {
        panic!("{step:?}")
    };
    outcome
}

fn run(step: WorkStep<WorkResume>) -> CallStep<WorkResume> {
    let WorkStep::Run(step) = step else {
        panic!("{step:?}")
    };
    step
}

/// Coercions proceed from the subject through both endpoints. An object
/// converting to undefined as the end index selects zero, not the default.
#[test]
fn ordered_endpoints() {
    let mut realm = Realm::new();
    let subject = realm.object();
    let args = [realm.object(), realm.object()];
    let call = invoke(subject, &args);
    let input = realm.text("abcdef");
    let expected = realm.text("abc");
    let step = realm.begin(StringMethod::Substring, call);
    let pending = realm.pending(step, subject, "string");
    let step = realm.resume(pending, &[], Ok(input));
    let pending = realm.pending(step, args[0], "number");
    let step = realm.resume(pending, &[], Ok(Value::Number(3.9)));
    let pending = realm.pending(step, args[1], "number");
    assert_eq!(
        done(realm.resume(pending, &[], Ok(Value::Undefined))),
        BuiltinStep::Return(expected)
    );
}

/// After coercing an object receiver, even nullish results are spellings.
/// Concat retains every operand and never publishes an intermediate prefix.
#[test]
fn resumed_concat() {
    let mut realm = Realm::new();
    let subject = realm.object();
    let mark = Value::String(
        realm
            .heap
            .intern(&Local, &mut realm.budget, &[0xd800])
            .unwrap(),
    );
    let args = [Value::Boolean(true), Value::Number(-0.), mark];
    let call = invoke(subject, &args);
    let method = StringMethod::Concat;
    let invalid = Call {
        new_target: Some(realm.convert),
        ..call
    };
    assert_eq!(done(realm.begin(method, invalid)), TYPE);
    for (value, prefix) in [
        (Value::Null, "nulltrue0"),
        (Value::Undefined, "undefinedtrue0"),
    ] {
        let step = realm.begin(method, call);
        let next = realm.pending(step, subject, "string");
        let BuiltinStep::Return(Value::String(id)) = done(realm.resume(next, &args, Ok(value)))
        else {
            panic!()
        };
        assert!(
            realm
                .heap
                .string(id)
                .unwrap()
                .iter()
                .copied()
                .eq(prefix.encode_utf16().chain([0xd800]))
        );
    }
    let symbol = Value::Symbol(realm.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let args = [args[0], args[1], mark, symbol];
    let call = invoke(subject, &args);
    for (value, expected) in [
        (Err(subject), BuiltinStep::Throw(subject)),
        (Ok(mark), TYPE),
    ] {
        let step = realm.begin(method, call);
        let next = realm.pending(step, subject, "string");
        let slots = realm.heap.slot_count().unwrap();
        assert_eq!(done(realm.resume(next, &args, value)), expected);
        assert_eq!(realm.heap.slot_count().unwrap(), slots);
    }
}

/// A padder only converts a filler if padding is needed. An object
/// yielding undefined contributes the spelling "undefined".
#[test]
fn conditional_padding() {
    let mut realm = Realm::new();
    let text = realm.text("x");
    let filler = realm.object();
    let method = StringMethod::PadEnd;
    assert_eq!(
        done(realm.begin(method, invoke(text, &[Value::Number(1.0), filler]))),
        BuiltinStep::Return(text)
    );
    let args = [Value::Number(3.0), filler];
    let call = invoke(text, &args);
    let step = realm.begin(method, call);
    let pending = realm.pending(step, filler, "string");
    let expected = realm.text("xun");
    assert_eq!(
        done(realm.resume(pending, &[], Ok(Value::Undefined))),
        BuiltinStep::Return(expected)
    );
}

/// The constructor's Symbol special case applies only to the original
/// primitive argument. An earlier throw retains its identity across resumption.
#[test]
fn symbol_and_throw() {
    let mut realm = Realm::new();
    let arg = realm.object();
    let args = [arg];
    let call = invoke(Value::Null, &args);
    let symbol = Value::Symbol(realm.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let step = realm.begin(StringMethod::Constructor, call);
    let pending = realm.pending(step, arg, "string");
    assert_eq!(done(realm.resume(pending, &[], Ok(symbol))), TYPE);
    let call = invoke(arg, &args);
    let step = realm.begin(StringMethod::IndexOf, call);
    let pending = realm.pending(step, arg, "string");
    assert_eq!(
        done(realm.resume(pending, &[], Err(symbol))),
        BuiltinStep::Throw(symbol)
    );
    assert_eq!(
        done(realm.begin(StringMethod::Slice, invoke(symbol, &args))),
        TYPE
    );
}

/// A pending receiver conversion cannot change the concat window length.
/// A valid retry still joins the two halves of a surrogate pair.
#[test]
fn changed_concat_extent() {
    let mut realm = Realm::new();
    let receiver = realm.object();
    let [head, tail] = [0xd800, 0xdc00].map(|unit| {
        Value::String(
            realm
                .heap
                .intern(&Local, &mut realm.budget, &[unit])
                .unwrap(),
        )
    });
    let args = [tail];
    let call = invoke(receiver, &args);
    let step = realm.begin(StringMethod::Concat, call);
    let pending = realm.pending(step, receiver, "string");
    realm.reject_resume(pending, &[], Ok(head));
    assert_eq!(
        done(realm.resume(pending, &args, Ok(head))),
        BuiltinStep::Return(realm.text("\u{10000}"))
    );
}

/// A normalization form read through a callback is string-coerced even
/// when its primitive is undefined. It cannot select the default NFC.
#[test]
fn normalization_form() {
    let mut realm = Realm::new();
    let input = realm.text("A\u{30a}");
    let args = [realm.object()];
    let call = invoke(input, &args);
    let step = realm.begin(StringMethod::Normalize, call);
    let pending = realm.pending(step, args[0], "string");
    assert_eq!(
        done(realm.resume(pending, &[], Ok(Value::Undefined))),
        BuiltinStep::Error(ErrorKind::Range)
    );
    let step = realm.begin(StringMethod::Normalize, call);
    let pending = realm.pending(step, args[0], "string");
    let nfc = realm.text("NFC");
    let expected = realm.text("Å");
    assert_eq!(
        done(realm.resume(pending, &[], Ok(nfc))),
        BuiltinStep::Return(expected)
    );
}

/// Guest exceptions cannot switch the paying account on resume.
#[test]
fn foreign_callback_payer() {
    let mut realm = Realm::new();
    let receiver = realm.object();
    let call = invoke(receiver, &[]);
    let step = realm.begin(StringMethod::Trim, call);
    let pending = realm.pending(step, receiver, "string");
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let mut budget = Budget::new(&policy);
    let mut resume = |payer: &mut Budget| {
        ready(jillclimb_string_call::resume(
            &Local,
            payer,
            &mut realm.heap,
            pending,
            &[],
            Err(receiver),
        ))
    };
    assert!(matches!(resume(&mut budget), Err(Fault::InvalidState)));
    assert_eq!(budget.used(Resource::Fuel), 0);

    // One unit pays for string resume. Primitive conversion must still
    // charge the original payer before forwarding the exception.
    let Limit::Finite(limit) = realm.budget.policy().limit(Resource::Fuel) else {
        panic!()
    };
    let spare = limit - realm.budget.used(Resource::Fuel) - 1;
    ready(realm.budget.charge_fuel(&Local, spare)).unwrap();
    assert!(matches!(
        resume(&mut realm.budget),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(realm.budget.used(Resource::Fuel), limit);
}

/// Predicates convert the subject before checking Symbol.match. On a falsy
/// result they convert the needle and only then the position.
#[test]
fn predicate_order() {
    let mut realm = Realm::new();
    let subject = realm.object();
    let args = [realm.object(), realm.object()];
    realm.add_getter(args[0], WellKnownSymbol::Match);
    let call = invoke(subject, &args);
    let text = realm.text("abc");
    let needle = realm.text("b");
    for is_regexp in [true, false] {
        let step = realm.begin(StringMethod::Includes, call);
        let pending = realm.pending(step, subject, "string");
        let step = realm.resume(pending, &[], Ok(text));
        let pending = realm.called(step, args[0], &[]);
        let step = realm.resume(pending, &[], Ok(Value::Boolean(is_regexp)));
        if is_regexp {
            assert_eq!(done(step), TYPE);
        } else {
            let pending = realm.pending(step, args[0], "string");
            let step = realm.resume(pending, &[], Ok(needle));
            let pending = realm.pending(step, args[1], "number");
            assert_eq!(
                done(realm.resume(pending, &[], Ok(Value::Number(1.0)))),
                BuiltinStep::Return(Value::Boolean(true))
            );
        }
    }
}

/// An optional split method runs with the original receiver and limit.
/// Without that method the limit is coerced before the separator.
#[test]
fn split_fallback_order() {
    let mut realm = Realm::new();
    let subject = realm.object();
    let args = [realm.object(), realm.object()];
    realm.add_getter(args[0], WellKnownSymbol::Split);
    let call = invoke(subject, &args);
    let step = realm.begin(StringMethod::Split, call);
    let pending = realm.called(step, args[0], &[]);
    let step = realm.resume(pending, &[], Ok(Value::Object(realm.convert)));
    let pending = realm.called(step, args[0], &[subject, args[1]]);
    assert_eq!(
        done(realm.resume(pending, &[], Ok(subject))),
        BuiltinStep::Return(subject)
    );

    let step = realm.begin(StringMethod::Split, call);
    let pending = realm.called(step, args[0], &[]);
    let step = realm.resume(pending, &[], Ok(Value::Null));
    let pending = realm.pending(step, subject, "string");
    let text = realm.text("aundefinedb");
    let step = realm.resume(pending, &[], Ok(text));
    let pending = realm.pending(step, args[1], "number");
    let step = realm.resume(pending, &[], Ok(Value::Number(-1.0)));
    let pending = realm.pending(step, args[0], "string");
    let BuiltinStep::Return(Value::Object(id)) =
        done(realm.resume(pending, &[], Ok(Value::Undefined)))
    else {
        panic!()
    };
    assert!(matches!(
        realm.heap.kind(id).unwrap(),
        ObjectKind::Array { length: 2, .. }
    ));
}

/// A later argument throw cannot retain the earlier numeric subject
/// or needle. Only the guest-visible conversion hint may be interned.
#[test]
fn abrupt_numeric_arguments() {
    let mut realm = Realm::new();
    let argument = realm.object();
    realm.text("number");
    let before = realm.heap.slot_count().unwrap();
    for n in 132..144 {
        let base = f64::from(n);
        let args = [Value::Number(base + 0.5), argument];
        let call = invoke(Value::Number(base + 0.25), &args);
        let step = realm.begin(StringMethod::IndexOf, call);
        let resume = realm.pending(step, argument, "number");
        assert_eq!(
            done(realm.resume(resume, &[], Err(argument))),
            BuiltinStep::Throw(argument)
        );
        assert_eq!(realm.heap.slot_count().unwrap(), before);
    }
}

/// Object conversion can return a nullish primitive in either text
/// position. A later throwing conversion must leave both spellings inline.
#[test]
fn abrupt_nullish_results() {
    let mut realm = Realm::new();
    let subject = realm.object();
    let needle = realm.object();
    let position = realm.object();
    realm.text("string");
    realm.text("number");
    let args = [needle, position];
    let call = invoke(subject, &args);
    let before = realm.heap.slot_count().unwrap();
    for a in [Value::Undefined, Value::Null] {
        for b in [Value::Undefined, Value::Null] {
            let step = realm.begin(StringMethod::IndexOf, call);
            let pending = realm.pending(step, subject, "string");
            let step = realm.resume(pending, &[], Ok(a));
            let pending = realm.pending(step, needle, "string");
            let step = realm.resume(pending, &[], Ok(b));
            let pending = realm.pending(step, position, "number");
            assert_eq!(
                done(realm.resume(pending, &[], Err(position))),
                BuiltinStep::Throw(position)
            );
            assert_eq!(realm.heap.slot_count().unwrap(), before);
        }
    }
}

/// A revoked new target cannot supply the fallback realm. A prototype
/// object or an abrupt return from the trap does not require that lookup.
#[test]
fn prototype_after_revocation() {
    let mut realm = Realm::new();
    let get = realm
        .heap
        .create_object(
            &Local,
            &mut realm.budget,
            ObjectKind::Builtin(Builtin::Reflect(ReflectMethod::Get)),
            None,
        )
        .unwrap();
    realm
        .heap
        .install_intrinsic(Intrinsic::ReflectGet, get)
        .unwrap();
    let (target, revoke) = realm
        .heap
        .create_revocable_proxy(
            &Local,
            &mut realm.budget,
            ProxyKind::Constructor,
            ProxySlots {
                target: realm.convert,
                handler: get,
            },
            None,
        )
        .unwrap();
    let args = [realm.text("text")];
    let call = Call {
        new_target: Some(target),
        ..invoke(Value::Undefined, &args)
    };
    let CallStep::Call {
        callee,
        args: request,
        resume,
        ..
    } = realm.begin(StringMethod::Constructor, call)
    else {
        panic!()
    };
    assert_eq!(callee, get);
    let name = realm.text("prototype");
    assert_eq!(
        request.as_ref(),
        [Value::Object(target), name, Value::Object(target)]
    );
    realm
        .heap
        .revoke_proxy(&Local, &mut realm.budget, revoke)
        .unwrap();
    let before = realm.heap.slot_count().unwrap();
    assert_eq!(done(realm.resume(resume, &[], Ok(Value::Null))), TYPE);
    assert_eq!(
        done(realm.resume(resume, &[], Err(args[0]))),
        BuiltinStep::Throw(args[0])
    );
    assert_eq!(realm.heap.slot_count().unwrap(), before);
    let BuiltinStep::Return(Value::Object(wrapper)) =
        done(realm.resume(resume, &[], Ok(Value::Object(get))))
    else {
        panic!()
    };
    assert_eq!(realm.heap.prototype(wrapper).unwrap(), Some(get));
    let ObjectKind::String(id) = realm.heap.kind(wrapper).unwrap() else {
        panic!()
    };
    assert_eq!(Value::String(id), args[0]);
}

/// Construction converts the argument before invoking an inherited
/// prototype getter. The getter observes the new target as its receiver.
#[test]
fn prototype_after_conversion() {
    let mut realm = Realm::new();
    let Value::Object(parent) = realm.object() else {
        panic!()
    };
    let method = StringMethod::Constructor;
    let target = realm
        .heap
        .create_object(
            &Local,
            &mut realm.budget,
            ObjectKind::Builtin(Builtin::String(method)),
            Some(parent),
        )
        .unwrap();
    let name = realm
        .heap
        .intern_str(&Local, &mut realm.budget, "prototype")
        .unwrap();
    let descriptor = Partial {
        change: Change::Getter(Some(realm.convert)),
        ..Partial::default()
    };
    assert!(
        realm
            .heap
            .define(
                &Local,
                &mut realm.budget,
                parent,
                PropertyKey::String(name),
                descriptor
            )
            .unwrap()
    );
    let args = [realm.object()];
    let text = realm.text("text");
    let call = Call {
        new_target: Some(target),
        ..invoke(Value::Undefined, &args)
    };
    let step = realm.begin(method, call);
    let pending = realm.pending(step, args[0], "string");
    let step = realm.resume(pending, &[], Ok(text));
    let pending = realm.called(step, Value::Object(target), &[]);
    // Neither a forged result nor a reply from another heap can publish a wrapper.
    let missing = ObjectId::new(u32::MAX);
    let mut other = Realm::new();
    let fuel = other.budget.used(Resource::Fuel);
    for reply in [Ok(Value::Undefined), Err(Value::Null)] {
        other.reject_resume(pending, &[], reply);
    }
    assert_eq!(other.budget.used(Resource::Fuel), fuel);
    for reply in [Ok(Value::Object(missing)), Err(Value::Object(missing))] {
        realm.reject_resume(pending, &[], reply);
    }
    let BuiltinStep::Return(Value::Object(wrapper)) =
        done(realm.resume(pending, &[], Ok(Value::Object(parent))))
    else {
        panic!()
    };
    assert_eq!(realm.heap.prototype(wrapper).unwrap(), Some(parent));
    let ObjectKind::String(id) = realm.heap.kind(wrapper).unwrap() else {
        panic!()
    };
    assert_eq!(Value::String(id), text);

    let before = realm.heap.slot_count().unwrap();
    for value in [
        Value::Number(132.25),
        Value::Undefined,
        Value::Boolean(false),
    ] {
        let call = Call {
            args: &[value],
            ..call
        };
        let step = realm.begin(method, call);
        let pending = realm.called(step, Value::Object(target), &[]);
        assert_eq!(
            done(realm.resume(pending, &[], Err(text))),
            BuiltinStep::Throw(text)
        );
        assert_eq!(realm.heap.slot_count().unwrap(), before);
    }

    let symbol = realm.heap.well_known(WellKnownSymbol::Match).unwrap();
    assert_eq!(
        done(realm.begin(
            method,
            Call {
                args: &[Value::Symbol(symbol)],
                ..call
            }
        )),
        TYPE
    );
    let call = Call { args: &[], ..call };
    let step = realm.begin(method, call);
    let pending = realm.called(step, Value::Object(target), &[]);
    assert_eq!(
        done(realm.resume(pending, &[], Err(text))),
        BuiltinStep::Throw(text)
    );
}

/// A missing replacement hook resumes subject and needle coercion before
/// register preparation. Callback results are converted in order and literal.
#[test]
fn replacement_callbacks_follow_hook_and_argument_coercion() {
    let mut realm = Realm::new();
    let subject = realm.object();
    let search = realm.object();
    let result = realm.object();
    let text = realm.text("abb");
    let needle = realm.text("b");
    let dollar = realm.text("$&");
    assert!(Ordinary::select(StringMethod::ReplaceAll).is_none());
    assert!(Ordinary::select(StringMethod::Replace).is_none());
    realm.add_getter(search, WellKnownSymbol::Replace);
    let args = [search, Value::Object(realm.convert)];
    let call = invoke(subject, &args);
    let step = ready(jillclimb_string_call::begin_work(
        &Local,
        &mut realm.budget,
        &mut realm.heap,
        Replacement::ReplaceAll,
        call,
    ))
    .unwrap();
    let pending = realm.called(run(step), search, &[]);
    let step = realm.work(&mut [], pending, Value::Undefined);
    let pending = realm.pending(run(step), subject, "string");
    let step = realm.work(&mut [], pending, text);
    let pending = realm.pending(run(step), search, "string");
    let WorkStep::Prepare { slots: 2, resume } = realm.work(&mut [], pending, needle) else {
        panic!()
    };
    let mut registers = [Value::Undefined; 2];
    let mut step = realm.work(&mut registers, resume, Value::Undefined);
    for (offset, value) in [(1.0, dollar), (2.0, Value::Number(9.0))] {
        let pending = realm.called(
            run(step),
            Value::Undefined,
            &[needle, Value::Number(offset), text],
        );
        step = realm.work(&mut registers, pending, result);
        let pending = realm.pending(run(step), result, "string");
        step = realm.work(&mut registers, pending, value);
    }
    assert_eq!(done(run(step)), BuiltinStep::Return(realm.text("a$&9")));
}

/// A textual `BigInt`, including one produced by a guest, uses the saved
/// integer formatter. Numeric index conversion rejects `BigInt` directly.
#[test]
fn integer_coercion_respects_operand_type() {
    let mut realm = Realm::new();
    let formatter = realm
        .heap
        .create_object(
            &Local,
            &mut realm.budget,
            ObjectKind::Builtin(Builtin::BigInt(BigIntMethod::ToString)),
            None,
        )
        .unwrap();
    realm
        .heap
        .install_intrinsic(Intrinsic::BigIntToString, formatter)
        .unwrap();
    let bigint = Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(1));
    let object = realm.object();
    let text = realm.text("123");
    let start = realm.text("1");
    for arg in [bigint, object] {
        let args = [arg];
        let call = invoke(Value::Null, &args);
        let mut step = realm.begin(StringMethod::Constructor, call);
        if arg == object {
            let pending = realm.pending(step, object, "string");
            step = realm.resume(pending, &[], Ok(bigint));
        }
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!()
        };
        assert_eq!(callee, formatter);
        assert_eq!(receiver, bigint);
        assert!(args.as_ref().is_empty());
        assert_eq!(
            done(realm.resume(resume, &[], Ok(text))),
            BuiltinStep::Return(text)
        );
    }
    let args = [start];
    let call = invoke(bigint, &args);
    let CallStep::Call { callee, resume, .. } = realm.begin(StringMethod::StartsWith, call) else {
        panic!()
    };
    assert_eq!(callee, formatter);
    assert_eq!(
        done(realm.resume(resume, &[], Ok(text))),
        BuiltinStep::Return(Value::Boolean(true))
    );
    assert_eq!(
        done(realm.begin(StringMethod::At, invoke(text, &[bigint]))),
        TYPE
    );
}

/// Unchanged case conversions need no spare storage. The full input must
/// still be traversed and a change in just the last unit needs capacity.
#[test]
fn full_heap_case_conversion() {
    let input = [0xd83c, 0xdf31, 0xd800, 0, u16::from(b'Z')];
    let bytes = size_of::<jillclimb_heap::HeapSlot>() + size_of_val(&input);
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::MemoryBytes, Limit::Finite(bytes));
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&Local, &mut budget, 1, input.len())).unwrap();
        let id = heap.intern(&Local, &mut budget, &input).unwrap();
        let value = Value::String(id);
        let call = invoke(value, &[]);
        let result = ready(jillclimb_string_call::begin(
            &Local,
            &mut budget,
            &mut heap,
            Ordinary::select(StringMethod::ToUpperCase).unwrap(),
            call,
        ))
        .unwrap();
        assert_eq!(done(result), BuiltinStep::Return(value));
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        let exact = budget.used(Resource::Fuel);

        assert!(matches!(
            ready(jillclimb_string_call::begin(
                &Local,
                &mut budget,
                &mut heap,
                Ordinary::select(StringMethod::ToLowerCase).unwrap(),
                call,
            )),
            Err(Fault::Exhausted(Resource::MemoryBytes))
        ));
        assert_eq!(heap.string(id).unwrap(), input);
        assert_eq!(heap.slot_count().unwrap(), 1);

        for fuel in [exact - 1, exact] {
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            ready(heap.reserve(&Local, &mut budget, 1, input.len())).unwrap();
            let id = heap.intern(&Local, &mut budget, &input).unwrap();
            let value = Value::String(id);
            let result = ready(jillclimb_string_call::begin(
                &Local,
                &mut budget,
                &mut heap,
                Ordinary::select(StringMethod::ToUpperCase).unwrap(),
                invoke(value, &[]),
            ));
            if fuel == exact {
                assert_eq!(done(result.unwrap()), BuiltinStep::Return(value));
            } else {
                assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
            }
            assert_eq!(heap.string(id).unwrap(), input);
            assert_eq!(heap.slot_count().unwrap(), 1);
            assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        }
    }
}

/// A converted subject cannot escape as the same local ID on another heap.
#[test]
fn foreign_subject_reply() {
    let mut a = Realm::new();
    let mut b = Realm::new();
    let subject = a.object();
    assert_eq!(b.object(), subject);
    let call = invoke(subject, &[]);
    let step = a.begin(StringMethod::Trim, call);
    let pending = a.pending(step, subject, "string");
    let step = b.begin(StringMethod::Trim, call);
    let _ = b.pending(step, subject, "string");
    let value = a.text("subject");
    assert_eq!(value, b.text("foreign"));
    let fuel = b.budget.used(Resource::Fuel);
    b.reject_resume(pending, &[], Ok(value));
    assert_eq!(b.budget.used(Resource::Fuel), fuel);
    assert_eq!(
        done(a.resume(pending, &[], Ok(value))),
        BuiltinStep::Return(value)
    );
}
