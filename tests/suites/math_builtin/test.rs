#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::pending;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, MathMethod, ObjectMethod, WellKnownSymbol};
use jillclimb_math_builtin::{Reply, Resume};
use jillclimb_policy::{Budget, Capability, Fault, Host, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

#[derive(Default)]
struct Services {
    cancel: AtomicBool,
    source: Sample,
}

#[derive(Default)]
struct Sample {
    bits: u64,
    suspend: bool,
    requests: AtomicUsize,
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
}

impl jillclimb_entropy::EntropyHost<TryReserveError> for Services {
    type Entropy = Sample;

    fn entropy(&self) -> &Self::Entropy {
        &self.source
    }
}

impl jillclimb_entropy::Entropy for Sample {
    type Error = TryReserveError;

    async fn random_bits(&self) -> Result<Option<u64>, Self::Error> {
        self.requests.fetch_add(1, Relaxed);
        if self.suspend {
            pending::<()>().await;
        }
        Ok(Some(self.bits))
    }
}

impl HeapHost for Services {
    type HeapSlots = <Local as HeapHost>::HeapSlots;
    type StringUnits = <Local as HeapHost>::StringUnits;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Local.heap_slots(count).await
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Local.string_units(count).await
    }
}

struct Conversion {
    host: Services,
    budget: OwnedBudget,
    heap: OwnedHeap<Services>,
    left: Value,
    right: Value,
    hook: ObjectId,
}

impl Conversion {
    fn new() -> Self {
        let host = Services::default();
        let mut budget = Budget::new(&Policy::permissive());
        let mut heap = Heap::new();
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        ready(heap.reserve(&host, &mut budget, roots + 16, 64)).unwrap();
        heap.initialize_roots(&host, &mut budget).unwrap();
        let symbol = heap
            .create_well_known(&host, &mut budget, WellKnownSymbol::ToPrimitive)
            .unwrap();
        let kind = ObjectKind::Builtin(Builtin::Object(ObjectMethod::ValueOf));
        let hook = heap.create_object(&host, &mut budget, kind, None).unwrap();
        let mut object = |descriptor: Descriptor| {
            let id = heap
                .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            assert!(
                heap.define(
                    &host,
                    &mut budget,
                    id,
                    PropertyKey::Symbol(symbol),
                    descriptor.into()
                )
                .unwrap()
            );
            Value::Object(id)
        };
        let left = object(Descriptor::data(Value::Object(hook)));
        let right = object(Descriptor {
            kind: Kind::Accessor {
                get: Some(hook),
                set: None,
            },
            ..Descriptor::data(Value::Null)
        });
        Self {
            host,
            budget,
            heap,
            left,
            right,
            hook,
        }
    }

    fn begin(
        &mut self,
        method: MathMethod,
        args: &[Value],
    ) -> CallStep<jillclimb_math_builtin::Resume> {
        ready(jillclimb_math_builtin::begin(
            &self.host,
            &mut self.budget,
            &mut self.heap,
            method,
            call(args),
        ))
        .unwrap()
    }

    fn resume(
        &mut self,
        step: CallStep<jillclimb_math_builtin::Resume>,
        args: &[Value],
        result: Result<Value, Value>,
    ) -> CallStep<jillclimb_math_builtin::Resume> {
        let CallStep::Call { resume, .. } = step else {
            panic!("expected callback, got {step:?}")
        };
        ready(jillclimb_math_builtin::resume(
            &self.host,
            &mut self.budget,
            &mut self.heap,
            match resume {
                Resume::Fixed(next) => Reply::Fixed(next),
                Resume::Many(next) => Reply::Many(next, args),
            },
            result,
        ))
        .unwrap()
    }

    fn expect(&self, step: CallStep<jillclimb_math_builtin::Resume>, object: Value, getter: bool) {
        let CallStep::Call {
            callee,
            receiver,
            args,
            ..
        } = step
        else {
            panic!("expected callback, got {step:?}")
        };
        assert_eq!(callee, self.hook);
        assert_eq!(receiver, object);
        if getter {
            assert!(args.as_ref().is_empty());
        } else {
            let [Value::String(hint)] = args.as_ref() else {
                panic!("missing hint")
            };
            assert_eq!(self.heap.string(*hint).unwrap(), b"number".map(u16::from));
        }
    }
}

/// Missing arguments convert from undefined. Extra arguments of scalar
/// methods are not coerced. Imul returns a signed 32-bit product.
#[test]
fn scalar_conversions() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 2, 4)).unwrap();
    let symbol = Value::Symbol(heap.create_symbol(&Local, &mut budget, None).unwrap());
    let text = Value::String(heap.intern_str(&Local, &mut budget, "-3.5").unwrap());
    let cases: &[(MathMethod, &[Value], f64)] = &[
        (MathMethod::Round, &[text, symbol], -3.0),
        (MathMethod::Floor, &[text], -4.0),
        (MathMethod::Abs, &[], f64::NAN),
        (MathMethod::Pow, &[Value::Boolean(true)], f64::NAN),
        (
            MathMethod::Atan2,
            &[Value::Boolean(true), Value::Null],
            std::f64::consts::FRAC_PI_2,
        ),
        (MathMethod::Clz32, &[], 32.0),
        (
            MathMethod::Imul,
            &[Value::Number(4_294_967_295.0), Value::Number(2.0), symbol],
            -2.0,
        ),
        (
            MathMethod::F16round,
            &[Value::Number(65_520.0)],
            f64::INFINITY,
        ),
        (
            MathMethod::Fround,
            &[Value::Number(16_777_217.0)],
            16_777_216.0,
        ),
        (MathMethod::Acosh, &[Value::Number(-f64::MAX)], f64::NAN),
    ];
    for &(method, args, expected) in cases {
        let step = ready(jillclimb_math_builtin::call(
            &Local,
            &mut budget,
            &mut heap,
            method,
            call(args),
        ))
        .unwrap();
        check(step, expected);
    }
}

/// Signed zero ordering and empty variadic identities are independent
/// of argument order. Conversion errors after NaN or infinity still throw.
#[test]
fn variadic_conversions() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let symbol = Value::Symbol(heap.create_symbol(&Local, &mut budget, None).unwrap());
    for (method, empty, zero, sentinel) in [
        (MathMethod::Max, f64::NEG_INFINITY, 0.0, f64::NAN),
        (MathMethod::Min, f64::INFINITY, -0.0, f64::NAN),
        (MathMethod::Hypot, 0.0, 0.0, f64::INFINITY),
    ] {
        let mut run = |args: &[Value]| {
            ready(jillclimb_math_builtin::call(
                &Local,
                &mut budget,
                &mut heap,
                method,
                call(args),
            ))
            .unwrap()
        };
        check(run(&[]), empty);
        for first in [0.0, -0.0] {
            check(run(&[Value::Number(first), Value::Number(-first)]), zero);
        }
        assert_eq!(
            run(&[Value::Number(sentinel), symbol]),
            BuiltinStep::Error(ErrorKind::Type)
        );
    }
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(3));
    let mut limited = Budget::new(&policy);
    let mut heap = Heap::new();
    let args = [Value::Number(f64::NAN); 3];
    let outcome = ready(jillclimb_math_builtin::call(
        &Local,
        &mut limited,
        &mut heap,
        MathMethod::Max,
        call(&args),
    ));
    assert!(matches!(outcome, Err(Fault::Exhausted(Resource::Fuel))));
}

/// Math.random requires an explicit host capability. The entire u64
/// input domain maps to finite nonnegative Numbers strictly below one.
#[test]
fn random_capability() {
    let mut budget = Budget::new(&Policy::permissive());
    let denied = ready(jillclimb_entropy::random(&Local, &mut budget));
    assert!(matches!(
        denied,
        Err(Fault::MissingCapability(Capability::Random))
    ));
    for (bits, expected) in [
        (0, 0.0),
        (2047, 0.0),
        (2048, f64::EPSILON * 0.5),
        (1 << 63, 0.5),
        (u64::MAX, 1.0_f64.next_down()),
    ] {
        let mut host = Services::default();
        host.source.bits = bits;
        let result = ready(jillclimb_entropy::random(&host, &mut budget));
        assert_eq!(result.unwrap().to_bits(), expected.to_bits());
        assert_eq!(host.source.requests.load(Relaxed), 1);
    }
}

/// Dropping a pending random request permits retry. Cancellation stops the retry.
#[test]
fn random_reservations() {
    let mut host = Services::default();
    host.source.suspend = true;
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let refused = ready(jillclimb_entropy::random(&host, &mut Budget::new(&policy)));
    assert!(matches!(refused, Err(Fault::Exhausted(Resource::Fuel))));
    assert_eq!(host.source.requests.load(Relaxed), 0);

    let mut budget = Budget::new(&Policy::permissive());
    for cancel in [false, true] {
        {
            let mut task = pin!(jillclimb_entropy::random(&host, &mut budget));
            let mut context = Context::from_waker(Waker::noop());
            assert!(task.as_mut().poll(&mut context).is_pending());
            if cancel {
                host.cancel.store(true, Relaxed);
                assert!(matches!(
                    task.as_mut().poll(&mut context),
                    Poll::Ready(Err(Fault::Cancelled))
                ));
            }
        }
    }
    assert_eq!(budget.used(Resource::Fuel), 2);
}

/// Convert from left to right, preserving the first result through a
/// second object's getter and method even when the callback frame changes.
#[test]
fn object_operands() {
    let mut c = Conversion::new();
    let args = [c.left, c.right, c.left];
    let step = c.begin(MathMethod::Pow, &args);
    c.expect(step, c.left, false);
    let step = c.resume(step, &[c.left, Value::Number(7.0)], Ok(Value::Number(2.0)));
    c.expect(step, c.right, true);
    let step = c.resume(step, &args, Ok(Value::Object(c.hook)));
    c.expect(step, c.right, false);
    let three = c.heap.intern_str(&c.host, &mut c.budget, "3").unwrap();
    let CallStep::Complete(step) = c.resume(step, &args, Ok(Value::String(three))) else {
        panic!()
    };
    check(step, 8.0);
}

/// Even after a decisive Number, later getters run. A getter throw ends
/// conversion without touching the final argument or losing its identity.
#[test]
fn late_variadic_throw() {
    let mut c = Conversion::new();
    for (method, sentinel) in [
        (MathMethod::Min, f64::NAN),
        (MathMethod::Max, f64::NAN),
        (MathMethod::Hypot, f64::INFINITY),
    ] {
        let args = [c.left, c.right, c.left];
        let step = c.begin(method, &args);
        c.expect(step, c.left, false);
        let step = c.resume(step, &args, Ok(Value::Number(sentinel)));
        c.expect(step, c.right, true);
        let CallStep::Complete(step) = c.resume(step, &args, Err(c.left)) else {
            panic!()
        };
        assert_eq!(step, BuiltinStep::Throw(c.left));
    }
    let args = [Value::Number(3.0), c.left, Value::Number(12.0)];
    let step = c.begin(MathMethod::Hypot, &args);
    let CallStep::Complete(step) = c.resume(step, &args, Ok(Value::Number(4.0))) else {
        panic!()
    };
    check(step, 13.0);
}

/// A shorter frame cannot suppress the later getter, even after NaN.
#[test]
fn variadic_reply_needs_the_original_length() {
    let mut c = Conversion::new();
    let args = [c.left, c.right];
    let step = c.begin(MathMethod::Min, &args);
    let CallStep::Call {
        resume: Resume::Many(next),
        ..
    } = step
    else {
        panic!()
    };
    let fuel = c.budget.used(Resource::Fuel);
    let result = Ok(Value::Number(f64::NAN));
    let truncated = ready(jillclimb_math_builtin::resume(
        &c.host,
        &mut c.budget,
        &mut c.heap,
        Reply::Many(next, &[c.left]),
        result,
    ));
    assert!(matches!(truncated, Err(Fault::InvalidState)));
    assert_eq!(c.budget.used(Resource::Fuel), fuel);
    let step = c.resume(step, &args, result);
    c.expect(step, c.right, true);
}

/// Colliding object ids do not permit foreign Math replies or fuel debits.
#[test]
fn fixed_reply_stays_on_the_funded_heap() {
    let mut c = Conversion::new();
    let mut foreign = Conversion::new();
    assert_eq!(c.right, foreign.right);
    let step = c.begin(MathMethod::Imul, &[c.left, c.right]);
    let CallStep::Call {
        resume: Resume::Fixed(next),
        ..
    } = step
    else {
        panic!()
    };
    let fuel = foreign.budget.used(Resource::Fuel);
    let result = Ok(Value::Number(3.0));
    let moved = ready(jillclimb_math_builtin::resume(
        &foreign.host,
        &mut foreign.budget,
        &mut foreign.heap,
        Reply::Fixed(next),
        result,
    ));
    assert!(matches!(moved, Err(Fault::InvalidState)));
    let unpaid = ready(jillclimb_math_builtin::resume(
        &c.host,
        &mut foreign.budget,
        &mut c.heap,
        Reply::Fixed(next),
        result,
    ));
    assert!(matches!(unpaid, Err(Fault::InvalidState)));
    let unpaid = ready(jillclimb_math_builtin::begin(
        &c.host,
        &mut foreign.budget,
        &mut c.heap,
        MathMethod::Abs,
        call(&[c.left]),
    ));
    assert!(matches!(unpaid, Err(Fault::InvalidState)));
    assert_eq!(foreign.budget.used(Resource::Fuel), fuel);
    let step = c.resume(step, &[], result);
    c.expect(step, c.right, true);
}

/// Resuming an object hook under unlimited quotas still checks cancellation
/// before handling its guest completion.
#[test]
fn cancelled_conversion() {
    let mut c = Conversion::new();
    let args = [c.left];
    let CallStep::Call {
        resume: Resume::Fixed(next),
        ..
    } = c.begin(MathMethod::Abs, &args)
    else {
        panic!()
    };
    c.host.cancel.store(true, Relaxed);
    let result = ready(jillclimb_math_builtin::resume(
        &c.host,
        &mut c.budget,
        &mut c.heap,
        Reply::Fixed(next),
        Err(c.left),
    ));
    assert!(matches!(result, Err(Fault::Cancelled)));
}

fn call(args: &[Value]) -> Call<'_> {
    Call {
        receiver: Value::Undefined,
        new_target: None,
        args,
    }
}

fn check(step: BuiltinStep, expected: f64) {
    let BuiltinStep::Return(Value::Number(actual)) = step else {
        panic!("expected {expected:?}, got {step:?}");
    };
    assert_eq!(actual.to_bits(), expected.to_bits());
}
