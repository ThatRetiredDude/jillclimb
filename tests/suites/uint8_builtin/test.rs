//! Codec calls against the installed realm intrinsics and storage services.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::pending;
use std::io;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_bootstrap::initialize;
use jillclimb_buffers::{BufferHost, BufferSlot, Buffers};
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{HeapHost, HeapSlot, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, TypedArrayMethod as Method};
use jillclimb_policy::{Budget, Fault, Host, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_uint8_builtin::Resume;
use jillclimb_value::{ObjectId, PropertyKey, Value};
use jillclimb_view_access::Views;

const TYPE: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const SYNTAX: BuiltinStep = BuiltinStep::Error(ErrorKind::Syntax);

#[derive(Default)]
struct TestHost {
    bytes: Mutex<Option<Response>>,
    cancelled: AtomicBool,
}

impl Host for TestHost {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl HeapHost for TestHost {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Local.heap_slots(count).await.map_err(io::Error::other)
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Local.string_units(count).await.map_err(io::Error::other)
    }
}

impl BigIntHost for TestHost {
    type BigIntBuffer = Vec<u32>;

    async fn bigint_buffer(&self, count: usize) -> Result<Self::BigIntBuffer, Self::Error> {
        Local.bigint_buffer(count).await.map_err(io::Error::other)
    }
}

impl BufferHost for TestHost {
    type BufferSlots = Vec<BufferSlot<Vec<u8>>>;
    type BufferBytes = Vec<u8>;

    async fn buffer_slots(&self, count: usize) -> Result<Self::BufferSlots, Self::Error> {
        Local.buffer_slots(count).await.map_err(io::Error::other)
    }

    async fn buffer_bytes(&self, count: usize) -> Result<Self::BufferBytes, Self::Error> {
        let response = *self.bytes.lock().unwrap();
        let size = match response {
            None => count,
            Some(Response::Refuse) => return Err(io::Error::other("refused bytes")),
            Some(Response::Short) => count - 1,
            Some(Response::Long) => count + 1,
            Some(Response::Wait) => return pending().await,
            Some(Response::Cancel) => {
                self.cancelled.store(true, Relaxed);
                count
            }
        };
        Local.buffer_bytes(size).await.map_err(io::Error::other)
    }
}

#[derive(Clone, Copy)]
enum Response {
    Refuse,
    Short,
    Long,
    Wait,
    Cancel,
}

fn realm(policy: &Policy, run: impl FnOnce(&mut Views<'_, TestHost>)) {
    let host = TestHost::default();
    let mut budget = Budget::new(policy);
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    ready(heap.reserve(&host, &mut budget, 48, 128)).unwrap();
    run(&mut Views {
        host: &host,
        budget: &mut budget,
        heap: &mut heap,
        buffers: &mut Buffers::new(),
        integers: &mut BigInts::new(),
    });
}

async fn invoke(
    v: &mut Views<'_, TestHost>,
    method: Method,
    receiver: Value,
    args: &[Value],
) -> Result<BuiltinStep, Fault<io::Error>> {
    jillclimb_view_builtin::call(
        v.host,
        v.budget,
        v.heap,
        v.buffers,
        v.integers,
        Builtin::TypedArray(method),
        Call {
            receiver,
            args,
            new_target: None,
        },
    )
    .await
}

fn call(
    v: &mut Views<'_, TestHost>,
    method: Method,
    receiver: Value,
    args: &[Value],
) -> BuiltinStep {
    ready(invoke(v, method, receiver, args)).unwrap()
}

fn object(step: BuiltinStep) -> ObjectId {
    let BuiltinStep::Return(Value::Object(id)) = step else {
        panic!("{step:?}")
    };
    id
}

fn text(v: &mut Views<'_, TestHost>, string: &str) -> Value {
    Value::String(v.heap.intern_str(v.host, v.budget, string).unwrap())
}

fn options(v: &mut Views<'_, TestHost>, properties: &[(&str, Value)]) -> Value {
    let id = v
        .heap
        .create_object(v.host, v.budget, ObjectKind::Ordinary, None)
        .unwrap();
    for &(name, value) in properties {
        let key = PropertyKey::String(v.heap.intern_str(v.host, v.budget, name).unwrap());
        assert!(
            v.heap
                .define(v.host, v.budget, id, key, Descriptor::data(value).into())
                .unwrap()
        );
    }
    Value::Object(id)
}

/// Static decoders use the intrinsic prototype regardless of their receiver.
/// Alphabet selection, strict tails and truthy `omitPadding` apply independently.
#[test]
fn intrinsic_and_options() {
    realm(&Policy::default(), |v| {
        let url = text(v, "base64url");
        let strict = text(v, "strict");
        let opts = options(
            v,
            &[
                ("alphabet", url),
                ("lastChunkHandling", strict),
                ("omitPadding", Value::Number(-1.0)),
            ],
        );
        let source = text(v, "-_8=");
        let id = object(call(v, Method::FromBase64, Value::Null, &[source, opts]));
        let target = Value::Object(id);
        assert_eq!(
            v.heap.prototype(id).unwrap(),
            Some(v.heap.intrinsic(Intrinsic::Uint8ArrayPrototype).unwrap())
        );
        for (method, args, expected) in [
            (Method::ToBase64, &[][..], "+/8="),
            (Method::ToBase64, &[opts][..], "-_8"),
            (Method::ToHex, &[Value::Null][..], "fbff"),
        ] {
            let expected = text(v, expected);
            assert_eq!(call(v, method, target, args), BuiltinStep::Return(expected));
        }
        let input = text(v, "-_9=");
        assert_eq!(
            call(v, Method::FromBase64, Value::Undefined, &[input, opts]),
            SYNTAX
        );
        assert_eq!(call(v, Method::SetFromBase64, target, &[source]), SYNTAX);
        let invalid = options(v, &[("alphabet", Value::Boolean(false))]);
        assert_eq!(call(v, Method::ToBase64, target, &[invalid]), TYPE);
        let invalid = options(v, &[("lastChunkHandling", url)]);
        assert_eq!(
            call(v, Method::SetFromBase64, target, &[source, invalid]),
            TYPE
        );
        assert_eq!(
            call(v, Method::FromBase64, target, &[source, Value::Null]),
            TYPE
        );
        assert_eq!(call(v, Method::FromHex, target, &[target]), TYPE);
        assert_eq!(call(v, Method::ToHex, opts, &[]), TYPE);
    });
}

/// Setters respect view offsets and bounds. Syntax errors commit only
/// the complete prefix. Successful results expose ordinary data properties.
#[test]
fn subarrays_and_prefixes() {
    realm(&Policy::default(), |v| {
        let input = text(v, "FE0102030405AB");
        let array = object(call(v, Method::FromHex, Value::Undefined, &[input]));
        let backing = v.indexed(array).unwrap().backing.id;
        let view = object(call(
            v,
            Method::Subarray,
            Value::Object(array),
            &[Value::Number(1.0), Value::Number(-1.0)],
        ));
        let target = Value::Object(view);
        let input = text(v, "00FF??");
        assert_eq!(call(v, Method::SetFromHex, target, &[input]), SYNTAX);
        assert_eq!(
            v.buffers.get(backing).unwrap().1,
            [0xfe, 0, 0xff, 3, 4, 5, 0xab]
        );
        let input = text(v, "Zm9v?");
        assert_eq!(call(v, Method::SetFromBase64, target, &[input]), SYNTAX);
        assert_eq!(
            v.buffers.get(backing).unwrap().1,
            [0xfe, 102, 111, 111, 4, 5, 0xab]
        );
        let input = text(v, " A A E C AwQ= ");
        let result = object(call(v, Method::SetFromBase64, target, &[input]));
        assert_eq!(
            v.buffers.get(backing).unwrap().1,
            [0xfe, 0, 1, 2, 3, 4, 0xab]
        );
        assert_eq!(
            v.heap.prototype(result).unwrap(),
            Some(v.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap())
        );
        for (name, expected) in [("read", 14.0), ("written", 5.0)] {
            let units: Vec<_> = name.encode_utf16().collect();
            let descriptor = v
                .heap
                .own_units(v.host, v.budget, result, &units)
                .unwrap()
                .unwrap();
            assert!(descriptor.enumerable && descriptor.configurable);
            let Kind::Data {
                value,
                writable: true,
            } = descriptor.kind
            else {
                panic!()
            };
            assert_eq!(value, Value::Number(expected));
        }
        v.buffers.detach(v.host, v.budget, backing).unwrap();
        assert_eq!(call(v, Method::SetFromHex, target, &[input]), TYPE);
        assert_eq!(call(v, Method::ToBase64, target, &[]), TYPE);
    });
}

/// Storage refusal, wrong lengths and dropped or cancelled calls publish
/// neither a partial view nor a partial setter result. Nonterminal failures
/// can be retried using the same stores and budget.
#[test]
fn storage_interruptions() {
    for policy in [Policy::default(), Policy::permissive()] {
        for method in [Method::FromHex, Method::SetFromHex] {
            realm(&policy, |v| {
                let initial = text(v, "1234");
                let id = object(call(v, Method::FromHex, Value::Undefined, &[initial]));
                let backing = v.indexed(id).unwrap().backing.id;
                let args = [text(v, "abcd")];
                for response in [
                    Response::Refuse,
                    Response::Short,
                    Response::Long,
                    Response::Wait,
                    Response::Cancel,
                ] {
                    let slots = v.heap.slot_count().unwrap();
                    let memory = v.budget.used(Resource::MemoryBytes);
                    let count = v.buffers.count();
                    *v.host.bytes.lock().unwrap() = Some(response);
                    {
                        let mut future = pin!(invoke(v, method, Value::Object(id), &args));
                        let poll = future
                            .as_mut()
                            .poll(&mut Context::from_waker(Waker::noop()));
                        match response {
                            Response::Refuse => assert!(
                                matches!(poll, Poll::Ready(Err(Fault::Host(e))) if e.to_string() == "refused bytes")
                            ),
                            Response::Short | Response::Long => {
                                assert!(matches!(poll, Poll::Ready(Err(Fault::Capacity))))
                            }
                            Response::Wait => assert!(poll.is_pending()),
                            Response::Cancel => {
                                assert!(matches!(poll, Poll::Ready(Err(Fault::Cancelled))))
                            }
                        }
                    }
                    assert_eq!(v.heap.slot_count().unwrap(), slots);
                    assert_eq!(v.budget.used(Resource::MemoryBytes), memory);
                    assert_eq!(v.buffers.count(), count);
                    assert_eq!(v.buffers.get(backing).unwrap().1, [0x12, 0x34]);
                    *v.host.bytes.lock().unwrap() = None;
                    if !matches!(response, Response::Cancel) {
                        object(call(v, method, Value::Object(id), &args));
                        if method == Method::SetFromHex {
                            assert_eq!(v.buffers.get(backing).unwrap().1, [0xab, 0xcd]);
                            object(call(v, method, Value::Object(id), &[initial]));
                        }
                    }
                }
            });
        }
    }
}

fn getter(v: &mut Views<'_, TestHost>, owner: ObjectId, name: &str, callee: ObjectId) {
    let key = PropertyKey::String(v.heap.intern_str(v.host, v.budget, name).unwrap());
    let desc = Descriptor {
        configurable: true,
        enumerable: true,
        kind: Kind::Accessor {
            get: Some(callee),
            set: None,
        },
    };
    assert!(
        v.heap
            .define(v.host, v.budget, owner, key, desc.into())
            .unwrap()
    );
}

fn begin(
    v: &mut Views<'_, TestHost>,
    method: Method,
    receiver: Value,
    args: &[Value],
) -> CallStep<Resume> {
    ready(jillclimb_uint8_builtin::begin(
        v,
        jillclimb_uint8_builtin::Method::parse(method).unwrap(),
        Call {
            receiver,
            args,
            new_target: None,
        },
    ))
    .unwrap()
}

fn called(step: CallStep<Resume>, expected: ObjectId, options: Value) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args: Arguments::None,
        resume,
    } = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(callee, expected);
    assert_eq!(receiver, options);
    resume
}

fn completed(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(outcome) = step else {
        panic!("{step:?}")
    };
    outcome
}

/// The inherited alphabet getter receives the original options object.
/// Its side effects can install the next getter and alter the source bytes.
#[test]
fn encode_getters() {
    realm(&Policy::default(), |v| {
        let source = text(v, "00");
        let target = object(call(v, Method::FromHex, Value::Undefined, &[source]));
        let first = v.heap.intrinsic(Intrinsic::String).unwrap();
        let second = v.heap.intrinsic(Intrinsic::Number).unwrap();
        let Value::Object(proto) = options(v, &[]) else {
            panic!()
        };
        getter(v, proto, "alphabet", first);
        let options = v
            .heap
            .create_object(v.host, v.budget, ObjectKind::Ordinary, Some(proto))
            .unwrap();
        let args = [Value::Object(options)];
        assert_eq!(
            completed(begin(v, Method::ToBase64, Value::Null, &args)),
            TYPE
        );
        let initial = begin(v, Method::ToBase64, Value::Object(target), &args);
        let resume = called(initial, first, Value::Object(options));
        getter(v, options, "omitPadding", second);
        let alphabet = text(v, "base64url");
        let step = ready(jillclimb_uint8_builtin::resume(v, resume, Ok(alphabet))).unwrap();
        let resume = called(step, second, Value::Object(options));
        let backing = v.indexed(target).unwrap().backing.id;
        v.buffers.get_mut(v.host, v.budget, backing).unwrap().1[0] = 0xff;
        let step = ready(jillclimb_uint8_builtin::resume(
            v,
            resume,
            Ok(Value::Object(options)),
        ))
        .unwrap();
        assert_eq!(completed(step), BuiltinStep::Return(text(v, "_w")));
    });
}

/// A rejected alphabet skips the second getter. A guest throw propagates
/// intact. Buffer validation happens only after the final getter returns.
#[test]
fn decode_getters() {
    realm(&Policy::default(), |v| {
        let source = text(v, "00");
        let target = object(call(v, Method::FromHex, Value::Undefined, &[source]));
        let receiver = Value::Object(target);
        let first = v.heap.intrinsic(Intrinsic::String).unwrap();
        let second = v.heap.intrinsic(Intrinsic::Number).unwrap();
        let opts = options(v, &[]);
        let Value::Object(id) = opts else { panic!() };
        getter(v, id, "alphabet", first);
        getter(v, id, "lastChunkHandling", second);
        let input = text(v, "Zh==");
        let args = [input, opts];
        assert_eq!(
            completed(begin(v, Method::FromBase64, receiver, &[Value::Null, opts])),
            TYPE
        );
        let initial = begin(v, Method::FromBase64, receiver, &args);
        let resume = called(initial, first, opts);
        let step = ready(jillclimb_uint8_builtin::resume(v, resume, Ok(Value::Null))).unwrap();
        assert_eq!(completed(step), TYPE);

        let initial = begin(v, Method::SetFromBase64, receiver, &args);
        let resume = called(initial, first, opts);
        let step = ready(jillclimb_uint8_builtin::resume(
            v,
            resume,
            Ok(Value::Undefined),
        ))
        .unwrap();
        let resume = called(step, second, opts);
        let backing = v.indexed(target).unwrap().backing.id;
        v.buffers.detach(v.host, v.budget, backing).unwrap();
        let step = ready(jillclimb_uint8_builtin::resume(v, resume, Err(receiver))).unwrap();
        assert_eq!(completed(step), BuiltinStep::Throw(receiver));

        let strict = text(v, "strict");
        for (method, expected) in [(Method::SetFromBase64, TYPE), (Method::FromBase64, SYNTAX)] {
            let initial = begin(v, method, receiver, &args);
            let resume = called(initial, first, opts);
            let step = ready(jillclimb_uint8_builtin::resume(
                v,
                resume,
                Ok(Value::Undefined),
            ))
            .unwrap();
            let resume = called(step, second, opts);
            let step = ready(jillclimb_uint8_builtin::resume(v, resume, Ok(strict))).unwrap();
            assert_eq!(completed(step), expected);
        }
    });
}

/// Resuming a suspended codec cannot bypass cancellation under either preset.
#[test]
fn cancelled_getter() {
    for policy in [Policy::default(), Policy::permissive()] {
        realm(&policy, |v| {
            let source = text(v, "88");
            let target = object(call(v, Method::FromHex, Value::Undefined, &[source]));
            let backing = v.indexed(target).unwrap().backing.id;
            let callee = v.heap.intrinsic(Intrinsic::Number).unwrap();
            let opts = options(v, &[]);
            let Value::Object(id) = opts else { panic!() };
            getter(v, id, "lastChunkHandling", callee);
            let input = text(v, "AA");
            let step = begin(
                v,
                Method::SetFromBase64,
                Value::Object(target),
                &[input, opts],
            );
            let resume = called(step, callee, opts);
            let slots = v.heap.slot_count().unwrap();
            v.host.cancelled.store(true, Relaxed);
            assert!(matches!(
                ready(jillclimb_uint8_builtin::resume(
                    v,
                    resume,
                    Ok(Value::Undefined)
                )),
                Err(Fault::Cancelled)
            ));
            assert_eq!(v.heap.slot_count().unwrap(), slots);
            assert_eq!(v.buffers.get(backing).unwrap().1, [0x88]);
        });
    }
}

/// Identical receiver, string and options IDs do not authorize a setter
/// on another heap. Rejection leaves both calls usable on their own heap.
#[test]
fn getter_is_bound_to_the_original_heap() {
    fn prepare(v: &mut Views<'_, TestHost>) -> (ObjectId, Resume) {
        let zeros = text(v, "00");
        let target = object(call(v, Method::FromHex, Value::Undefined, &[zeros]));
        let first = v.heap.intrinsic(Intrinsic::String).unwrap();
        let opts = options(v, &[]);
        let Value::Object(id) = opts else { panic!() };
        getter(v, id, "alphabet", first);
        let input = text(v, "/w==");
        let step = begin(
            v,
            Method::SetFromBase64,
            Value::Object(target),
            &[input, opts],
        );
        (target, called(step, first, opts))
    }

    realm(&Policy::default(), |v| {
        let (target, pending) = prepare(v);
        realm(&Policy::default(), |other| {
            let (slot, own) = prepare(other);
            assert_eq!(slot, target);
            let backing = other.indexed(slot).unwrap().backing.id;
            let fuel = other.budget.used(Resource::Fuel);
            let outcome = ready(jillclimb_uint8_builtin::resume(
                other,
                pending,
                Ok(Value::Undefined),
            ));
            assert_eq!(other.buffers.get(backing).unwrap().1, [0]);
            assert!(matches!(outcome, Err(Fault::InvalidState)));
            assert_eq!(other.budget.used(Resource::Fuel), fuel);
            object(completed(
                ready(jillclimb_uint8_builtin::resume(
                    other,
                    own,
                    Ok(Value::Undefined),
                ))
                .unwrap(),
            ));
            assert_eq!(other.buffers.get(backing).unwrap().1, [255]);
        });
        let step = ready(jillclimb_uint8_builtin::resume(
            v,
            pending,
            Ok(Value::Undefined),
        ))
        .unwrap();
        object(completed(step));
        let backing = v.indexed(target).unwrap().backing.id;
        assert_eq!(v.buffers.get(backing).unwrap().1, [255]);
    });
}

/// A rollback can recycle an option or input slot. No pending getter may
/// escape a provisional heap or accept provisional results.
#[test]
fn getter_requires_published_slots() {
    realm(&Policy::default(), |v| {
        let first = v.heap.intrinsic(Intrinsic::String).unwrap();
        let opts = options(v, &[]);
        let Value::Object(id) = opts else { panic!() };
        getter(v, id, "alphabet", first);
        let input = text(v, "AQ==");
        let pending = called(
            begin(v, Method::FromBase64, Value::Undefined, &[input, opts]),
            first,
            opts,
        );
        {
            let mut batch = v.heap.batch();
            let mut temp = Views {
                host: v.host,
                budget: v.budget,
                heap: &mut batch,
                buffers: v.buffers,
                integers: v.integers,
            };
            let provisional = text(&mut temp, "Ag==");
            let outcome = ready(jillclimb_uint8_builtin::begin(
                &mut temp,
                jillclimb_uint8_builtin::Method::parse(Method::FromBase64).unwrap(),
                Call {
                    receiver: Value::Undefined,
                    args: &[provisional, opts],
                    new_target: None,
                },
            ));
            assert!(matches!(outcome, Err(Fault::InvalidState)));
            let outcome = ready(jillclimb_uint8_builtin::resume(
                &mut temp,
                pending,
                Err(provisional),
            ));
            assert!(matches!(outcome, Err(Fault::InvalidState)));
        }
        let step = ready(jillclimb_uint8_builtin::resume(
            v,
            pending,
            Ok(Value::Undefined),
        ))
        .unwrap();
        let result = object(completed(step));
        let backing = v.indexed(result).unwrap().backing.id;
        assert_eq!(v.buffers.get(backing).unwrap().1, [1]);
    });
}
