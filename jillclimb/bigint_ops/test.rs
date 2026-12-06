#![forbid(unsafe_code)]
#![cfg(test)]

use std::cmp::Ordering;
use std::fmt;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use bigint_ops::{
    Operand, binary, compare, constant, from_number, from_string, to_number, truncate, unary,
};
use bigint_store::{BigIntHost, BigInts};
use bytecode::{BinaryOp, UnaryOp};
use call::{BuiltinStep, ErrorKind};
use policy::{Budget, Fault, Host, Policy, Resource};
use value::{BigIntId, Value};

struct Runtime;

impl Host for Runtime {
    type Error = fmt::Error;
    fn cancelled(&self) -> bool {
        false
    }
}

impl BigIntHost for Runtime {
    type BigIntBuffer = Vec<u32>;
    async fn bigint_buffer(&self, count: usize) -> Result<Vec<u32>, fmt::Error> {
        // Refuse unexpected large requests in the representation-boundary tests.
        if count > 1024 {
            return Err(fmt::Error);
        }
        let mut v = Vec::new();
        v.try_reserve_exact(count).map_err(|_| fmt::Error)?;
        v.resize(count, u32::MAX);
        Ok(v)
    }
}

fn finish<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    value
}

fn returned(step: BuiltinStep) -> BigIntId {
    let BuiltinStep::Return(Value::BigInt(id)) = step else {
        panic!("unexpected result {step:?}");
    };
    id
}

/// A bytecode constant can be loaded, updated, operated on and narrowed in one
/// realm. Repeated results have canonical IDs, including zero.
#[test]
fn dispatch() {
    let mut meter = Budget::new(&Policy::default());
    let mut store = BigInts::new();
    let value = finish(constant(
        &Runtime,
        &mut meter,
        &mut store,
        [255].into_iter(),
    ))
    .unwrap();
    let minus_one = finish(truncate(&Runtime, &mut meter, &mut store, value, 8, true)).unwrap();
    let zero = BigIntId::new(0);
    for (op, input, expected) in [
        (UnaryOp::BitNot, minus_one, zero),
        (UnaryOp::ToNumeric, value, value),
        (UnaryOp::Increment, minus_one, zero),
        (UnaryOp::Decrement, zero, minus_one),
    ] {
        assert_eq!(
            returned(finish(unary(&Runtime, &mut meter, &mut store, op, input)).unwrap()),
            expected
        );
    }
    assert_eq!(
        finish(truncate(
            &Runtime, &mut meter, &mut store, minus_one, 8, false
        ))
        .unwrap(),
        value
    );
    for (op, x, y, expected) in [
        (BinaryOp::Subtract, value, value, zero),
        (BinaryOp::BitAnd, value, minus_one, value),
        (BinaryOp::BitOr, value, minus_one, minus_one),
        (BinaryOp::Remainder, value, minus_one, zero),
    ] {
        assert_eq!(
            returned(finish(binary(&Runtime, &mut meter, &mut store, op, x, y)).unwrap()),
            expected
        );
    }
}

/// Division by zero and unary plus are guest errors. Invalid IDs are
/// terminal and can never masquerade as guest exceptions.
#[test]
fn failures() {
    let mut meter = Budget::new(&Policy::default());
    let mut store = BigInts::new();
    let zero = BigIntId::new(0);
    for (op, kind) in [
        (BinaryOp::Divide, ErrorKind::Range),
        (BinaryOp::UnsignedRightShift, ErrorKind::Type),
    ] {
        assert_eq!(
            finish(binary(&Runtime, &mut meter, &mut store, op, zero, zero)),
            Ok(BuiltinStep::Error(kind))
        );
    }
    assert_eq!(
        finish(unary(&Runtime, &mut meter, &mut store, UnaryOp::Plus, zero)),
        Ok(BuiltinStep::Error(ErrorKind::Type))
    );
    assert_eq!(
        finish(unary(
            &Runtime,
            &mut meter,
            &mut store,
            UnaryOp::Plus,
            BigIntId::new(1)
        )),
        Err(Fault::InvalidState)
    );
    assert_eq!(meter.used(Resource::MemoryBytes), 0);
}

/// Mixed comparisons use the mathematical value, including a rounded Number
/// tie. Ill-formed strings are unordered and never survive in the realm.
#[test]
fn conversions() {
    let mut meter = Budget::new(&Policy::default());
    let mut store = BigInts::new();
    let a = finish(constant(
        &Runtime,
        &mut meter,
        &mut store,
        [1, 1 << 21].into_iter(),
    ))
    .unwrap();
    let rounded = 9_007_199_254_740_992.0;
    let b = finish(from_number(&Runtime, &mut meter, &mut store, rounded))
        .unwrap()
        .unwrap();
    assert_eq!(
        to_number(&Runtime, &mut meter, &store, a)
            .unwrap()
            .to_bits(),
        rounded.to_bits()
    );
    let memory = meter.used(Resource::MemoryBytes);
    let text: Vec<_> = "9007199254740993".encode_utf16().collect();
    for (right, expected) in [
        (Operand::BigInt(b), Some(Ordering::Greater)),
        (Operand::Number(rounded), Some(Ordering::Greater)),
        (Operand::Number(f64::INFINITY), Some(Ordering::Less)),
        (Operand::Number(f64::NAN), None),
        (Operand::String(&text), Some(Ordering::Equal)),
        (Operand::String(&[0xd800]), None),
        (Operand::String(&[]), Some(Ordering::Greater)),
    ] {
        assert_eq!(
            finish(compare(&Runtime, &mut meter, &store, a, right)),
            Ok(expected)
        );
    }
    assert_eq!(
        finish(from_string(&Runtime, &mut meter, &mut store, &text)),
        Ok(Some(a))
    );
    assert_eq!(
        finish(from_string(&Runtime, &mut meter, &mut store, &[0xd800])),
        Ok(None)
    );
    assert_eq!(
        finish(from_number(&Runtime, &mut meter, &mut store, 1.5)),
        Ok(None)
    );
    assert_eq!(meter.used(Resource::MemoryBytes), memory);
}

/// The representable result determines storage needs even under the
/// permissive preset. Huge sign extension is rejected before allocation.
#[test]
fn maximum_width() {
    let mut meter = Budget::new(&Policy::permissive());
    let mut store = BigInts::new();
    let minus = finish(from_number(&Runtime, &mut meter, &mut store, -1.0))
        .unwrap()
        .unwrap();
    let plus = finish(from_number(&Runtime, &mut meter, &mut store, 1.0))
        .unwrap()
        .unwrap();
    assert_eq!(
        finish(truncate(
            &Runtime,
            &mut meter,
            &mut store,
            minus,
            usize::MAX,
            false
        )),
        Err(Fault::Overflow)
    );
    assert_eq!(
        finish(truncate(
            &Runtime,
            &mut meter,
            &mut store,
            minus,
            usize::MAX,
            true
        )),
        Ok(minus)
    );
    assert_eq!(
        finish(truncate(
            &Runtime,
            &mut meter,
            &mut store,
            plus,
            usize::MAX,
            false
        )),
        Ok(plus)
    );
}

/// Even internal bytecode loads cannot install a padded magnitude as
/// a second identity for zero or another canonical value.
#[test]
fn constant_canonicality() {
    let mut budget = Budget::new(&Policy::default());
    let mut table = BigInts::new();
    assert_eq!(
        finish(constant(&Runtime, &mut budget, &mut table, [].into_iter())),
        Ok(BigIntId::new(0))
    );
    assert_eq!(
        finish(constant(
            &Runtime,
            &mut budget,
            &mut table,
            [1, 0].into_iter()
        )),
        Err(Fault::InvalidState)
    );
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert!(!table.contains(BigIntId::new(1)));
}

/// Borrowed input never enters the table. Unsigned extension and shifts
/// that cannot fit beside existing values fail before allocating scratch.
#[test]
fn borrowed_width_and_representation() {
    let mut budget = Budget::new(&Policy::permissive());
    let mut store = BigInts::new();
    let input = bigint::BigInt::new(false, &[0x1ff]).unwrap();
    let id = finish(truncate(&Runtime, &mut budget, &mut store, input, 8, true)).unwrap();
    assert_eq!(id.index(), 1);
    assert_eq!(store.bits64(id).unwrap(), u64::MAX);
    assert_eq!(budget.used(Resource::MemoryBytes), 8);
    assert_eq!(
        finish(truncate(
            &Runtime,
            &mut budget,
            &mut store,
            id,
            0x7fff_ffff * 32,
            false
        )),
        Err(Fault::Overflow)
    );
    let count = finish(store.intern64(&Runtime, &mut budget, 0x7fff_fffe * 32, false)).unwrap();
    assert_eq!(
        finish(binary(
            &Runtime,
            &mut budget,
            &mut store,
            BinaryOp::LeftShift,
            id,
            count
        )),
        Err(Fault::Overflow)
    );
    let step = finish(binary(
        &Runtime,
        &mut budget,
        &mut store,
        BinaryOp::RightShift,
        id,
        count,
    ))
    .unwrap();
    assert_eq!(returned(step), id);
}

/// Narrowing string input stores only the final integer. Even malformed
/// strings must be parsed when the requested width is zero.
#[test]
fn temporary_string() {
    let mut budget = Budget::new(&Policy::default());
    let mut store = BigInts::new();
    assert_eq!(
        finish(bigint_ops::truncate_string(
            &Runtime,
            &mut budget,
            &mut store,
            &[0xd800],
            0,
            true
        )),
        Ok(None)
    );
    let id = finish(bigint_ops::truncate_string(
        &Runtime,
        &mut budget,
        &mut store,
        &[53, 49, 49],
        8,
        true,
    ))
    .unwrap()
    .unwrap();
    assert_eq!(id.index(), 1);
    assert_eq!(store.bits64(id).unwrap(), u64::MAX);
    assert_eq!(budget.used(Resource::MemoryBytes), 8);
}

/// Exponentiation distinguishes a guest range error from an impossible
/// representation and from uncatchable fuel exhaustion during squaring.
#[test]
fn powers() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, policy::Limit::Finite(128));
    let mut budget = Budget::new(&policy);
    let mut store = BigInts::new();
    let minus = finish(store.intern64(&Runtime, &mut budget, u64::MAX, true)).unwrap();
    let base = finish(store.intern64(&Runtime, &mut budget, 2, false)).unwrap();
    let huge = finish(store.intern64(&Runtime, &mut budget, 1 << 40, false)).unwrap();
    let exponent = finish(store.intern64(&Runtime, &mut budget, 1024, false)).unwrap();
    let result = finish(binary(
        &Runtime,
        &mut budget,
        &mut store,
        BinaryOp::Exponentiate,
        base,
        base,
    ))
    .unwrap();
    assert_eq!(store.bits64(returned(result)).unwrap(), 4);
    let memory = budget.used(Resource::MemoryBytes);
    assert_eq!(
        finish(binary(
            &Runtime,
            &mut budget,
            &mut store,
            BinaryOp::Exponentiate,
            base,
            minus
        )),
        Ok(BuiltinStep::Error(ErrorKind::Range))
    );
    assert_eq!(
        finish(binary(
            &Runtime,
            &mut budget,
            &mut store,
            BinaryOp::Exponentiate,
            base,
            huge
        )),
        Err(Fault::Overflow)
    );
    assert_eq!(
        finish(binary(
            &Runtime,
            &mut budget,
            &mut store,
            BinaryOp::Exponentiate,
            base,
            exponent
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    );
    assert_eq!(budget.used(Resource::MemoryBytes), memory);
    assert_eq!(budget.used(Resource::HostOperations), 0);
}

/// Rejection during dependent publication releases both string-conversion
/// scratch storage and the provisional integer. The same input can be retried.
#[test]
fn staged_string_conversion() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut store = BigInts::new();
        let units = b"18446744073709551616".map(u16::from);
        let reject = |_: &mut Budget, _: BigIntId| Err::<(), _>(Fault::Capacity);
        assert_eq!(
            finish(bigint_ops::from_string_with(
                &Runtime,
                &mut budget,
                &mut store,
                &units,
                reject
            )),
            Err(Fault::Capacity)
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert!(!store.contains(BigIntId::new(1)));
        let result = finish(from_string(&Runtime, &mut budget, &mut store, &units))
            .unwrap()
            .unwrap();
        let before = budget.used(Resource::MemoryBytes);
        assert_eq!(
            finish(bigint_ops::from_string_with(
                &Runtime,
                &mut budget,
                &mut store,
                &units,
                reject
            )),
            Err(Fault::Capacity)
        );
        assert_eq!(budget.used(Resource::MemoryBytes), before);
        assert_eq!(store.get(result).unwrap().limbs(), [0, 0, 1]);
        assert_eq!(
            finish(bigint_ops::from_string_with(
                &Runtime,
                &mut budget,
                &mut store,
                &[0xd800],
                reject
            )),
            Ok(None)
        );
        assert_eq!(budget.used(Resource::MemoryBytes), before);
    }
}
