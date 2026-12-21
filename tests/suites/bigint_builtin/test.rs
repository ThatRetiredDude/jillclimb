#![forbid(unsafe_code)]
#![cfg(test)]

use std::fmt;
use std::future::pending;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_bigint_builtin::{Resume, begin, to_bigint, to_biguint64, to_i128};
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind, OwnedHeap};
use jillclimb_intrinsic::{BigIntMethod, Builtin, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Host, OwnedBudget, Policy, Resource};
use jillclimb_property::Partial;
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, StringId, Value};

struct Realm {
    host: Provider,
    budget: OwnedBudget,
    heap: OwnedHeap<Provider>,
    integers: BigInts<Provider>,
}

impl Realm {
    fn new() -> Self {
        Self {
            host: Provider::default(),
            budget: Budget::new(&Policy::permissive()),
            heap: Heap::new(),
            integers: BigInts::new(),
        }
    }

    fn call(&mut self, method: BigIntMethod, receiver: Value, args: &[Value]) -> BuiltinStep {
        let frame = Call {
            receiver,
            new_target: None,
            args,
        };
        self.invoke(method, frame).unwrap()
    }

    fn invoke(
        &mut self,
        method: BigIntMethod,
        frame: Call<'_>,
    ) -> Result<BuiltinStep, Fault<fmt::Error>> {
        Ok(complete(self.start(method, frame)?))
    }

    fn start(
        &mut self,
        method: BigIntMethod,
        frame: Call<'_>,
    ) -> Result<CallStep<Resume>, Fault<fmt::Error>> {
        finish(begin(
            &self.host,
            &mut self.budget,
            &mut self.heap,
            &mut self.integers,
            method,
            frame,
        ))
    }

    fn resume(&mut self, state: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        finish(jillclimb_bigint_builtin::resume(
            &self.host,
            &mut self.budget,
            &mut self.heap,
            &mut self.integers,
            state,
            result,
        ))
        .unwrap()
    }

    fn with_hooks() -> (Self, [Value; 2]) {
        Self::with_policy(&Policy::permissive())
    }

    fn with_policy(policy: &Policy) -> (Self, [Value; 2]) {
        let mut r = Self::new();
        r.budget = Budget::new(policy);
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        finish(r.heap.reserve(
            &r.host,
            &mut r.budget,
            roots + 7,
            WellKnownSymbol::ToPrimitive.description().len(),
        ))
        .unwrap();
        r.heap.initialize_roots(&r.host, &mut r.budget).unwrap();
        let key = r
            .heap
            .create_well_known(&r.host, &mut r.budget, WellKnownSymbol::ToPrimitive)
            .unwrap();
        let hook = r
            .heap
            .create_object(
                &r.host,
                &mut r.budget,
                ObjectKind::Builtin(Builtin::BigInt(BigIntMethod::ValueOf)),
                None,
            )
            .unwrap();
        let args = std::array::from_fn(|_| {
            let id = r
                .heap
                .create_object(&r.host, &mut r.budget, ObjectKind::Ordinary, None)
                .unwrap();
            assert!(
                r.heap
                    .define(
                        &r.host,
                        &mut r.budget,
                        id,
                        PropertyKey::Symbol(key),
                        Partial::value(Value::Object(hook)),
                    )
                    .unwrap()
            );
            Value::Object(id)
        });
        (r, args)
    }

    fn requested(&self, step: CallStep<Resume>, value: Value) -> Resume {
        let CallStep::Call {
            receiver,
            args,
            resume,
            ..
        } = step
        else {
            panic!("missing conversion");
        };
        assert_eq!(receiver, value);
        let [Value::String(hint)] = args.as_ref() else {
            panic!("missing hint");
        };
        assert_eq!(self.heap.string(*hint).unwrap(), b"number".map(u16::from));
        resume
    }

    fn text(&mut self, s: &str) -> Value {
        finish(self.heap.reserve(&self.host, &mut self.budget, 1, s.len())).unwrap();
        Value::String(
            self.heap
                .intern_str(&self.host, &mut self.budget, s)
                .unwrap(),
        )
    }

    fn integer(&mut self, argument: Value) -> Value {
        let BuiltinStep::Return(value @ Value::BigInt(_)) =
            self.call(BigIntMethod::Constructor, Value::Undefined, &[argument])
        else {
            panic!("expected integer")
        };
        value
    }
}

#[derive(Default)]
struct Provider {
    delay: AtomicUsize,
    cancelled: Arc<AtomicBool>,
    stop_on_read: Arc<AtomicBool>,
    shorten: bool,
}

impl Host for Provider {
    type Error = fmt::Error;
    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl HeapHost for Provider {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Ok(vec![HeapSlot::default(); count])
    }
    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Ok(vec![0; count])
    }
}

struct Buffer {
    limbs: Vec<u32>,
    stop_on_read: Arc<AtomicBool>,
    shorten: bool,
    cancelled: Arc<AtomicBool>,
}

impl AsRef<[u32]> for Buffer {
    fn as_ref(&self) -> &[u32] {
        if self.stop_on_read.swap(false, Relaxed) {
            self.cancelled.store(true, Relaxed);
            if self.shorten {
                return &[];
            }
        }
        &self.limbs
    }
}

impl AsMut<[u32]> for Buffer {
    fn as_mut(&mut self) -> &mut [u32] {
        &mut self.limbs
    }
}

impl BigIntHost for Provider {
    type BigIntBuffer = Buffer;
    async fn bigint_buffer(&self, words: usize) -> Result<Self::BigIntBuffer, Self::Error> {
        if words > 128 {
            return Err(fmt::Error);
        }
        if self
            .delay
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            == Ok(1)
        {
            pending::<()>().await;
        }
        Ok(Buffer {
            limbs: vec![0; words],
            stop_on_read: Arc::clone(&self.stop_on_read),
            shorten: self.shorten,
            cancelled: Arc::clone(&self.cancelled),
        })
    }
}

fn complete(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(value) = step else {
        panic!("unexpected callback");
    };
    value
}

fn finish<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("test provider is synchronous")
    };
    value
}

/// The `BigInt` function accepts integral Numbers and primitive integers,
/// rejects construction, and distinguishes conversion error kinds.
#[test]
fn constructor() {
    let mut r = Realm::new();
    let one = r.integer(Value::Boolean(true));
    let hex = r.text("0x01");
    assert_eq!(r.integer(hex), one);
    assert_eq!(r.integer(Value::Number(1.0)), one);
    assert_eq!(r.integer(one), one);
    assert_eq!(
        r.integer(Value::Boolean(false)),
        r.integer(Value::Number(-0.0))
    );
    let invalid = r.text("+0x1");
    for (value, kind) in [
        (Value::Undefined, ErrorKind::Type),
        (Value::Null, ErrorKind::Type),
        (Value::Number(f64::NAN), ErrorKind::Range),
        (Value::Number(0.5), ErrorKind::Range),
        (invalid, ErrorKind::Syntax),
    ] {
        assert_eq!(
            r.call(BigIntMethod::Constructor, Value::Undefined, &[value]),
            BuiltinStep::Error(kind)
        );
    }
    let frame = Call {
        receiver: Value::Undefined,
        new_target: Some(ObjectId::new(0)),
        args: &[invalid],
    };
    assert_eq!(
        r.invoke(BigIntMethod::Constructor, frame),
        Ok(BuiltinStep::Error(ErrorKind::Type))
    );
}

/// Width conversion precedes integer conversion, including for zero bits.
/// Signed and unsigned truncation share the same low-order bits.
#[test]
fn truncate() {
    let mut r = Realm::new();
    let eleven = r.text("11");
    let invalid = r.text("11n");
    let positive = r.integer(Value::Number(11.0));
    let negative = r.integer(Value::Number(-5.0));
    let wide = Value::Number(9_007_199_254_740_991.0);
    for (method, argument, expected) in [
        (BigIntMethod::AsIntN, eleven, negative),
        (BigIntMethod::AsUintN, negative, positive),
    ] {
        assert_eq!(
            r.call(method, Value::Undefined, &[Value::Number(4.9), argument]),
            BuiltinStep::Return(expected)
        );
        for (width, value, kind) in [
            (Value::Number(-1.0), invalid, ErrorKind::Range),
            (Value::Number(f64::INFINITY), positive, ErrorKind::Range),
            (
                Value::Number(9_007_199_254_740_992.0),
                positive,
                ErrorKind::Range,
            ),
            (positive, invalid, ErrorKind::Type),
            (Value::Number(0.0), invalid, ErrorKind::Syntax),
            (Value::Undefined, Value::Number(3.0), ErrorKind::Type),
        ] {
            assert_eq!(
                r.call(method, Value::Undefined, &[width, value]),
                BuiltinStep::Error(kind)
            );
        }
        assert_eq!(
            r.call(method, Value::Undefined, &[Value::Number(-0.5), eleven]),
            BuiltinStep::Return(Value::BigInt(BigIntId::ZERO))
        );
        assert_eq!(
            r.call(method, Value::Undefined, &[wide, expected]),
            BuiltinStep::Return(expected)
        );
    }
    // Unsigned extension of a negative value at this width cannot fit
    // even the representation. Reject before the host receives a request.
    let frame = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[wide, negative],
    };
    assert_eq!(
        r.invoke(BigIntMethod::AsUintN, frame),
        Ok(BuiltinStep::Error(ErrorKind::Range))
    );
}

/// Validate the receiver before converting the radix. A boxed integer's
/// internal slot is usable directly, but is never inherited by its children.
#[test]
fn receiver_and_radix() {
    let mut r = Realm::new();
    let arg = r.text("18446744073709551615");
    let value = r.integer(arg);
    let Value::BigInt(id) = value else {
        panic!("expected integer")
    };
    finish(r.heap.reserve(&r.host, &mut r.budget, 2, 0)).unwrap();
    let boxed = r
        .heap
        .create_object(&r.host, &mut r.budget, ObjectKind::BigInt(id), None)
        .unwrap();
    let child = r
        .heap
        .create_object(&r.host, &mut r.budget, ObjectKind::Ordinary, Some(boxed))
        .unwrap();
    let radix = r.text("16.9");
    let hex = r.text("ffffffffffffffff");
    let grouped = r.text("18,446,744,073,709,551,615");
    for receiver in [value, Value::Object(boxed)] {
        assert_eq!(
            r.call(BigIntMethod::ValueOf, receiver, &[radix]),
            BuiltinStep::Return(value)
        );
        assert_eq!(
            r.call(BigIntMethod::ToString, receiver, &[]),
            BuiltinStep::Return(arg)
        );
        assert_eq!(
            r.call(BigIntMethod::ToString, receiver, &[radix]),
            BuiltinStep::Return(hex)
        );
        assert_eq!(
            r.call(BigIntMethod::ToLocaleString, receiver, &[]),
            BuiltinStep::Return(grouped)
        );
        for invalid in [1.99, 37.0, f64::NAN, f64::INFINITY, 258.0] {
            assert_eq!(
                r.call(BigIntMethod::ToString, receiver, &[Value::Number(invalid)]),
                BuiltinStep::Error(ErrorKind::Range)
            );
        }
        assert_eq!(
            r.call(BigIntMethod::ToString, receiver, &[value]),
            BuiltinStep::Error(ErrorKind::Type)
        );
    }
    for method in [
        BigIntMethod::ToString,
        BigIntMethod::ToLocaleString,
        BigIntMethod::ValueOf,
    ] {
        assert_eq!(
            r.call(method, Value::Object(child), &[Value::Number(1.0)]),
            BuiltinStep::Error(ErrorKind::Type)
        );
    }
}

/// Refusal by the integer host must bypass guest `TypeError` and `SyntaxError`
/// handling. Existing integer identities remain valid for a retry.
#[test]
fn refusal() {
    let mut r = Realm::new();
    let original = r.integer(Value::Boolean(true));
    let text = r.text(&"7".repeat(2048));
    let frame = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[text],
    };
    assert_eq!(
        r.invoke(BigIntMethod::Constructor, frame),
        Err(Fault::Host(fmt::Error))
    );
    assert_eq!(r.integer(original), original);
}

/// Refusing the sign-extension buffer after parsing a negative string
/// must not publish a private intermediate integer or retain its storage.
#[test]
fn refusal_after_conversion() {
    let mut realm = Realm::new();
    let value = realm.text("-1");
    let before = realm.budget.used(Resource::MemoryBytes);
    let frame = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[Value::Number(8192.0), value],
    };
    assert_eq!(
        realm.invoke(BigIntMethod::AsUintN, frame),
        Err(Fault::Host(fmt::Error))
    );
    assert_eq!(realm.budget.used(Resource::MemoryBytes), before);
    assert!(realm.integers.id_at(1).is_none());
}

/// Dropping or cancelling a width conversion releases all provisional
/// storage at every boundary. A retry publishes only the wrapped result.
#[test]
fn staged_width() {
    for policy in [Policy::default(), Policy::permissive()] {
        for string in [false, true] {
            for at in 1..=if string { 3 } else { 2 } {
                for cancel in [false, true] {
                    let mut realm = Realm::new();
                    realm.budget = Budget::new(&policy);
                    let value = if string {
                        realm.text("-3")
                    } else {
                        Value::Boolean(true)
                    };
                    let before = realm.budget.used(Resource::MemoryBytes);
                    realm.host.delay.store(at, Relaxed);
                    let frame = Call {
                        receiver: Value::Undefined,
                        new_target: None,
                        args: &[Value::Number(1.0), value],
                    };
                    {
                        let mut future = pin!(begin(
                            &realm.host,
                            &mut realm.budget,
                            &mut realm.heap,
                            &mut realm.integers,
                            BigIntMethod::AsIntN,
                            frame
                        ));
                        let mut cx = Context::from_waker(Waker::noop());
                        assert!(future.as_mut().poll(&mut cx).is_pending());
                        if cancel {
                            realm.host.cancelled.store(true, Relaxed);
                            assert!(matches!(
                                future.as_mut().poll(&mut cx),
                                Poll::Ready(Err(Fault::Cancelled))
                            ));
                        }
                    }
                    assert_eq!(realm.budget.used(Resource::MemoryBytes), before);
                    assert!(realm.integers.id_at(1).is_none());
                    if !cancel {
                        let step = realm.invoke(BigIntMethod::AsIntN, frame);
                        let id = realm.integers.id_at(1).unwrap();
                        assert_eq!(step, Ok(BuiltinStep::Return(Value::BigInt(id))));
                        let result = realm.integers.get(id).unwrap();
                        assert!(result.negative());
                        assert_eq!(result.limbs(), &[1]);
                        assert!(realm.integers.id_at(2).is_none());
                    }
                }
            }
        }
    }
}

/// Primitive typed writes keep only the residue modulo 2⁶⁴. Even a
/// very long string requires no host storage or intermediate identity.
#[test]
fn typed_bits() {
    const FUEL: usize = 1_000_000;
    let mut realm = Realm::new();
    let negative = realm.integer(Value::Number(-2.0));
    let digits = format!("0x1{}ff", "0".repeat(4096));
    let long = realm.text(&digits);
    let negative_text = realm.text("-18446744073709551617");
    let invalid = realm.text("z0000000000000000000000000000000000000000");
    let memory = realm.budget.used(Resource::MemoryBytes);
    realm.host.delay.store(1, Relaxed);
    for (primitive, expected) in [
        (Value::Boolean(false), Ok(0)),
        (Value::Boolean(true), Ok(1)),
        (negative, Ok(u64::MAX - 1)),
        (long, Ok(255)),
        (negative_text, Ok(u64::MAX)),
        (invalid, Err(ErrorKind::Syntax)),
        (Value::Number(2.0), Err(ErrorKind::Type)),
        (Value::Undefined, Err(ErrorKind::Type)),
        (Value::Null, Err(ErrorKind::Type)),
    ] {
        assert_eq!(
            jillclimb_bigint_builtin::to_biguint64(
                &realm.host,
                &mut realm.budget,
                &realm.heap,
                &realm.integers,
                primitive
            ),
            Ok(expected)
        );
    }
    assert_eq!(realm.budget.used(Resource::MemoryBytes), memory);
    assert_eq!(realm.host.delay.load(Relaxed), 1);
    assert!(realm.integers.id_at(2).is_none());

    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, jillclimb_policy::Limit::Finite(FUEL));
    let mut realm = Realm::new();
    realm.budget = Budget::new(&policy);
    let long = realm.text(&digits);
    let spent = realm.budget.used(Resource::Fuel);
    realm
        .budget
        .spend(&realm.host, Resource::Fuel, FUEL - spent - 10)
        .unwrap();
    assert_eq!(
        jillclimb_bigint_builtin::to_biguint64(
            &realm.host,
            &mut realm.budget,
            &realm.heap,
            &realm.integers,
            long
        ),
        Err(Fault::Exhausted(Resource::Fuel))
    );
}

/// Convert the width before accessing the second argument, even on abrupt
/// completion. A zero width still requires a valid `BigInt` conversion.
#[test]
fn width_coercion_order() {
    let (mut r, args) = Realm::with_hooks();
    let frame = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &args,
    };
    let request = r.start(BigIntMethod::AsIntN, frame).unwrap();
    let width = r.requested(request, args[0]);
    assert_eq!(
        complete(r.resume(width, Ok(Value::Number(-1.0)))),
        BuiltinStep::Error(ErrorKind::Range)
    );
    let second = r.resume(width, Ok(Value::Number(0.0)));
    let input = r.requested(second, args[1]);
    assert_eq!(
        complete(r.resume(input, Err(args[0]))),
        BuiltinStep::Throw(args[0])
    );
    assert_eq!(
        complete(r.resume(input, Ok(Value::Number(1.0)))),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let second = r.resume(width, Ok(Value::Number(8.0)));
    let input = r.requested(second, args[1]);
    let decimal = r.text("255");
    let result = complete(r.resume(input, Ok(decimal)));
    assert_eq!(result, BuiltinStep::Return(r.integer(Value::Number(-1.0))));
}

/// Number results of guest hooks are accepted only by the constructor.
/// A radix of undefined after coercion differs from an omitted argument.
#[test]
fn constructor_and_radix_hooks() {
    let (mut r, args) = Realm::with_hooks();
    let mut frame = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &args,
    };
    let step = r.start(BigIntMethod::Constructor, frame).unwrap();
    let state = r.requested(step, args[0]);
    let integer = r.integer(Value::Number(255.0));
    assert_eq!(
        complete(r.resume(state, Ok(Value::Number(255.0)))),
        BuiltinStep::Return(integer)
    );
    assert_eq!(
        complete(r.resume(state, Ok(Value::Number(1.5)))),
        BuiltinStep::Error(ErrorKind::Range)
    );
    assert_eq!(
        r.invoke(BigIntMethod::ToString, frame).unwrap(),
        BuiltinStep::Error(ErrorKind::Type)
    );
    frame.receiver = integer;
    let step = r.start(BigIntMethod::ToString, frame).unwrap();
    let state = r.requested(step, args[0]);
    assert_eq!(
        complete(r.resume(state, Ok(Value::Undefined))),
        BuiltinStep::Error(ErrorKind::Range)
    );
    assert_eq!(
        complete(r.resume(state, Ok(Value::Number(16.3)))),
        BuiltinStep::Return(r.text("ff"))
    );
}

/// Even after both guest conversion hooks, host suspension, cancellation
/// and drop must release staged storage and preserve consumed fuel.
#[test]
fn suspended_resume() {
    for policy in [Policy::default(), Policy::permissive()] {
        for at in 1..=3 {
            for cancel in [false, true] {
                let (mut r, args) = Realm::with_policy(&policy);
                let value = r.text("-3");
                let frame = Call {
                    receiver: Value::Undefined,
                    new_target: None,
                    args: &args,
                };
                let step = r.start(BigIntMethod::AsIntN, frame).unwrap();
                let width = r.requested(step, args[0]);
                let step = r.resume(width, Ok(Value::Number(1.0)));
                let state = r.requested(step, args[1]);
                let before = r.budget.used(Resource::MemoryBytes);
                let fuel = r.budget.used(Resource::Fuel);
                r.host.delay.store(at, Relaxed);
                {
                    let mut task = pin!(jillclimb_bigint_builtin::resume(
                        &r.host,
                        &mut r.budget,
                        &mut r.heap,
                        &mut r.integers,
                        state,
                        Ok(value)
                    ));
                    let mut cx = Context::from_waker(Waker::noop());
                    assert!(task.as_mut().poll(&mut cx).is_pending());
                    if cancel {
                        r.host.cancelled.store(true, Relaxed);
                        assert!(matches!(
                            task.as_mut().poll(&mut cx),
                            Poll::Ready(Err(Fault::Cancelled))
                        ));
                    }
                }
                assert_eq!(r.budget.used(Resource::MemoryBytes), before);
                assert!(r.budget.used(Resource::Fuel) > fuel);
                assert!(r.integers.id_at(1).is_none());
                if !cancel {
                    assert_eq!(
                        complete(r.resume(state, Ok(value))),
                        BuiltinStep::Return(r.integer(Value::Number(-1.0)))
                    );
                    assert!(r.integers.id_at(2).is_none());
                }
            }
        }
    }
}

/// Terminal budget failure takes precedence over a resumed guest throw.
#[test]
fn exhausted_resume() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, jillclimb_policy::Limit::Finite(500_000));
    let (mut r, args) = Realm::with_policy(&policy);
    let frame = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &args,
    };
    let step = r.start(BigIntMethod::Constructor, frame).unwrap();
    let state = r.requested(step, args[0]);
    let remaining = 500_000 - r.budget.used(Resource::Fuel);
    r.budget.charge(&r.host, Resource::Fuel, remaining).unwrap();
    let result = finish(jillclimb_bigint_builtin::resume(
        &r.host,
        &mut r.budget,
        &mut r.heap,
        &mut r.integers,
        state,
        Err(args[1]),
    ));
    assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
    assert!(r.integers.id_at(1).is_none());
}

/// Exact primitive conversion distinguishes type, syntax and range
/// failures and requires no scratch space or extra identities.
#[test]
fn bounded_integers() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::new();
        r.budget = Budget::new(&policy);
        let min = finish(r.integers.intern_i128(&r.host, &mut r.budget, i128::MIN)).unwrap();
        let text = r.text("-170141183460469231731687303715884105728");
        assert_eq!(r.integer(text), Value::BigInt(min));
        let wider = r.text("0x80000000000000000000000000000000");
        let integer = r.integer(wider);
        let bad = r.text("9999999999999999999999999999999999999999999.");
        let zero = r.text(" -000 ");
        r.host.delay.store(1, Relaxed);
        let before = r.budget.used(Resource::MemoryBytes);
        for (input, want) in [
            (Value::BigInt(min), Ok(i128::MIN)),
            (text, Ok(i128::MIN)),
            (integer, Err(ErrorKind::Range)),
            (wider, Err(ErrorKind::Range)),
            (zero, Ok(0)),
            (bad, Err(ErrorKind::Syntax)),
            (Value::Boolean(true), Ok(1)),
            (Value::Number(1.0), Err(ErrorKind::Type)),
            (Value::Null, Err(ErrorKind::Type)),
        ] {
            assert_eq!(
                jillclimb_bigint_builtin::to_i128(
                    &r.host,
                    &mut r.budget,
                    &r.heap,
                    &r.integers,
                    input
                ),
                Ok(want)
            );
        }
        assert_eq!(r.host.delay.load(Relaxed), 1);
        assert_eq!(r.budget.used(Resource::MemoryBytes), before);
        assert!(r.integers.id_at(3).is_none());
    }
}

/// Primitive-only paths cannot bypass guest coercion or turn failed lookups
/// into guest exceptions. A prior stop wins even over an invalid handle.
#[test]
fn primitive_entry_errors_are_terminal() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut r, [object, _]) = Realm::with_policy(&policy);
        let memory = r.budget.used(Resource::MemoryBytes);
        let missing = Value::String(StringId::new(u32::MAX));
        r.host.delay.store(1, Relaxed);
        for (input, cause) in [
            (object, Fault::Unsupported),
            (missing, Fault::InvalidState),
            (
                Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(1)),
                Fault::InvalidState,
            ),
        ] {
            assert_eq!(
                to_i128(&r.host, &mut r.budget, &r.heap, &r.integers, input).unwrap_err(),
                cause
            );
            assert_eq!(
                to_biguint64(&r.host, &mut r.budget, &r.heap, &r.integers, input).unwrap_err(),
                cause
            );
        }
        assert_eq!(
            finish(to_bigint(
                &r.host,
                &mut r.budget,
                &r.heap,
                &mut r.integers,
                object
            )),
            Err(Fault::Unsupported)
        );
        // Only the VM's Intl dispatcher can interpret these guest options.
        let frame = Call {
            receiver: Value::BigInt(BigIntId::ZERO),
            new_target: None,
            args: &[Value::Undefined, object],
        };
        assert_eq!(
            r.start(BigIntMethod::ToLocaleString, frame).unwrap_err(),
            Fault::Unsupported
        );

        r.host.cancelled.store(true, Relaxed);
        assert_eq!(
            to_i128(&r.host, &mut r.budget, &r.heap, &r.integers, missing),
            Err(Fault::Cancelled)
        );
        r.host.cancelled.store(false, Relaxed);
        assert_eq!(
            to_biguint64(
                &r.host,
                &mut r.budget,
                &r.heap,
                &r.integers,
                Value::Boolean(true)
            ),
            Err(Fault::Cancelled)
        );
        assert_eq!(r.budget.used(Resource::MemoryBytes), memory);
        assert_eq!(r.host.delay.load(Relaxed), 1);
        assert!(r.integers.id_at(1).is_none());
    }
}

/// Converting a radix or a width can run guest code, but must not
/// change which integer an already evaluated operand denotes.
#[test]
fn retained_integer() {
    let (mut realm, hooks) = Realm::with_hooks();
    let integer = realm.integer(Value::Number(255.0));
    let mut peer = BigInts::new();
    let other = finish(peer.intern_i128(&realm.host, &mut realm.budget, 16)).unwrap();
    assert!(matches!(integer,Value::BigInt(id) if id.index()==other.index()));
    assert_ne!(integer, Value::BigInt(other));
    let radix = realm
        .start(
            BigIntMethod::ToString,
            Call {
                receiver: integer,
                new_target: None,
                args: &hooks,
            },
        )
        .unwrap();
    let radix = realm.requested(radix, hooks[0]);
    let bits = realm
        .start(
            BigIntMethod::AsUintN,
            Call {
                receiver: Value::Undefined,
                new_target: None,
                args: &[hooks[0], integer],
            },
        )
        .unwrap();
    let bits = realm.requested(bits, hooks[0]);
    // Growth, including a replacement backing, must preserve the issuing table.
    realm.integer(Value::Number(37.0));
    for (next, value) in [(radix, 16.0), (bits, 8.0)] {
        let fuel = realm.budget.used(Resource::Fuel);
        let result = finish(jillclimb_bigint_builtin::resume(
            &realm.host,
            &mut realm.budget,
            &mut realm.heap,
            &mut peer,
            next,
            Ok(Value::Number(value)),
        ));
        assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
        assert_eq!(realm.budget.used(Resource::Fuel), fuel);
    }
    assert_eq!(
        complete(realm.resume(radix, Ok(Value::Number(16.0)))),
        BuiltinStep::Return(realm.text("ff"))
    );
    assert_eq!(
        complete(realm.resume(bits, Ok(Value::Number(8.0)))),
        BuiltinStep::Return(integer)
    );
}

/// Equal local IDs cannot authorize primitive conversion against another payer's storage.
#[test]
fn primitive_conversion_keeps_both_stores_with_their_payer() {
    let mut owner = Realm::new();
    let mut peer = Realm::new();
    let text = owner.text("12");
    assert_eq!(text, peer.text("37"));
    let integer = owner.integer(Value::Number(12.0));
    let other = peer.integer(Value::Number(37.0));
    assert!(matches!((integer,other),(Value::BigInt(a),Value::BigInt(b)) if a.index()==b.index()));
    assert_ne!(integer, other);

    let fuel = owner.budget.used(Resource::Fuel);
    let bytes = owner.budget.used(Resource::MemoryBytes);
    for (heap, integers, value) in [
        (&owner.heap, &mut peer.integers, other),
        (&peer.heap, &mut owner.integers, text),
    ] {
        assert_eq!(
            to_i128(&owner.host, &mut owner.budget, heap, integers, value),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            to_biguint64(&owner.host, &mut owner.budget, heap, integers, value),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            finish(to_bigint(
                &owner.host,
                &mut owner.budget,
                heap,
                integers,
                value
            )),
            Err(Fault::InvalidState)
        );
    }
    assert_eq!(owner.budget.used(Resource::Fuel), fuel);
    assert_eq!(owner.budget.used(Resource::MemoryBytes), bytes);
    for (r, integer, expected) in [(&mut owner, integer, 12), (&mut peer, other, 37)] {
        for value in [text, integer] {
            assert_eq!(
                to_i128(&r.host, &mut r.budget, &r.heap, &r.integers, value),
                Ok(Ok(expected))
            );
        }
    }
}

/// Even a canonical primitive can lose admission as its host lends the limbs.
#[test]
fn canonical_operand_stop() {
    for (method, shorten) in [
        (BigIntMethod::Constructor, false),
        (BigIntMethod::ValueOf, false),
        (BigIntMethod::ToString, true),
    ] {
        let mut r = Realm::new();
        r.host.shorten = shorten;
        let initial = r.integer(Value::Number(13.0));
        let live = r.budget.used(Resource::MemoryBytes);
        assert_eq!(r.integer(initial), initial);
        r.host.stop_on_read.store(true, Relaxed);
        let got = r.invoke(
            method,
            Call {
                receiver: initial,
                new_target: None,
                args: &[initial],
            },
        );
        assert!(matches!(got, Err(Fault::Cancelled)));
        r.host.cancelled.store(false, Relaxed);
        assert_eq!(r.budget.used(Resource::MemoryBytes), live);
        assert!(matches!(r.budget.check(&r.host), Err(Fault::Cancelled)));
    }
}

/// A cancelled lookup cannot provide bits for an external storage write.
#[test]
fn fixed_operand_stop() {
    for shorten in [false, true] {
        let mut r = Realm::new();
        r.host.shorten = shorten;
        let initial = r.integer(Value::Number(13.0));
        r.host.stop_on_read.store(true, Relaxed);
        assert_eq!(
            to_biguint64(&r.host, &mut r.budget, &r.heap, &r.integers, initial),
            Err(Fault::Cancelled)
        );
        // Repairing the loan cannot clear a stop observed through that loan.
        r.host.cancelled.store(false, Relaxed);
        assert_eq!(r.budget.check(&r.host), Err(Fault::Cancelled));
    }
}
