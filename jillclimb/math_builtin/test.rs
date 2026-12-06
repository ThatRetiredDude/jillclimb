#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::collections::TryReserveError;
use std::future::pending;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost};
use heap_test_host::{Local, ready};
use intrinsic::MathMethod;
use policy::{Budget, Capability, Fault, Host, Limit, Policy, Resource};
use value::Value;

#[derive(Default)]
struct Entropy {
    bits: u64,
    suspend: bool,
    cancel: Cell<bool>,
    requests: Cell<usize>,
}

impl Host for Entropy {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancel.get()
    }

    async fn random_bits(&self) -> Result<Option<u64>, Self::Error> {
        self.requests.set(self.requests.get() + 1);
        if self.suspend {
            pending::<()>().await;
        }
        Ok(Some(self.bits))
    }
}

impl HeapHost for Entropy {
    type HeapSlots = <Local as HeapHost>::HeapSlots;
    type StringUnits = <Local as HeapHost>::StringUnits;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Local.heap_slots(count).await
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Local.string_units(count).await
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
        let step = ready(math_builtin::call(
            &Local,
            &mut budget,
            &heap,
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
            ready(math_builtin::call(
                &Local,
                &mut budget,
                &heap,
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
    let args = [Value::Number(f64::NAN); 3];
    let outcome = ready(math_builtin::call(
        &Local,
        &mut limited,
        &heap,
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
    let denied = ready(math_builtin::call(
        &Local,
        &mut budget,
        &Heap::new(),
        MathMethod::Random,
        call(&[]),
    ));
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
        let host = Entropy {
            bits,
            ..Entropy::default()
        };
        let result = ready(math_builtin::call(
            &host,
            &mut budget,
            &Heap::new(),
            MathMethod::Random,
            call(&[]),
        ));
        check(result.unwrap(), expected);
        assert_eq!(host.requests.get(), 1);
        assert_eq!(budget.used(Resource::HostOperations), 0);
    }
}

/// Refusal to start a request, dropping its suspended future, and
/// cancellation under unlimited policy all leave no outstanding work.
#[test]
fn random_reservations() {
    let host = Entropy {
        suspend: true,
        ..Entropy::default()
    };
    let heap = Heap::new();
    let mut policy = Policy::permissive();
    policy.set(Resource::HostOperations, Limit::Finite(0));
    let refused = ready(math_builtin::call(
        &host,
        &mut Budget::new(&policy),
        &heap,
        MathMethod::Random,
        call(&[]),
    ));
    assert!(matches!(
        refused,
        Err(Fault::Exhausted(Resource::HostOperations))
    ));
    assert_eq!(host.requests.get(), 0);

    let mut budget = Budget::new(&Policy::permissive());
    for cancel in [false, true] {
        {
            let mut task = pin!(math_builtin::call(
                &host,
                &mut budget,
                &heap,
                MathMethod::Random,
                call(&[])
            ));
            let mut context = Context::from_waker(Waker::noop());
            assert!(task.as_mut().poll(&mut context).is_pending());
            if cancel {
                host.cancel.set(true);
                assert!(matches!(
                    task.as_mut().poll(&mut context),
                    Poll::Ready(Err(Fault::Cancelled))
                ));
            }
        }
        assert_eq!(budget.used(Resource::HostOperations), 0);
    }
    assert_eq!(budget.used(Resource::Fuel), 2);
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
