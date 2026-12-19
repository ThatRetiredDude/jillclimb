#![cfg(test)]
#![forbid(unsafe_code)]

use std::future::pending;
use std::io;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Waker};

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, StringMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Host, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_string_builtin::Wrapper;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const TYPE: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const RANGE: BuiltinStep = BuiltinStep::Error(ErrorKind::Range);

struct State {
    host: Provider,
    heap: OwnedHeap<Provider>,
    budget: OwnedBudget,
}

impl State {
    fn new(policy: &Policy) -> Self {
        Self {
            host: Provider::default(),
            heap: Heap::new(),
            budget: Budget::new(policy),
        }
    }

    fn install(&mut self, intrinsics: &[Intrinsic]) {
        let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + intrinsics.len();
        ready(self.heap.reserve(&self.host, &mut self.budget, slots, 0)).unwrap();
        self.heap
            .initialize_roots(&self.host, &mut self.budget)
            .unwrap();
        for &intrinsic in intrinsics {
            let proto = self
                .heap
                .create_object(&self.host, &mut self.budget, ObjectKind::Ordinary, None)
                .unwrap();
            self.heap.install_intrinsic(intrinsic, proto).unwrap();
        }
    }

    fn input(&mut self, units: &[u16]) -> Value {
        ready(
            self.heap
                .reserve(&self.host, &mut self.budget, 1, units.len()),
        )
        .unwrap();
        Value::String(
            self.heap
                .intern(&self.host, &mut self.budget, units)
                .unwrap(),
        )
    }

    fn call(&mut self, method: StringMethod, receiver: Value, args: &[Value]) -> BuiltinStep {
        ready(self.start(method, receiver, args)).unwrap()
    }

    async fn start(
        &mut self,
        method: StringMethod,
        receiver: Value,
        args: &[Value],
    ) -> Result<BuiltinStep, Fault<io::Error>> {
        jillclimb_string_builtin::call(
            &self.host,
            &mut self.budget,
            &mut self.heap,
            method,
            Call {
                receiver,
                new_target: None,
                args,
            },
        )
        .await
    }

    async fn join(&mut self, part: Value) -> Result<BuiltinStep, Fault<io::Error>> {
        jillclimb_string_builtin::join(
            &self.host,
            &mut self.budget,
            &mut self.heap,
            part,
            &[part; 2],
        )
        .await
    }

    fn units(&mut self, method: StringMethod, receiver: Value, args: &[Value]) -> &[u16] {
        let BuiltinStep::Return(Value::String(id)) = self.call(method, receiver, args) else {
            panic!("expected a string")
        };
        self.heap.string(id).unwrap()
    }

    fn property(&mut self, object: ObjectId, name: &str) -> Value {
        let units = name.encode_utf16().collect::<Vec<_>>();
        let key = self
            .heap
            .find(&self.host, &mut self.budget, &units)
            .unwrap()
            .unwrap();
        let descriptor = self
            .heap
            .own(
                &self.host,
                &mut self.budget,
                object,
                PropertyKey::String(key),
            )
            .unwrap()
            .unwrap();
        let Kind::Data { value, .. } = descriptor.kind else {
            panic!()
        };
        value
    }

    fn object(&mut self) -> ObjectId {
        ready(self.heap.reserve(&self.host, &mut self.budget, 1, 0)).unwrap();
        self.heap
            .create_object(&self.host, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap()
    }

    fn string_constructor(&mut self, parent: Option<ObjectId>) -> ObjectId {
        ready(self.heap.reserve(&self.host, &mut self.budget, 1, 0)).unwrap();
        let kind = ObjectKind::Builtin(Builtin::String(StringMethod::Constructor));
        self.heap
            .create_object(&self.host, &mut self.budget, kind, parent)
            .unwrap()
    }

    fn array(&mut self, values: &[Value]) -> Value {
        let length = u32::try_from(values.len()).unwrap();
        ready(self.heap.reserve(
            &self.host,
            &mut self.budget,
            1 + 2 * values.len(),
            10 * values.len(),
        ))
        .unwrap();
        let array = self
            .heap
            .create_object(
                &self.host,
                &mut self.budget,
                ObjectKind::Array {
                    length,
                    writable: true,
                },
                None,
            )
            .unwrap();
        for (i, &value) in values.iter().enumerate() {
            let id = self
                .heap
                .intern_index(&self.host, &mut self.budget, u32::try_from(i).unwrap())
                .unwrap();
            assert!(
                self.heap
                    .define(
                        &self.host,
                        &mut self.budget,
                        array,
                        PropertyKey::String(id),
                        Descriptor::data(value).into()
                    )
                    .unwrap()
            );
        }
        Value::Object(array)
    }
}

#[derive(Default)]
struct Provider {
    request: Mutex<Request>,
    extent: Arc<Mutex<(isize, isize)>>,
}

impl Host for Provider {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        matches!(*self.request.lock().unwrap(), Request::Cancel)
    }
}

impl HeapHost for Provider {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Units;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Local.heap_slots(count).await.map_err(io::Error::other)
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        let request = *self.request.lock().unwrap();
        let count = match request {
            Request::Refuse => return Err(io::ErrorKind::OutOfMemory.into()),
            Request::Pending => return pending().await,
            Request::Short => count.saturating_sub(1),
            Request::Long => count.saturating_add(1),
            Request::CancelOnPoll => {
                *self.request.lock().unwrap() = Request::Cancel;
                return pending().await;
            }
            Request::Ready | Request::Cancel => count,
        };
        let data = Local
            .string_units(count.checked_add(1).unwrap())
            .await
            .map_err(io::Error::other)?;
        Ok(Units {
            data,
            count,
            extent: Arc::clone(&self.extent),
        })
    }
}

/// Vary the exposed lengths after admission without changing the backing storage.
struct Units {
    data: Vec<u16>,
    count: usize,
    extent: Arc<Mutex<(isize, isize)>>,
}

impl AsRef<[u16]> for Units {
    fn as_ref(&self) -> &[u16] {
        let len = self
            .count
            .checked_add_signed(self.extent.lock().unwrap().0)
            .unwrap();
        &self.data[..len]
    }
}

impl AsMut<[u16]> for Units {
    fn as_mut(&mut self) -> &mut [u16] {
        let len = self
            .count
            .checked_add_signed(self.extent.lock().unwrap().1)
            .unwrap();
        &mut self.data[..len]
    }
}

#[derive(Clone, Copy, Default)]
enum Request {
    #[default]
    Ready,
    Refuse,
    Short,
    Long,
    Pending,
    Cancel,
    CancelOnPoll,
}

/// The constructor distinguishes no arguments from explicit undefined.
/// The non-generic extractors require a primitive or branded String object.
#[test]
fn constructor_and_brand() {
    let mut state = State::new(&Policy::default());
    assert_eq!(
        state.units(StringMethod::Constructor, Value::Null, &[]),
        &[]
    );
    assert_eq!(
        state.units(StringMethod::Constructor, Value::Null, &[Value::Undefined]),
        "undefined".encode_utf16().collect::<Vec<_>>()
    );
    let Value::String(string) = state.input(&[0xdc00]) else {
        panic!()
    };
    ready(state.heap.reserve(&state.host, &mut state.budget, 2, 0)).unwrap();
    let boxed = state
        .heap
        .create_object(
            &state.host,
            &mut state.budget,
            ObjectKind::String(string),
            None,
        )
        .unwrap();
    let ordinary = state
        .heap
        .create_object(
            &state.host,
            &mut state.budget,
            ObjectKind::Ordinary,
            Some(boxed),
        )
        .unwrap();
    for method in [StringMethod::ValueOf, StringMethod::ToString] {
        assert_eq!(
            state.call(method, Value::Object(boxed), &[]),
            BuiltinStep::Return(Value::String(string))
        );
        assert_eq!(state.call(method, Value::Object(ordinary), &[]), TYPE);
    }
    assert_eq!(state.call(StringMethod::Trim, Value::Null, &[]), TYPE);
}

/// Immediate construction uses the inherited data prototype or the intrinsic.
/// A Symbol fails before prototype lookup. A getter requires a guest continuation.
#[test]
fn immediate_construction() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut state = State::new(&policy);
        state.install(&[Intrinsic::StringPrototype]);
        let fallback = state.heap.intrinsic(Intrinsic::StringPrototype).unwrap();
        let parent = state.object();
        let payload = state.input(&[0xdc00, 0, 0xd800]);
        let Value::String(name) = state.input(&b"prototype".map(u16::from)) else {
            panic!()
        };
        let ctor = StringMethod::Constructor;
        let target = state.string_constructor(Some(parent));
        ready(state.heap.reserve(&state.host, &mut state.budget, 2, 0)).unwrap();
        let symbol = state
            .heap
            .create_symbol(&state.host, &mut state.budget, None)
            .unwrap();
        let set = |state: &mut State, descriptor: Descriptor| {
            assert!(
                state
                    .heap
                    .define(
                        &state.host,
                        &mut state.budget,
                        parent,
                        PropertyKey::String(name),
                        descriptor.into()
                    )
                    .unwrap()
            );
        };
        let construct = |state: &mut State, method, arg| {
            ready(jillclimb_string_builtin::call(
                &state.host,
                &mut state.budget,
                &mut state.heap,
                method,
                Call {
                    receiver: Value::Undefined,
                    new_target: Some(target),
                    args: &[arg],
                },
            ))
        };
        set(
            &mut state,
            Descriptor {
                configurable: true,
                enumerable: false,
                kind: Kind::Accessor {
                    get: Some(target),
                    set: None,
                },
            },
        );
        let slots = state.heap.slot_count().unwrap();
        let memory = state.budget.used(Resource::MemoryBytes);
        assert_eq!(
            construct(&mut state, ctor, Value::Symbol(symbol)).unwrap(),
            TYPE
        );
        assert_eq!(
            construct(&mut state, StringMethod::FromCodePoint, Value::Number(65.)).unwrap(),
            TYPE
        );
        assert!(matches!(
            construct(&mut state, ctor, Value::Number(12.5)),
            Err(Fault::Unsupported)
        ));
        assert_eq!(state.heap.slot_count().unwrap(), slots);
        assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
        for (value, prototype) in [(Value::Object(parent), parent), (Value::Null, fallback)] {
            set(&mut state, Descriptor::data(value));
            let BuiltinStep::Return(Value::Object(id)) =
                construct(&mut state, ctor, payload).unwrap()
            else {
                panic!()
            };
            assert_eq!(state.heap.prototype(id).unwrap(), Some(prototype));
            assert_eq!(
                state.call(StringMethod::ValueOf, Value::Object(id), &[]),
                BuiltinStep::Return(payload)
            );
        }
    }
}

/// Invalid payload and prototype handles cannot turn into valid handles
/// during growth or publish a String wrapper with an unresolved slot.
#[test]
fn invalid_wrapper_handles() {
    let mut state = State::new(&Policy::default());
    state.object();
    let memory = state.budget.used(Resource::MemoryBytes);
    let invalid = Some(Value::String(StringId::new(1)));
    assert!(matches!(
        Wrapper::new(&state.host, &mut state.budget, &state.heap, invalid),
        Err(Fault::InvalidState)
    ));
    let empty = Wrapper::new(&state.host, &mut state.budget, &state.heap, None)
        .unwrap()
        .unwrap();
    assert!(matches!(
        ready(empty.create(
            &state.host,
            &mut state.budget,
            &mut state.heap,
            ObjectId::new(1)
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
    assert!(matches!(
        state.heap.kind(ObjectId::new(1)),
        Err(Fault::InvalidState)
    ));
}

/// Exhaustion while interning or constructing cannot publish only
/// the converted numeric spelling.
#[test]
fn wrapper_publication() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut published = false;
        for remaining in 0..128 {
            policy.set(Resource::Fuel, Limit::Finite(1000));
            let mut state = State::new(&policy);
            let proto = state.object();
            let spelling = Wrapper::new(
                &state.host,
                &mut state.budget,
                &state.heap,
                Some(Value::Number(132.25)),
            )
            .unwrap()
            .unwrap();
            let slots = state.heap.slot_count().unwrap();
            let used = state.budget.used(Resource::Fuel);
            state
                .budget
                .charge(&state.host, Resource::Fuel, 1000 - used - remaining)
                .unwrap();
            match ready(spelling.create(&state.host, &mut state.budget, &mut state.heap, proto)) {
                Err(Fault::Exhausted(Resource::Fuel)) => {
                    assert_eq!(state.heap.slot_count().unwrap(), slots)
                }
                Ok(BuiltinStep::Return(Value::Object(id))) => {
                    let ObjectKind::String(text) = state.heap.kind(id).unwrap() else {
                        panic!()
                    };
                    assert_eq!(state.heap.string(text).unwrap(), b"132.25".map(u16::from));
                    published = true;
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(published);
    }
}

/// Searching a temporary primitive spelling and rejecting invalid
/// repeat counts must leave no intermediate strings in the heap.
#[test]
fn inline_subjects() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut state = State::new(&policy);
        let slots = state.heap.slot_count().unwrap();
        for n in 100..180 {
            let subject = Value::Number(f64::from(n) + 0.123);
            assert_eq!(
                state.call(StringMethod::Repeat, subject, &[Value::Number(-1.)]),
                RANGE
            );
            assert_eq!(
                state.call(StringMethod::EndsWith, subject, &[Value::Number(123.)]),
                BuiltinStep::Return(Value::Boolean(true))
            );
            assert_eq!(state.heap.slot_count().unwrap(), slots);
        }
    }
}

/// Both the ECMAScript length bound and machine overflow reject a repeat
/// before reserving output. An empty subject needs no output at either count.
#[test]
fn repeat_representation_bounds() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut state = State::new(&policy);
        let empty = state.input(&[]);
        let slots = state.heap.slot_count().unwrap();
        let memory = state.budget.used(Resource::MemoryBytes);
        *state.host.request.lock().unwrap() = Request::Refuse;
        for count in [2.0_f64.powi(51), 2.0_f64.powi(62)] {
            let args = [Value::Number(count)];
            // The four units in "true" would yield lengths 2^53 and 2^64.
            assert_eq!(
                state.call(StringMethod::Repeat, Value::Boolean(true), &args),
                RANGE
            );
            assert_eq!(
                state.call(StringMethod::Repeat, empty, &args),
                BuiltinStep::Return(empty)
            );
        }
        assert_eq!(state.heap.slot_count().unwrap(), slots);
        assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
    }
}

/// An iterator and its converted subject become visible together.
/// The iterator must retain the subject after the call ends.
#[test]
fn inline_iterator() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut finished = false;
        for fuel in 0..1024 {
            policy.set(Resource::Fuel, Limit::Finite(10_000));
            let mut state = State::new(&policy);
            state.install(&[Intrinsic::StringIteratorPrototype]);
            let count = state.heap.slot_count().unwrap();
            let used = state.budget.used(Resource::Fuel);
            state
                .budget
                .charge(&state.host, Resource::Fuel, 10_000 - used - fuel)
                .unwrap();
            let call = Call {
                receiver: Value::Number(478.5),
                args: &[],
                new_target: None,
            };
            match ready(jillclimb_string_builtin::call(
                &state.host,
                &mut state.budget,
                &mut state.heap,
                StringMethod::Iterator,
                call,
            )) {
                Err(Fault::Exhausted(Resource::Fuel)) => {
                    assert_eq!(state.heap.slot_count().unwrap(), count)
                }
                Ok(BuiltinStep::Return(Value::Object(id))) => {
                    let ObjectKind::StringIterator { string, index: 0 } =
                        state.heap.kind(id).unwrap()
                    else {
                        panic!()
                    };
                    assert_eq!(state.heap.string(string).unwrap(), b"478.5".map(u16::from));
                    finished = true;
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(finished);
    }
}

/// Static constructors accept lone surrogates. Only code units use
/// modular conversion. Code points require integral numbers in range.
#[test]
fn static_constructors() {
    let mut state = State::new(&Policy::default());
    let make = StringMethod::FromCodePoint;
    let text = state.input(&[54, 53]);
    assert_eq!(
        state.units(
            make,
            Value::Null,
            &[
                Value::Number(-0.0),
                text,
                Value::Number(55296.0),
                Value::Number(1_114_111.0)
            ]
        ),
        &[0, 65, 0xd800, 0xdbff, 0xdfff]
    );
    for number in [-0.5, -1.0, 0.5, 1_114_112.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            state.call(make, Value::Null, &[Value::Number(number)]),
            RANGE
        );
    }
    assert_eq!(
        state.units(
            StringMethod::FromCharCode,
            Value::Null,
            &[
                Value::Number(-1.2),
                Value::Number(65537.0),
                Value::Undefined
            ]
        ),
        &[0xffff, 1, 0]
    );
}

/// Both raw literals and concat arguments use this join. A failed
/// heap replacement releases provisional storage and preserves the input.
#[test]
fn join_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        for request in [
            Request::Refuse,
            Request::Short,
            Request::Long,
            Request::Pending,
            Request::CancelOnPoll,
        ] {
            let mut state = State::new(&policy);
            let part = state.input(&[120; 80]);
            let slots = state.heap.slot_count().unwrap();
            let memory = state.budget.used(Resource::MemoryBytes);
            *state.host.request.lock().unwrap() = request;
            let future = state.join(part);
            match request {
                Request::Refuse => assert!(
                    matches!(ready(future), Err(Fault::Host(error)) if error.kind() == io::ErrorKind::OutOfMemory)
                ),
                Request::Short | Request::Long => {
                    assert!(matches!(ready(future), Err(Fault::Capacity)))
                }
                Request::Pending => assert!(
                    pin!(future)
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                ),
                Request::CancelOnPoll => {
                    assert!(matches!(ready(future), Err(Fault::Cancelled)))
                }
                Request::Cancel | Request::Ready => unreachable!(),
            }
            assert_eq!(state.heap.slot_count().unwrap(), slots);
            assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
            *state.host.request.lock().unwrap() = Request::Ready;
            let result = ready(state.join(part));
            if matches!(request, Request::CancelOnPoll) {
                assert!(matches!(result, Err(Fault::Cancelled)));
            } else {
                let BuiltinStep::Return(Value::String(id)) = result.unwrap() else {
                    panic!()
                };
                assert_eq!(state.heap.string(id).unwrap(), &[120; 240]);
            }
        }
    }
}

/// A changed UTF-16 view must fail even when the prefix and result
/// would fit. No result may be published before a successful retry.
#[test]
fn join_extents() {
    for policy in [Policy::default(), Policy::permissive()] {
        for extent in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let mut state = State::new(&policy);
            ready(state.heap.reserve(&state.host, &mut state.budget, 32, 128)).unwrap();
            let part = state.input(&[120; 8]);
            let slots = state.heap.slot_count().unwrap();
            let memory = state.budget.used(Resource::MemoryBytes);
            *state.host.extent.lock().unwrap() = extent;
            assert!(matches!(ready(state.join(part)), Err(Fault::Capacity)));
            *state.host.extent.lock().unwrap() = (0, 0);
            assert_eq!(state.heap.slot_count().unwrap(), slots);
            assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
            let result = ready(state.join(part));
            let BuiltinStep::Return(Value::String(id)) = result.unwrap() else {
                panic!()
            };
            assert_eq!(state.heap.string(id).unwrap(), &[120; 24]);
        }
    }
}

/// Indexing coerces fractions and preserves different out-of-range results.
/// NaN means the end for `lastIndexOf`, but zero for `endsWith`.
#[test]
fn positions_and_defaults() {
    let mut state = State::new(&Policy::default());
    let text = state.input(&[65, 0xd800, 0xdc00, 65]);
    let needle = state.input(&[65]);
    let args = [Value::Number(-2.9)];
    assert_eq!(state.units(StringMethod::At, text, &args), &[0xdc00]);
    assert_eq!(state.units(StringMethod::CharAt, text, &args), &[]);
    assert_eq!(
        state.call(StringMethod::CodePointAt, text, &args),
        BuiltinStep::Return(Value::Undefined)
    );
    assert!(
        matches!(state.call(StringMethod::CharCodeAt, text, &args), BuiltinStep::Return(Value::Number(n)) if n.is_nan())
    );
    assert_eq!(state.units(StringMethod::Slice, text, &args), &[0xdc00, 65]);
    assert_eq!(
        state.units(StringMethod::Substring, text, &args),
        &[65, 0xd800, 0xdc00, 65]
    );
    let args = [needle, Value::Number(f64::NAN)];
    assert_eq!(
        state.call(StringMethod::LastIndexOf, text, &args),
        BuiltinStep::Return(Value::Number(3.0))
    );
    assert_eq!(
        state.call(StringMethod::EndsWith, text, &args),
        BuiltinStep::Return(Value::Boolean(false))
    );
    assert_eq!(
        state.call(StringMethod::EndsWith, text, &[needle]),
        BuiltinStep::Return(Value::Boolean(true))
    );
}

/// Padding truncates by code unit and skips filler coercion for short
/// targets. Repeat rejects infinities even on the empty string.
#[test]
fn repeat_and_padding() {
    let mut state = State::new(&Policy::default());
    let text = state.input(&[65]);
    let pair = state.input(&[0xd800, 0xdc00]);
    let empty = state.input(&[]);
    ready(state.heap.reserve(&state.host, &mut state.budget, 1, 0)).unwrap();
    let symbol = Value::Symbol(
        state
            .heap
            .create_symbol(&state.host, &mut state.budget, None)
            .unwrap(),
    );
    assert_eq!(
        state.units(StringMethod::PadStart, text, &[Value::Number(4.5), pair]),
        &[0xd800, 0xdc00, 0xd800, 65]
    );
    assert_eq!(
        state.units(StringMethod::PadEnd, text, &[Value::Number(2.0)]),
        &[65, 32]
    );
    assert_eq!(
        state.call(StringMethod::PadEnd, text, &[Value::Number(1.0), symbol]),
        BuiltinStep::Return(text)
    );
    assert_eq!(
        state.call(StringMethod::PadEnd, text, &[Value::Number(2.0), symbol]),
        TYPE
    );
    assert_eq!(
        state.call(
            StringMethod::PadStart,
            text,
            &[Value::Number(f64::INFINITY), empty]
        ),
        BuiltinStep::Return(text)
    );
    assert_eq!(
        state.call(StringMethod::Repeat, empty, &[Value::Number(f64::INFINITY)]),
        RANGE
    );
    assert_eq!(
        state.call(StringMethod::Repeat, empty, &[Value::Number(f64::MAX)]),
        BuiltinStep::Return(empty)
    );
    assert_eq!(
        state.units(StringMethod::Repeat, text, &[Value::Number(-0.5)]),
        &[]
    );
}

/// Case mappings preserve lone surrogates and may expand. Well-formed
/// conversion changes only the unpaired units.
#[test]
fn unicode_conversion() {
    let mut state = State::new(&Policy::default());
    let text = state.input(&[0xd800, 0xdf, 0x3a3, 0xdc00, 0xd800, 0xdc00]);
    assert_eq!(
        state.units(StringMethod::ToUpperCase, text, &[]),
        &[0xd800, 83, 83, 0x3a3, 0xdc00, 0xd800, 0xdc00]
    );
    assert_eq!(
        state.units(StringMethod::ToLowerCase, text, &[]),
        &[0xd800, 0xdf, 0x3c2, 0xdc00, 0xd800, 0xdc00]
    );
    assert_eq!(
        state.units(StringMethod::ToWellFormed, text, &[]),
        &[0xfffd, 0xdf, 0x3a3, 0xfffd, 0xd800, 0xdc00]
    );
    assert_eq!(
        state.call(StringMethod::IsWellFormed, text, &[]),
        BuiltinStep::Return(Value::Boolean(false))
    );
}

/// Refusal, invalid capacities and dropping a pending request retain the
/// original input and memory charge. Both presets permit safe retry.
#[test]
fn host_storage_failures() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut state = State::new(&policy);
        let text = state.input(&[65]);
        let method = StringMethod::Repeat;
        let args = [Value::Number(10.0)];
        let memory = state.budget.used(Resource::MemoryBytes);
        *state.host.request.lock().unwrap() = Request::Refuse;
        assert!(
            matches!(ready(state.start(method,text,&args)), Err(Fault::Host(error)) if error.kind()==io::ErrorKind::OutOfMemory)
        );
        assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
        *state.host.request.lock().unwrap() = Request::Short;
        assert!(matches!(
            ready(state.start(method, text, &args)),
            Err(Fault::Capacity)
        ));
        assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
        *state.host.request.lock().unwrap() = Request::Pending;
        {
            let future = pin!(state.start(method, text, &args));
            assert!(
                future
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
        *state.host.request.lock().unwrap() = Request::Ready;
        assert_eq!(state.units(method, text, &args), &[65; 10]);
        *state.host.request.lock().unwrap() = Request::Cancel;
        assert!(matches!(
            ready(state.start(method, text, &args)),
            Err(Fault::Cancelled)
        ));
    }
}

/// Fuel exhaustion while producing a string is terminal, outside guest
/// error handling. The input string remains readable.
#[test]
fn terminal_fuel() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(150));
    let mut state = State::new(&policy);
    let text = state.input(&[65]);
    assert!(matches!(
        ready(state.start(StringMethod::Repeat, text, &[Value::Number(100.0)])),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert!(matches!(
        ready(state.start(StringMethod::At, text, &[])),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    let Value::String(id) = text else { panic!() };
    assert_eq!(state.heap.string(id).unwrap(), &[65]);
}

/// Numeric and text generation use the same reserved storage. At each fuel
/// cut the input stays readable, and only a complete result gains an identity.
#[test]
fn numeric_and_text_writer_fuel_cuts() {
    let digits = b"65536".map(u16::from);
    let mut html = b"<a name=\"65536\">".map(u16::from).to_vec();
    html.push(0xdfff);
    html.extend(b"</a>".map(u16::from));
    let prepare = |policy: &Policy| {
        let mut state = State::new(policy);
        ready(state.heap.reserve(&state.host, &mut state.budget, 3, 32)).unwrap();
        let receiver = state.input(&[0xdfff]);
        let args = [state.input(&digits), Value::Number(0.0)];
        (state, receiver, args)
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let cases: [(StringMethod, &[u16]); 3] = [
            (StringMethod::FromCodePoint, &[0xd800, 0xdc00, 0]),
            (StringMethod::Concat, &[0xdfff, 54, 53, 53, 51, 54, 48]),
            (StringMethod::Anchor, &html),
        ];
        for (method, expected) in cases {
            let (mut state, receiver, args) = prepare(&policy);
            let before = state.budget.used(Resource::Fuel);
            assert_eq!(state.units(method, receiver, &args), expected);
            let total = state.budget.used(Resource::Fuel);
            assert!(total > before);
            for limit in before..=total {
                let mut limited = policy.clone();
                limited.set(Resource::Fuel, Limit::Finite(limit));
                let (mut state, receiver, args) = prepare(&limited);
                let memory = state.budget.used(Resource::MemoryBytes);
                let slots = state.heap.slot_count().unwrap();
                if limit == total {
                    assert_eq!(state.units(method, receiver, &args), expected);
                    assert_eq!(state.heap.slot_count().unwrap(), slots + 1);
                    assert_eq!(state.budget.used(Resource::Fuel), limit);
                } else {
                    assert!(matches!(
                        ready(state.start(method, receiver, &args)),
                        Err(Fault::Exhausted(Resource::Fuel))
                    ));
                    assert_eq!(state.heap.slot_count().unwrap(), slots);
                    assert!(matches!(
                        state.budget.check(&state.host),
                        Err(Fault::Exhausted(Resource::Fuel))
                    ));
                }
                let Value::String(id) = args[0] else { panic!() };
                assert_eq!(state.heap.string(id).unwrap(), digits);
                assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
            }
        }
    }
}

/// Concatenation coerces primitive arguments left to right. Concatenating
/// two halves of a surrogate pair makes a well-formed string.
#[test]
fn concatenation() {
    let mut state = State::new(&Policy::default());
    let high = state.input(&[0xd800]);
    let low = state.input(&[0xdc00]);
    let expected = "\u{10000}true0nullundefined"
        .encode_utf16()
        .collect::<Vec<_>>();
    let args = [
        low,
        Value::Boolean(true),
        Value::Number(-0.0),
        Value::Null,
        Value::Undefined,
    ];
    assert_eq!(state.units(StringMethod::Concat, high, &args), expected);
}

/// Dispatch selects the first-match or all-matches replacement algorithm
/// and split produces a branded Array in the current realm.
#[test]
fn replace_and_split() {
    let mut state = State::new(&Policy::default());
    state.install(&[Intrinsic::ArrayPrototype]);
    let source = state.input(&b"axxa".map(u16::from));
    let x = state.input(&[120]);
    let template = state.input(&b"($&)".map(u16::from));
    assert_eq!(
        state.units(StringMethod::Replace, source, &[x, template]),
        &b"a(x)xa".map(u16::from)
    );
    assert_eq!(
        state.units(StringMethod::ReplaceAll, source, &[x, template]),
        &b"a(x)(x)a".map(u16::from)
    );
    let BuiltinStep::Return(Value::Object(parts)) = state.call(StringMethod::Split, source, &[x])
    else {
        panic!()
    };
    assert!(matches!(
        state.heap.kind(parts).unwrap(),
        ObjectKind::Array { length: 3, .. }
    ));
    let Value::String(id) = state.property(parts, "1") else {
        panic!()
    };
    assert!(state.heap.string(id).unwrap().is_empty());
}

/// Iterator advancement is atomic with result creation. Each pair yields
/// one string, lone surrogates remain intact, and exhaustion is permanent.
#[test]
fn iteration() {
    let mut state = State::new(&Policy::default());
    state.install(&[
        Intrinsic::ObjectPrototype,
        Intrinsic::StringIteratorPrototype,
    ]);
    let source = state.input(&[0xd800, 0xd801, 0xdc02]);
    let BuiltinStep::Return(iterator) = state.call(StringMethod::Iterator, source, &[]) else {
        panic!()
    };
    let next = StringMethod::Next;
    assert_eq!(state.call(next, source, &[]), TYPE);
    *state.host.request.lock().unwrap() = Request::Refuse;
    assert!(matches!(
        ready(state.start(next, iterator, &[])),
        Err(Fault::Host(_))
    ));
    *state.host.request.lock().unwrap() = Request::Ready;
    for expected in [&[0xd800][..], &[0xd801, 0xdc02][..], &[], &[]] {
        let BuiltinStep::Return(Value::Object(result)) = state.call(next, iterator, &[]) else {
            panic!()
        };
        let done = expected.is_empty();
        assert_eq!(state.property(result, "done"), Value::Boolean(done));
        let value = state.property(result, "value");
        if done {
            assert_eq!(value, Value::Undefined);
        } else {
            let Value::String(part) = value else { panic!() };
            assert_eq!(state.heap.string(part).unwrap(), expected);
        }
    }
}

/// Refusing to update a pre-existing cursor inside a batch must roll back
/// its payload even if the outer batch commits. The iterator remains usable.
#[test]
fn nested_iteration() {
    let mut state = State::new(&Policy::default());
    state.install(&[
        Intrinsic::ObjectPrototype,
        Intrinsic::StringIteratorPrototype,
    ]);
    let source = state.input(&[0xd801, 0xdc07, 0x31]);
    let BuiltinStep::Return(iterator) = state.call(StringMethod::Iterator, source, &[]) else {
        panic!()
    };
    // An open batch cannot grow. Leave enough space to reach the cursor
    // update and test rollback of the already constructed result.
    ready(state.heap.reserve(&state.host, &mut state.budget, 6, 11)).unwrap();
    let mut batch = state.heap.batch();
    let call = Call {
        receiver: iterator,
        new_target: None,
        args: &[],
    };
    assert!(matches!(
        ready(jillclimb_string_builtin::call(
            &state.host,
            &mut state.budget,
            &mut batch,
            StringMethod::Next,
            call,
        )),
        Err(Fault::InvalidState)
    ));
    batch.commit();
    let pair = [0xd801, 0xdc07];
    assert!(
        state
            .heap
            .find(&state.host, &mut state.budget, &pair)
            .unwrap()
            .is_none()
    );
    let BuiltinStep::Return(Value::Object(result)) = state.call(StringMethod::Next, iterator, &[])
    else {
        panic!()
    };
    let Value::String(id) = state.property(result, "value") else {
        panic!()
    };
    assert_eq!(state.heap.string(id).unwrap(), pair);
}

/// Raw cursor observations cannot allocate live iterators, even at legal boundaries.
#[test]
fn invalid_iterator_offsets() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut state = State::new(&policy);
        state.install(&[Intrinsic::ObjectPrototype]);
        let Value::String(string) = state.input(&[0xd800, 0xdc00]) else {
            panic!()
        };
        ready(state.heap.reserve(&state.host, &mut state.budget, 1, 0)).unwrap();
        let slots = state.heap.slot_count().unwrap();
        let memory = state.budget.used(Resource::MemoryBytes);
        for index in [0, 1, 2, usize::MAX] {
            let kind = ObjectKind::StringIterator { string, index };
            assert!(matches!(
                state
                    .heap
                    .create_object(&state.host, &mut state.budget, kind, None),
                Err(Fault::InvalidState)
            ));
            assert_eq!(state.heap.slot_count().unwrap(), slots);
            assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
        }
    }
}

/// Each fuel cutoff during the nested creation of value, result and
/// properties rolls back publication. The exact limit advances one pair.
#[test]
fn iterator_fuel_cutoffs() {
    let prepare = |policy: &Policy| {
        let mut state = State::new(policy);
        state.install(&[
            Intrinsic::ObjectPrototype,
            Intrinsic::StringIteratorPrototype,
        ]);
        let source = state.input(&[0xd800, 0xdc00, 33]);
        let BuiltinStep::Return(Value::Object(cursor)) =
            state.call(StringMethod::Iterator, source, &[])
        else {
            panic!()
        };
        // Isolate result publication from storage growth.
        ready(state.heap.reserve(&state.host, &mut state.budget, 6, 11)).unwrap();
        (state, cursor)
    };
    let method = StringMethod::Next;
    for mut policy in [Policy::default(), Policy::permissive()] {
        let (mut full, cursor) = prepare(&policy);
        let start = full.budget.used(Resource::Fuel);
        let BuiltinStep::Return(Value::Object(result)) =
            full.call(method, Value::Object(cursor), &[])
        else {
            panic!()
        };
        let end = full.budget.used(Resource::Fuel);
        assert!(end > start);
        assert_eq!(full.property(result, "done"), Value::Boolean(false));
        let Value::String(part) = full.property(result, "value") else {
            panic!()
        };
        assert_eq!(full.heap.string(part).unwrap(), [0xd800, 0xdc00]);
        for limit in start..=end {
            policy.set(Resource::Fuel, Limit::Finite(limit));
            let (mut state, cursor) = prepare(&policy);
            let kind = state.heap.kind(cursor).unwrap();
            let slots = state.heap.slot_count().unwrap();
            let memory = state.budget.used(Resource::MemoryBytes);
            let step = ready(state.start(method, Value::Object(cursor), &[]));
            if limit == end {
                assert!(matches!(step, Ok(BuiltinStep::Return(Value::Object(_)))));
                assert!(matches!(
                    state.heap.kind(cursor).unwrap(),
                    ObjectKind::StringIterator { index: 2, .. }
                ));
            } else {
                assert!(matches!(step, Err(Fault::Exhausted(Resource::Fuel))));
                assert_eq!(state.heap.kind(cursor).unwrap(), kind);
                assert_eq!(state.heap.slot_count().unwrap(), slots);
            }
            assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
        }
    }
}

/// Legacy HTML methods leave the text untouched and only escape double
/// quotes in the attribute. Methods without an attribute ignore arguments.
#[test]
fn legacy_markup() {
    let mut state = State::new(&Policy::default());
    let text = state.input(&b"<\"".map(u16::from));
    let attr = state.input(&b"&\"'".map(u16::from));
    let expected = r#"<a href="&&quot;'"><"</a>"#;
    assert_eq!(
        state.units(StringMethod::Link, text, &[attr]),
        expected.encode_utf16().collect::<Vec<_>>()
    );
    assert_eq!(
        state.units(StringMethod::Fixed, text, &[attr]),
        &b"<tt><\"</tt>".map(u16::from)
    );
}

/// Annex B `CreateHTML` applies `ToString` to the value of a named attribute
/// even when it is omitted or null.
#[test]
fn nullish_attributes() {
    let mut state = State::new(&Policy::default());
    let empty = state.input(&[]);
    assert_eq!(
        state.units(StringMethod::Anchor, empty, &[]),
        &b"<a name=\"undefined\"></a>".map(u16::from)
    );
    assert_eq!(
        state.units(StringMethod::Link, empty, &[Value::Null]),
        &b"<a href=\"null\"></a>".map(u16::from)
    );
}

/// Exercise native polling, output growth and inline Number conversion on
/// a small host stack, even with a string larger than that stack.
#[test]
fn bounded_native_stack() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let mut state = State::new(&Policy::default());
            let text = state.input(&vec![0xd800; 40_000]);
            let args = [Value::Number(f64::from_bits(1))];
            let future = state.start(StringMethod::Concat, text, &args);
            assert!(size_of_val(&future) <= 8192);
            let BuiltinStep::Return(Value::String(result)) = ready(future).unwrap() else {
                panic!("expected a string")
            };
            let units = state.heap.string(result).unwrap();
            assert_eq!(units.len(), 40_006);
            assert!(units.ends_with(&b"5e-324".map(u16::from)));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A bare String call accepts symbols, including descriptions containing
/// unpaired surrogates. Generic conversion still rejects symbols.
#[test]
fn symbol_descriptions() {
    let mut state = State::new(&Policy::default());
    let Value::String(label) = state.input(&[0xd800]) else {
        panic!()
    };
    ready(state.heap.reserve(&state.host, &mut state.budget, 1, 0)).unwrap();
    let symbol = Value::Symbol(
        state
            .heap
            .create_symbol(&state.host, &mut state.budget, Some(label))
            .unwrap(),
    );
    assert_eq!(
        state.units(StringMethod::Constructor, Value::Undefined, &[symbol]),
        &[83, 121, 109, 98, 111, 108, 40, 0xd800, 41]
    );
    let slots = state.heap.slot_count().unwrap();
    assert_eq!(state.call(StringMethod::Trim, symbol, &[]), TYPE);
    assert_eq!(state.call(StringMethod::Concat, symbol, &[]), TYPE);
    for method in [StringMethod::Slice, StringMethod::Link] {
        assert_eq!(state.call(method, Value::Boolean(false), &[symbol]), TYPE);
    }
    assert_eq!(state.heap.slot_count().unwrap(), slots);
}

/// Immediate methods cannot run guest coercions or string-pattern hooks.
/// They must decline the operation before publishing a partial result.
#[test]
fn immediate_methods_require_primitive_operands() {
    let mut state = State::new(&Policy::default());
    let callable = state.string_constructor(None);
    let object = state.object();
    let name = "toString";
    ready(
        state
            .heap
            .reserve(&state.host, &mut state.budget, 2, name.len()),
    )
    .unwrap();
    let key = state
        .heap
        .intern_str(&state.host, &mut state.budget, name)
        .unwrap();
    assert!(
        state
            .heap
            .define(
                &state.host,
                &mut state.budget,
                object,
                PropertyKey::String(key),
                Descriptor::data(Value::Object(callable)).into(),
            )
            .unwrap()
    );
    let pattern = Value::Object(object);
    let slots = state.heap.slot_count().unwrap();
    let memory = state.budget.used(Resource::MemoryBytes);
    for method in [StringMethod::Match, StringMethod::Includes] {
        assert!(matches!(
            ready(state.start(method, Value::Number(1.), &[pattern])),
            Err(Fault::Unsupported)
        ));
    }
    let args = [Value::Number(128_512.), pattern];
    assert!(matches!(
        ready(state.start(StringMethod::FromCodePoint, Value::Undefined, &args)),
        Err(Fault::Unsupported)
    ));
    assert_eq!(state.heap.slot_count().unwrap(), slots);
    assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
}

/// Locale-sensitive casing validates the entire locale list. Only its
/// first language selects the mapping, even if that language is unsupported.
#[test]
fn locale_selection() {
    let mut state = State::new(&Policy::default());
    let text = state.input(&[73]);
    let tr = state.input(&b"TR-Latn".map(u16::from));
    let en = state.input(&b"en".map(u16::from));
    let bad = state.input(&b"bad_tag".map(u16::from));
    let lower = StringMethod::ToLocaleLowerCase;
    for name in ["TR-Latn", "aZ", "azj", "tur"] {
        let locale = state.input(&name.encode_utf16().collect::<Vec<_>>());
        assert_eq!(state.units(lower, text, &[locale]), &[0x131]);
    }
    let lt = state.input(&b"lt-LT-u-ca-gregory".map(u16::from));
    let accented = state.input(&[73, 0x301]);
    assert_eq!(state.units(lower, accented, &[lt]), &[105, 0x307, 0x301]);
    let locales = state.array(&[en, tr]);
    assert_eq!(state.units(lower, text, &[locales]), &[105]);
    let locales = state.array(&[tr, bad]);
    for method in [lower, StringMethod::ToLocaleUpperCase] {
        assert_eq!(state.call(method, text, &[locales]), RANGE);
    }
    assert_eq!(
        state.units(StringMethod::ToLowerCase, text, &[locales]),
        &[105]
    );
}

/// A foreign budget cannot use a numeric conversion paid for by the owner.
#[test]
fn cached_code_keeps_its_payer() {
    use jillclimb_string_builtin::CodeNumbers;

    let mut state = State::new(&Policy::permissive());
    let value = state.input(&[54, 53]);
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let mut other = Budget::new(&policy);
    let mut codes = CodeNumbers::new(&state.host, &mut state.budget, &state.heap).unwrap();
    assert_eq!(ready(codes.convert(value)).unwrap(), Some(65.0));
    assert!(matches!(
        CodeNumbers::new(&state.host, &mut other, &state.heap),
        Err(Fault::InvalidState)
    ));
    assert_eq!(ready(codes.convert(value)).unwrap(), Some(65.0));
}

/// Cache hits observe cancellation even after the provider clears its signal.
#[test]
fn cached_number_stops_with_its_payer() {
    use jillclimb_string_builtin::CodeNumbers;

    let mut state = State::new(&Policy::permissive());
    let value = state.input(&[54, 53]);
    let mut codes = CodeNumbers::new(&state.host, &mut state.budget, &state.heap).unwrap();
    assert_eq!(ready(codes.convert(value)).unwrap(), Some(65.0));
    *state.host.request.lock().unwrap() = Request::Cancel;
    assert!(matches!(ready(codes.convert(value)), Err(Fault::Cancelled)));
    *state.host.request.lock().unwrap() = Request::Ready;
    assert!(matches!(ready(codes.convert(value)), Err(Fault::Cancelled)));
}
