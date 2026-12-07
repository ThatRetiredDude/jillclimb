#![cfg(test)]
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::future::pending;
use std::io;
use std::pin::pin;
use std::task::{Context, Waker};

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost, HeapSlot, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Builtin, Intrinsic, StringMethod, WellKnownSymbol};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use property::{Descriptor, Kind};
use string_builtin::Wrapper;
use value::{ObjectId, PropertyKey, StringId, Value};

const TYPE: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const RANGE: BuiltinStep = BuiltinStep::Error(ErrorKind::Range);

struct State {
    host: Provider,
    heap: Heap<Provider>,
    budget: Budget,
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
        string_builtin::call(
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

    fn object(&mut self, prototype: Option<ObjectId>, properties: &[(&str, Value)]) -> ObjectId {
        ready(self.heap.reserve(&self.host, &mut self.budget, 1, 0)).unwrap();
        let object = self
            .heap
            .create_object(
                &self.host,
                &mut self.budget,
                ObjectKind::Ordinary,
                prototype,
            )
            .unwrap();
        for &(name, value) in properties {
            ready(
                self.heap
                    .reserve(&self.host, &mut self.budget, 2, name.len()),
            )
            .unwrap();
            let key = self
                .heap
                .intern_str(&self.host, &mut self.budget, name)
                .unwrap();
            assert!(
                self.heap
                    .define(
                        &self.host,
                        &mut self.budget,
                        object,
                        PropertyKey::String(key),
                        Descriptor::data(value).into()
                    )
                    .unwrap()
            );
        }
        object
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
    request: Cell<Request>,
    skip: Cell<usize>,
}

impl Host for Provider {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        matches!(self.request.get(), Request::Cancel)
    }
}

impl HeapHost for Provider {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Units;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Local.heap_slots(count).await.map_err(io::Error::other)
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        let request = if let Some(skip) = self.skip.get().checked_sub(1) {
            self.skip.set(skip);
            Request::Ready
        } else {
            self.request.get()
        };
        let count = match request {
            Request::Refuse => return Err(io::ErrorKind::OutOfMemory.into()),
            Request::Pending => return pending().await,
            Request::Short => count.saturating_sub(1),
            Request::Long => count.saturating_add(1),
            Request::CancelOnPoll => {
                self.request.set(Request::Cancel);
                return pending().await;
            }
            Request::Ready | Request::Cancel | Request::Later { .. } => count,
        };
        let (read, write) = if let Request::Later { read, write } = request {
            self.request.set(Request::Ready);
            (
                count.checked_add_signed(read).unwrap(),
                count.checked_add_signed(write).unwrap(),
            )
        } else {
            (count, count)
        };
        let data = Local
            .string_units(count.max(read).max(write))
            .await
            .map_err(io::Error::other)?;
        Ok(Units {
            data,
            initial: Some(count),
            read,
            write,
        })
    }
}

/// The first pair of views admits the buffer. Later views can expose
/// a smaller or larger slice of the same backing storage.
struct Units {
    data: Vec<u16>,
    initial: Option<usize>,
    read: usize,
    write: usize,
}

impl AsRef<[u16]> for Units {
    fn as_ref(&self) -> &[u16] {
        &self.data[..self.initial.unwrap_or(self.read)]
    }
}

impl AsMut<[u16]> for Units {
    fn as_mut(&mut self) -> &mut [u16] {
        &mut self.data[..self.initial.take().unwrap_or(self.write)]
    }
}

#[derive(Clone, Copy, Default)]
enum Request {
    #[default]
    Ready,
    Refuse,
    Short,
    Long,
    Later {
        read: isize,
        write: isize,
    },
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
        let parent = state.object(None, &[]);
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
            ready(string_builtin::call(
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
    state.object(None, &[]);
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
            let proto = state.object(None, &[]);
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
        state.host.request.set(Request::Refuse);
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
            match ready(string_builtin::call(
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

/// String.raw uses inherited array-like properties and decimal indices.
/// A missing literal converts to "undefined". A missing substitution does not.
#[test]
fn raw_literals() {
    let mut state = State::new(&Policy::default());
    let method = StringMethod::Raw;
    assert_eq!(state.call(method, Value::Undefined, &[]), TYPE);
    let absent = Value::Object(state.object(None, &[]));
    assert_eq!(state.call(method, Value::Null, &[absent]), TYPE);
    let parent = state.object(None, &[("length", Value::Number(3.99)), ("2", Value::Null)]);
    let raw = Value::Object(state.object(Some(parent), &[("0", Value::Number(7.0))]));
    let parent = state.object(None, &[("raw", raw)]);
    let template = Value::Object(state.object(Some(parent), &[]));
    assert_eq!(
        state.units(method, Value::Null, &[template]),
        &b"7undefinednull".map(u16::from)
    );
    assert_eq!(
        state.units(method, Value::Null, &[template, Value::Undefined]),
        &b"7undefinedundefinednull".map(u16::from)
    );
    let empty = state.array(&[]);
    let template = Value::Object(state.object(None, &[("raw", empty)]));
    assert!(
        state
            .units(method, Value::Null, &[template, absent])
            .is_empty()
    );
}

/// A string used as the raw array exposes individual UTF-16 units.
/// An extra Symbol must be ignored while a used Symbol throws.
#[test]
fn raw_string_wrapper() {
    let mut state = State::new(&Policy::default());
    state.install(&[Intrinsic::StringPrototype]);
    let pair = state.input(&[0xd800, 0xdc00]);
    let template = Value::Object(state.object(None, &[("raw", pair)]));
    ready(state.heap.reserve(&state.host, &mut state.budget, 1, 0)).unwrap();
    let symbol = Value::Symbol(
        state
            .heap
            .create_symbol(&state.host, &mut state.budget, None)
            .unwrap(),
    );
    let method = StringMethod::Raw;
    assert_eq!(
        state.units(method, Value::Null, &[template, Value::Number(0.0), symbol]),
        &[0xd800, 48, 0xdc00]
    );
    let memory = state.budget.used(Resource::MemoryBytes);
    assert_eq!(state.call(method, Value::Null, &[template, symbol]), TYPE);
    assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
}

/// Inject failures in the first allocation, both scratch buffer replacements
/// and the final heap growth. Every path releases scratch and host operations.
#[test]
fn raw_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        for phase in 0..4 {
            for request in [
                Request::Refuse,
                Request::Short,
                Request::Long,
                Request::Pending,
                Request::CancelOnPoll,
            ] {
                let mut state = State::new(&policy);
                ready(state.heap.reserve(&state.host, &mut state.budget, 32, 128)).unwrap();
                let part = state.input(&[120; 80]);
                let raw = state.array(&[part; 3]);
                let args = [Value::Object(state.object(None, &[("raw", raw)]))];
                let memory = state.budget.used(Resource::MemoryBytes);
                state.host.skip.set(phase);
                state.host.request.set(request);
                let method = StringMethod::Raw;
                let future = state.start(method, Value::Null, &args);
                match request {
                    Request::Refuse => assert!(
                        matches!(ready(future), Err(Fault::Host(error)) if error.kind() == io::ErrorKind::OutOfMemory)
                    ),
                    Request::Short | Request::Long | Request::Later { .. } => {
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
                assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
                assert_eq!(state.budget.used(Resource::HostOperations), 0);
                state.host.request.set(Request::Ready);
                if matches!(request, Request::CancelOnPoll) {
                    assert!(matches!(
                        ready(state.start(method, Value::Null, &args)),
                        Err(Fault::Cancelled)
                    ));
                } else {
                    assert!(
                        state
                            .heap
                            .find(&state.host, &mut state.budget, &[120; 240])
                            .unwrap()
                            .is_none()
                    );
                    assert_eq!(state.units(method, Value::Null, &args), &[120; 240]);
                }
            }
        }
    }
}

/// Scratch reads and writes must retain their admitted extent, even if
/// the prefix in use would fit. Failed replacements must refund the
/// original charge and permit a retry.
#[test]
fn raw_scratch_extents() {
    for policy in [Policy::default(), Policy::permissive()] {
        for phase in 0..3 {
            for (read, write) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let mut state = State::new(&policy);
                ready(state.heap.reserve(&state.host, &mut state.budget, 32, 128)).unwrap();
                let part = state.input(&[120; 8]);
                let raw = state.array(&[part; 3]);
                let args = [Value::Object(state.object(None, &[("raw", raw)]))];
                let slots = state.heap.slot_count().unwrap();
                let memory = state.budget.used(Resource::MemoryBytes);
                state.host.skip.set(phase);
                state.host.request.set(Request::Later { read, write });
                let method = StringMethod::Raw;
                assert!(matches!(
                    ready(state.start(method, Value::Null, &args)),
                    Err(Fault::Capacity)
                ));
                assert_eq!(state.heap.slot_count().unwrap(), slots);
                assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
                assert_eq!(state.budget.used(Resource::HostOperations), 0);
                assert_eq!(state.units(method, Value::Null, &args), &[120; 24]);
            }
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
        state.host.request.set(Request::Refuse);
        assert!(
            matches!(ready(state.start(method,text,&args)), Err(Fault::Host(error)) if error.kind()==io::ErrorKind::OutOfMemory)
        );
        assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
        state.host.request.set(Request::Short);
        assert!(matches!(
            ready(state.start(method, text, &args)),
            Err(Fault::Capacity)
        ));
        assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
        state.host.request.set(Request::Pending);
        {
            let future = pin!(state.start(method, text, &args));
            assert!(
                future
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert_eq!(state.budget.used(Resource::MemoryBytes), memory);
        assert_eq!(state.budget.used(Resource::HostOperations), 0);
        state.host.request.set(Request::Ready);
        assert_eq!(state.units(method, text, &args), &[65; 10]);
        state.host.request.set(Request::Cancel);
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
    state.host.request.set(Request::Refuse);
    assert!(matches!(
        ready(state.start(next, iterator, &[])),
        Err(Fault::Host(_))
    ));
    state.host.request.set(Request::Ready);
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
        ready(string_builtin::call(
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
    let pattern = Value::Object(state.object(None, &[("toString", Value::Object(callable))]));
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
