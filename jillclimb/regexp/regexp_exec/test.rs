#![cfg(test)]
#![forbid(unsafe_code)]

use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Builtin, ObjectMethod, RegExpMethod, WellKnownSymbol};
use policy::{Budget, Policy};
use property::{Descriptor, Kind, Partial};
use regexp_exec::{Resume, begin, method, resume};
use regexp_instance::{LastIndex, compile, create};
use value::{ObjectId, PropertyKey, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const FUNCTION: ObjectKind = ObjectKind::Builtin(Builtin::Object(ObjectMethod::ValueOf));

struct Realm {
    heap: Heap<Local>,
    budget: Budget,
}
impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 32, 64)).unwrap();
        Self { heap, budget }
    }

    fn text(&mut self, text: &str) -> StringId {
        self.heap
            .intern_str(&Local, &mut self.budget, text)
            .unwrap()
    }

    fn object(&mut self, kind: ObjectKind) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, kind, None)
            .unwrap()
    }

    fn define(&mut self, id: ObjectId, key: PropertyKey, desc: Partial) {
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, desc)
                .unwrap()
        );
    }

    fn convert(&mut self) -> (ObjectId, ObjectId) {
        let callable = self.object(FUNCTION);
        let id = self.object(ObjectKind::Ordinary);
        let hook = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
        self.define(id, hook, Descriptor::data(Value::Object(callable)).into());
        (id, callable)
    }

    fn method(&mut self, id: ObjectId, action: RegExpMethod, input: Value) -> CallStep<Resume> {
        let call = Call {
            receiver: Value::Object(id),
            new_target: None,
            args: &[input],
        };
        ready(method(
            &Local,
            &mut self.budget,
            &mut self.heap,
            action,
            call,
        ))
        .unwrap()
    }

    fn pass(&mut self, state: Resume, value: Value) -> CallStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            state,
            Ok(value),
        ))
        .unwrap()
    }
}

fn callback(
    step: CallStep<Resume>,
    expected: ObjectId,
    object: ObjectId,
    arguments: &[Value],
) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(callee, expected);
    assert_eq!(receiver, Value::Object(object));
    assert_eq!(args.as_ref(), arguments);
    resume
}

fn finish(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(outcome) = step else {
        panic!("{step:?}")
    };
    outcome
}

/// The intrinsic exec checks internal slots before converting its argument.
/// Test converts first and sees the new exec getter installed by conversion.
#[test]
fn test_and_intrinsic_exec() {
    let mut f = Realm::new();
    let id = f.object(ObjectKind::Ordinary);
    let (arg, convert) = f.convert();
    assert_eq!(
        finish(f.method(id, RegExpMethod::Exec, Value::Object(arg))),
        TYPE_ERROR
    );
    let hint = Value::String(f.text("string"));
    let state = callback(
        f.method(id, RegExpMethod::Test, Value::Object(arg)),
        convert,
        arg,
        &[hint],
    );
    let getter = f.object(FUNCTION);
    let key = PropertyKey::String(f.text("exec"));
    f.define(
        id,
        key,
        Descriptor {
            configurable: true,
            enumerable: false,
            kind: Kind::Accessor {
                get: Some(getter),
                set: None,
            },
        }
        .into(),
    );
    let state = callback(f.pass(state, Value::Number(42.0)), getter, id, &[]);
    let run = f.object(FUNCTION);
    let arg = Value::String(f.text("42"));
    let state = callback(f.pass(state, Value::Object(run)), run, id, &[arg]);
    assert_eq!(
        finish(f.pass(state, Value::Object(id))),
        BuiltinStep::Return(Value::Boolean(true))
    );
}

/// Custom exec accepts only object or null, preserving object and throw
/// identity even on a generic receiver.
#[test]
fn override_result() {
    let mut f = Realm::new();
    let id = f.object(ObjectKind::Ordinary);
    let run = f.object(FUNCTION);
    let key = PropertyKey::String(f.text("exec"));
    f.define(id, key, Descriptor::data(Value::Object(run)).into());
    let input = f.text("text");
    for (result, want) in [
        (
            Ok(Value::Object(run)),
            BuiltinStep::Return(Value::Object(run)),
        ),
        (Ok(Value::Null), BuiltinStep::Return(Value::Null)),
        (Ok(Value::String(input)), TYPE_ERROR),
        (Ok(Value::Undefined), TYPE_ERROR),
        (
            Err(Value::Object(id)),
            BuiltinStep::Throw(Value::Object(id)),
        ),
    ] {
        let step = ready(begin(&Local, &mut f.budget, &mut f.heap, id, input)).unwrap();
        let state = callback(step, run, id, &[Value::String(input)]);
        let step = ready(resume(&Local, &mut f.budget, &mut f.heap, state, result)).unwrap();
        assert_eq!(finish(step), want);
    }
}

/// Recompiling and changing the index during its conversion replaces the
/// matcher. Native execution uses the returned index and current writability.
#[test]
fn index_conversion_precedes_reading_matcher() {
    for writable in [false, true] {
        let mut f = Realm::new();
        let source = f.text("a");
        let flags = f.text("");
        let BuiltinStep::Return(Value::Object(id)) =
            ready(create(&Local, &mut f.budget, &mut f.heap, source, flags)).unwrap()
        else {
            panic!("instance")
        };
        let (index, convert) = f.convert();
        let key = PropertyKey::String(f.text("lastIndex"));
        f.define(id, key, Partial::value(Value::Object(index)));
        let input = Value::String(f.text("bb"));
        let hint = Value::String(f.text("number"));
        let state = callback(
            f.method(id, RegExpMethod::Test, input),
            convert,
            index,
            &[hint],
        );
        let args = [Value::String(f.text("b")), Value::String(f.text("g"))];
        let call = Call {
            receiver: Value::Object(id),
            new_target: None,
            args: &args,
        };
        assert_eq!(
            ready(compile(&Local, &mut f.budget, &mut f.heap, call)).unwrap(),
            BuiltinStep::Return(Value::Object(id))
        );
        f.define(
            id,
            key,
            Descriptor {
                configurable: false,
                enumerable: false,
                kind: Kind::Data {
                    value: Value::Number(99.0),
                    writable,
                },
            }
            .into(),
        );
        let exec = PropertyKey::String(f.text("exec"));
        f.define(id, exec, Descriptor::data(Value::Object(convert)).into());
        let result = finish(f.pass(state, Value::Number(1.0)));
        let last = LastIndex::get(&Local, &mut f.budget, &f.heap, id).unwrap();
        if writable {
            assert_eq!(result, BuiltinStep::Return(Value::Boolean(true)));
            assert_eq!(last.value, Value::Number(2.0));
        } else {
            assert_eq!(result, TYPE_ERROR);
            assert_eq!(last.value, Value::Number(99.0));
        }
    }
}
