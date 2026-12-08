//! Malformed and bounded typed fields of suspended async Array factories.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::{TryReserveError, VecDeque};
use std::convert::Infallible;

use jillclimb_array_from::{AwaitPoint, Factory, Operation, Parked};
use jillclimb_array_from_async::Resume;
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_host::{Local, run};
use jillclimb_intrinsic::{ArrayMethod, Builtin, Intrinsic};
use jillclimb_iterator_record::{Await, Record};
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_programs::Programs;
use jillclimb_promise_objects::Capability;
use jillclimb_property::{Descriptor, Kind};
use jillclimb_snapshot::{Atom, Checkpoint, Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{ObjectId, PropertyKey, Value};
use jillclimb_vm_call::Native;

const VERSION: u32 = 1;
type Error = SnapshotError<TryReserveError, Infallible>;

#[derive(Clone, Default)]
struct Fields(VecDeque<Atom>);

impl Writer for Fields {
    type Error = Infallible;

    fn write(&mut self, atom: Atom) -> Result<(), Infallible> {
        self.0.push_back(atom);
        Ok(())
    }
}

impl Reader for Fields {
    type Error = Infallible;

    fn read(&mut self) -> Result<Option<Atom>, Infallible> {
        Ok(self.0.pop_front())
    }
}

struct Case {
    heap: Heap<Local>,
    budget: Budget,
    cap: Capability,
    callee: ObjectId,
    receiver: ObjectId,
    items: ObjectId,
    mapper: ObjectId,
    target: ObjectId,
    owner: ObjectId,
}

impl Case {
    fn new(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let receiver = heap.intrinsic(Intrinsic::Array).unwrap();
        let ctor = heap.intrinsic(Intrinsic::Object).unwrap();
        run(heap.reserve(&Local, &mut budget, 20, 10)).unwrap();
        let mapper = heap
            .create_bound_function(&Local, &mut budget, ctor, None, Value::Null, &[])
            .unwrap();
        let kind = ObjectKind::Builtin(Builtin::Array(ArrayMethod::FromAsync));
        let callee = heap.create_object(&Local, &mut budget, kind, None).unwrap();
        let items = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let cap = run(Capability::intrinsic(&Local, &mut budget, &mut heap)).unwrap();
        let kind = ObjectKind::Array {
            length: 1,
            writable: true,
        };
        let target = heap.create_object(&Local, &mut budget, kind, None).unwrap();
        let owner = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        Self {
            heap,
            budget,
            cap,
            callee,
            receiver,
            items,
            mapper,
            target,
            owner,
        }
    }

    fn native(&self, point: AwaitPoint) -> Native {
        self.awaiting(Parked {
            target: self.target,
            index: Length::new(0).unwrap(),
            point,
        })
    }

    fn awaiting(&self, parked: Parked) -> Native {
        let state = Resume::restore(self.cap, parked).unwrap();
        Native::awaiting_array(
            jillclimb_value::RealmId::PRIMARY,
            self.callee,
            Value::Object(self.receiver),
            state,
        )
    }

    fn indexed(&self, mapped: bool) -> AwaitPoint {
        AwaitPoint::Indexed {
            source: Receiver::new(Value::Object(self.items)).unwrap(),
            length: Length::new(1).unwrap(),
            mapped,
        }
    }

    fn write(&self, native: &Native) -> (Checkpoint, Fields) {
        let mut fields = Fields::default();
        let mut out = Encoder::new(&Local, &mut fields, &self.budget, VERSION).unwrap();
        jillclimb_array_await::write(&mut out, native).unwrap();
        (out.finish().unwrap(), fields)
    }

    fn read(
        &self,
        checkpoint: &Checkpoint,
        mut fields: Fields,
        policy: &Policy,
        args: &[Value],
    ) -> Result<Native, Error> {
        let (mut input, _) = Decoder::new(&Local, &mut fields, checkpoint, policy, VERSION)?;
        let native = jillclimb_array_await::read(&mut input, &self.heap, &Programs::new())?;
        let callbacks =
            jillclimb_array_await::check(&self.heap, self.owner, &native, args, |value| {
                self.heap.check_value(value)
            })?;
        assert_eq!(callbacks, self.cap.callbacks);
        input.finish()?;
        Ok(native)
    }

    /// Decode the last legal position in this phase, rejecting one past it.
    fn restore_limit(&self, parked: Parked) -> jillclimb_array_from::Resume {
        let (cp, fields) = self.write(&self.awaiting(parked));
        let mut past = fields.clone();
        let index = u64::try_from(parked.index.get()).unwrap();
        assert_eq!(past.0[8], Atom::U64(index));
        past.0[8] = Atom::U64(index + 1);
        let args = [Value::Object(self.items), Value::Object(self.mapper)];
        let policy = self.budget.policy();
        assert!(matches!(
            self.read(&cp, past, policy, &args),
            Err(SnapshotError::Invalid)
        ));
        let restored = self.read(&cp, fields, policy, &args).unwrap();
        let (_, _, state) = restored.parked_array().unwrap();
        state.parked().unwrap().resume().unwrap()
    }

    /// Model a constructor returning the source and a mapper resolving to
    /// that same object. Start one element below the safe-integer ceiling.
    fn last_element(&mut self, point: AwaitPoint) -> Operation {
        self.receiver = self.mapper;
        self.target = self.items;
        let next = self.restore_limit(Parked {
            target: self.target,
            index: Length::new((1 << 53) - 2).unwrap(),
            point,
        });
        let items = Value::Object(self.items);
        let step = self.proceed(next, Ok(items));
        assert_eq!(
            self.property(&b"9007199254740990".map(u16::from)),
            Some(items)
        );
        assert_eq!(self.property(&b"9007199254740991".map(u16::from)), None);
        step
    }

    fn proceed(
        &mut self,
        next: jillclimb_array_from::Resume,
        result: Result<Value, Value>,
    ) -> Operation {
        let call = Call {
            receiver: Value::Object(self.receiver),
            new_target: None,
            args: &[Value::Object(self.items), Value::Object(self.mapper)],
        };
        let mut factory =
            Factory::new(&Local, &mut self.budget, &mut self.heap, call, |_, _, _| {
                panic!("restored copy cannot repeat construction")
            });
        run(factory.proceed(next, result)).unwrap()
    }

    fn property(&mut self, name: &[u16]) -> Option<Value> {
        let descriptor = self
            .heap
            .own_units(&Local, &mut self.budget, self.target, name)
            .unwrap()?;
        let Kind::Data {
            value,
            writable: true,
        } = descriptor.kind
        else {
            panic!("expected writable data property")
        };
        assert!(descriptor.enumerable && descriptor.configurable);
        Some(value)
    }
}

/// An image can encode only an await. Restored factories retain signed
/// zeros and output identity and cannot publish the promise a second time.
#[test]
fn await_points() {
    for policy in [Policy::default(), Policy::permissive()] {
        let case = Case::new(&policy);
        let record = Record::captured(case.items, Some(case.mapper));
        let args = [Value::Object(case.items), Value::Object(case.mapper)];
        let close = |why| AwaitPoint::Iterator(record, Await::Close(why));
        for point in [
            case.indexed(false),
            case.indexed(true),
            AwaitPoint::Iterator(record, Await::Next),
            AwaitPoint::Mapped(record),
            close(BuiltinStep::Error(ErrorKind::Type)),
            close(BuiltinStep::Throw(Value::Number(-0.0))),
            close(BuiltinStep::Throw(Value::Object(case.cap.promise))),
        ] {
            let (checkpoint, original) = case.write(&case.native(point));
            let mut native = case
                .read(&checkpoint, original.clone(), &policy, &args)
                .unwrap();
            assert_eq!(
                native.park_output::<Infallible>().unwrap(),
                (None, Value::Undefined)
            );
            assert_eq!(case.write(&native).1.0, original.0);
            for end in 0..original.0.len() {
                let mut short = original.clone();
                short.0.truncate(end);
                assert!(matches!(
                    case.read(&checkpoint, short, &policy, &args),
                    Err(SnapshotError::Incomplete)
                ));
            }
        }
        let mut fields = Fields::default();
        let mut out = Encoder::new(&Local, &mut fields, &case.budget, VERSION).unwrap();
        assert!(
            jillclimb_array_await::write(
                &mut out,
                &Native::awaiting_return(jillclimb_value::RealmId::PRIMARY, case.owner)
            )
            .is_err()
        );
    }
}

/// Corrupt links, impossible stages and missing mappers cannot become
/// executable even with optional limits disabled.
#[test]
fn malformed_links() {
    for policy in [Policy::default(), Policy::permissive()] {
        let case = Case::new(&policy);
        let items = Value::Object(case.items);
        let args = [items, Value::Object(case.mapper)];
        let (cp, fields) = case.write(&case.native(case.indexed(true)));
        let object = |id: ObjectId| Atom::U32(id.index());
        for (slot, atom) in [
            (1, object(case.mapper)),
            (3, object(case.owner)),
            (4, object(case.items)),
            (5, object(case.cap.callbacks.reject)),
            (6, object(case.cap.callbacks.resolve)),
            (7, object(case.items)),
            (8, Atom::U64(1)),
            (8, Atom::U64(u64::MAX)),
            (9, Atom::U8(255)),
            (10, Atom::U8(1)),
            (11, object(case.target)),
            (12, Atom::U64(0)),
            (12, Atom::U64(1 << 32)),
        ] {
            let mut changed = fields.clone();
            changed.0[slot] = atom;
            assert!(
                case.read(&cp, changed, &policy, &args).is_err(),
                "slot {slot}"
            );
        }
        for invalid in [
            &[][..],
            &[items],
            &[items, items],
            &[items, Value::Null],
            &[Value::Null, args[1]],
            &[items, args[1], Value::Object(case.target)],
        ] {
            assert!(matches!(
                case.read(&cp, fields.clone(), &policy, invalid),
                Err(SnapshotError::Fault(Fault::InvalidState))
            ));
        }
        let record = Record::captured(case.items, Some(case.mapper));
        let (cp, fields) = case.write(&case.native(AwaitPoint::Iterator(record, Await::Next)));
        for (slot, atom) in [
            (8, Atom::U64((1 << 53) - 1)),
            (9, Atom::U8(6)),
            (10, object(case.target)),
            (10, object(case.cap.promise)),
            (11, object(case.items)),
            (11, object(case.cap.callbacks.resolve)),
        ] {
            let mut changed = fields.clone();
            changed.0[slot] = atom;
            assert!(
                case.read(&cp, changed, &policy, &args).is_err(),
                "slot {slot}"
            );
        }
    }
}

/// A custom constructor can return an earlier object. Verifying a bound
/// constructor consumes snapshot work at each hop, including the target.
#[test]
fn constructor_work() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut case = Case::new(&policy);
        case.receiver = case.mapper;
        case.target = case.items;
        let args = [Value::Object(case.items)];
        let (cp, fields) = case.write(&case.native(case.indexed(false)));
        for (resource, bound) in [
            (Resource::SnapshotWork, fields.0.len() + 2),
            (Resource::SnapshotBytes, cp.bytes()),
        ] {
            for limit in 0..=bound {
                let mut ceiling = policy.clone();
                ceiling.set(resource, Limit::Finite(limit));
                let result = case.read(&cp, fields.clone(), &ceiling, &args);
                if limit == bound {
                    result.unwrap();
                } else {
                    assert!(
                        matches!(result, Err(SnapshotError::Fault(Fault::Exhausted(hit))) if hit == resource)
                    );
                }
            }
        }
    }
}

/// A retained wrapper must preserve the primitive's kind and signed
/// zero, and must have been created after the factory began.
#[test]
fn retained_wrapper() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut case = Case::new(&policy);
        let wrapper = case.target;
        case.receiver = case.mapper;
        case.target = case.items;
        case.heap
            .set_kind(wrapper, ObjectKind::Number(-0.0))
            .unwrap();
        let point = AwaitPoint::Indexed {
            source: Receiver::new(Value::Object(wrapper)).unwrap(),
            length: Length::MAX,
            mapped: false,
        };
        let (cp, fields) = case.write(&case.native(point));
        case.read(&cp, fields.clone(), &policy, &[Value::Number(-0.0)])
            .unwrap();
        for wrong in [
            Value::Number(0.0),
            Value::Boolean(false),
            Value::Object(case.items),
        ] {
            assert!(matches!(
                case.read(&cp, fields.clone(), &policy, &[wrong]),
                Err(SnapshotError::Fault(Fault::InvalidState))
            ));
        }
        case.heap
            .set_kind(case.items, ObjectKind::Number(-0.0))
            .unwrap();
        let mut early = fields;
        early.0[11] = Atom::U32(case.items.index());
        assert!(matches!(
            case.read(&cp, early, &policy, &[Value::Number(-0.0)]),
            Err(SnapshotError::Fault(Fault::InvalidState))
        ));
    }
}

/// At the safe-integer ceiling an array-like copy sets the exact
/// captured length and completes without reading another element.
#[test]
fn indexed_ceiling() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut case = Case::new(&policy);
        let items = Value::Object(case.items);
        let step = case.last_element(AwaitPoint::Indexed {
            source: Receiver::new(items).unwrap(),
            length: Length::MAX,
            mapped: true,
        });
        assert!(
            matches!(step, Operation::Run(CallStep::Complete(BuiltinStep::Return(value))) if value == items)
        );
        assert_eq!(
            case.property(&b"length".map(u16::from)),
            Some(Value::Number(9_007_199_254_740_991.0))
        );
    }
}

/// At the same ceiling an iterator closes without another next.
/// Rejection during close cannot replace the original `TypeError`,
/// even after saving and restoring the pending return.
#[test]
fn iterator_ceiling() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut case = Case::new(&policy);
        let close = case.heap.intrinsic(Intrinsic::Object).unwrap();
        let key = case
            .heap
            .intern_str(&Local, &mut case.budget, "return")
            .unwrap();
        let method = Descriptor::data(Value::Object(close)).into();
        let key = PropertyKey::String(key);
        assert!(
            case.heap
                .define(&Local, &mut case.budget, case.items, key, method)
                .unwrap()
        );

        let record = Record::captured(case.items, Some(case.mapper));
        let step = case.last_element(AwaitPoint::Mapped(record));
        assert_eq!(case.property(&b"length".map(u16::from)), None);
        let Operation::Run(CallStep::Call {
            callee,
            receiver,
            args: Arguments::None,
            resume,
        }) = step
        else {
            panic!("expected iterator return")
        };
        let items = Value::Object(case.items);
        assert_eq!((callee, receiver), (close, items));
        assert!(resume.parked().is_none());
        let Operation::Await(value, next) = case.proceed(resume, Ok(items)) else {
            panic!("expected to await return")
        };
        assert_eq!(value, items);
        let parked = next.parked().unwrap();
        assert_eq!(parked.index, Length::MAX);
        let next = case.restore_limit(parked);
        assert!(matches!(
            case.proceed(next, Err(Value::Null)),
            Operation::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)))
        ));
    }
}
