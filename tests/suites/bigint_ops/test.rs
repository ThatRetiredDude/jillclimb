#![forbid(unsafe_code)]
#![cfg(test)]

use std::cmp::Ordering;
use std::fmt;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use jillclimb_bigint_ops::{
    Operand, binary, compare, constant, from_number, from_string, to_number, truncate,
    truncate_string, truncate_value, unary,
};
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_bytecode::{NumericOp, UnaryOp};
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_value::{BigIntId, Value};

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

struct Narrow<const WORDS: usize>;

impl<const WORDS: usize> Host for Narrow<WORDS> {
    type Error = fmt::Error;
    fn cancelled(&self) -> bool {
        false
    }
}

impl<const WORDS: usize> BigIntHost for Narrow<WORDS> {
    const MAX_RESULT_LIMBS: usize = WORDS;
    type BigIntBuffer = Vec<u32>;
    async fn bigint_buffer(&self, count: usize) -> Result<Vec<u32>, fmt::Error> {
        Runtime.bigint_buffer(count).await
    }
}

/// Park once before granting a single unit. No grants can mask a later
/// operation that runs ahead of its credit or repeats completed work.
struct OneUnit;

impl Host for OneUnit {
    type Error = fmt::Error;
    fn cancelled(&self) -> bool {
        false
    }

    async fn refill(
        &self,
        request: jillclimb_policy::Request,
    ) -> Result<std::num::NonZeroUsize, jillclimb_policy::PumpError> {
        assert_eq!(request.resource(), Resource::Fuel);
        let mut ready = false;
        std::future::poll_fn(|cx| {
            if ready {
                Poll::Ready(Ok(std::num::NonZeroUsize::MIN))
            } else {
                ready = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        })
        .await
    }
}

impl BigIntHost for OneUnit {
    type BigIntBuffer = Vec<u32>;

    async fn bigint_buffer(&self, count: usize) -> Result<Vec<u32>, fmt::Error> {
        Runtime.bigint_buffer(count).await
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
        &[255].map(u32::to_le_bytes),
    ))
    .unwrap();
    let minus_one = finish(truncate(&Runtime, &mut meter, &mut store, value, 8, true))
        .unwrap()
        .unwrap();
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
        .unwrap()
        .unwrap(),
        value
    );
    for (op, x, y, expected) in [
        (NumericOp::Subtract, value, value, zero),
        (NumericOp::BitAnd, value, minus_one, value),
        (NumericOp::BitOr, value, minus_one, minus_one),
        (NumericOp::Remainder, value, minus_one, zero),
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
        (NumericOp::Divide, ErrorKind::Range),
        (NumericOp::UnsignedRightShift, ErrorKind::Type),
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
        &[1, 1 << 21].map(u32::to_le_bytes),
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
        Ok(Err(ErrorKind::Range))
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
        Ok(Ok(minus))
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
        Ok(Ok(plus))
    );
}

/// Even internal bytecode loads cannot install a padded magnitude as
/// a second identity for zero or another canonical value.
#[test]
fn constant_canonicality() {
    let mut budget = Budget::new(&Policy::default());
    let mut table = BigInts::new();
    assert_eq!(
        finish(constant(&Runtime, &mut budget, &mut table, &[])),
        Ok(BigIntId::new(0))
    );
    assert_eq!(
        finish(constant(
            &Runtime,
            &mut budget,
            &mut table,
            &[1, 0].map(u32::to_le_bytes)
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
    let input = jillclimb_bigint::BigInt::new(false, &[0x1ff]).unwrap();
    let id = finish(truncate_value(
        &Runtime,
        &mut budget,
        &mut store,
        input,
        8,
        true,
    ))
    .unwrap()
    .unwrap();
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
            NumericOp::LeftShift,
            id,
            count
        )),
        Err(Fault::Overflow)
    );
    let step = finish(binary(
        &Runtime,
        &mut budget,
        &mut store,
        NumericOp::RightShift,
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
        finish(jillclimb_bigint_ops::truncate_string(
            &Runtime,
            &mut budget,
            &mut store,
            &[0xd800],
            0,
            true
        )),
        Ok(Err(ErrorKind::Syntax))
    );
    let id = finish(jillclimb_bigint_ops::truncate_string(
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

/// A narrow result can use larger scratch. Only the exact result width
/// decides whether arithmetic succeeds, including a zero-width host.
#[test]
fn result_width() {
    let mut budget = Budget::new(&Policy::permissive());
    let mut store = BigInts::new();
    let host = Narrow::<1>;
    let max = finish(store.intern64(&host, &mut budget, u64::from(u32::MAX), false)).unwrap();
    let zero = BigIntId::new(0);
    let before = budget.used(Resource::MemoryBytes);
    let add = finish(binary(
        &host,
        &mut budget,
        &mut store,
        NumericOp::Add,
        max,
        zero,
    ))
    .unwrap();
    assert_eq!(returned(add), max);
    assert_eq!(
        finish(unary(
            &host,
            &mut budget,
            &mut store,
            UnaryOp::Increment,
            max
        )),
        Ok(BuiltinStep::Error(ErrorKind::Range))
    );
    assert_eq!(budget.used(Resource::MemoryBytes), before);
    let mut empty = BigInts::new();
    let host = Narrow::<0>;
    let step = finish(unary(&host, &mut budget, &mut empty, UnaryOp::Minus, zero)).unwrap();
    assert_eq!(returned(step), zero);
    assert_eq!(
        finish(unary(
            &host,
            &mut budget,
            &mut empty,
            UnaryOp::Increment,
            zero
        )),
        Ok(BuiltinStep::Error(ErrorKind::Range))
    );
    assert!(!empty.contains(BigIntId::new(1)));
}

/// Negative exponents and oversized powers throw before publication.
/// Fuel exhaustion remains a terminal fault for the standalone operation.
#[test]
fn powers() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, jillclimb_policy::Limit::Finite(128));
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
        NumericOp::Exponentiate,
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
            NumericOp::Exponentiate,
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
            NumericOp::Exponentiate,
            base,
            huge
        )),
        Ok(BuiltinStep::Error(ErrorKind::Range))
    );
    assert_eq!(
        finish(binary(
            &Runtime,
            &mut budget,
            &mut store,
            NumericOp::Exponentiate,
            base,
            exponent
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    );
    assert_eq!(budget.used(Resource::MemoryBytes), memory);
}

/// Rejection during dependent publication releases both string-conversion
/// scratch storage and the provisional integer. The same input can be retried.
#[test]
fn staged_string_conversion() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut store = BigInts::new();
        let units = b"18446744073709551616".map(u16::from);
        let reject =
            |_: jillclimb_bigint_store::Prepared<'_, Runtime>| Err::<(), _>(Fault::Capacity);
        assert_eq!(
            finish(jillclimb_bigint_ops::from_string_with(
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
            finish(jillclimb_bigint_ops::from_string_with(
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
            finish(jillclimb_bigint_ops::from_string_with(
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

/// A refused allocation or noncanonical magnitude cannot consume an identity.
#[test]
fn rejected_constants_preserve_the_integer_table() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut store = BigInts::default();
        let first = finish(store.intern64(&Runtime, &mut budget, 9, false)).unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        assert_eq!(store.check_size(usize::MAX), Err(Fault::Overflow));
        for (input, error) in [
            (&[[0; 4]][..], Fault::InvalidState),
            (&[[1; 4]; 1025][..], Fault::Host(fmt::Error)),
        ] {
            assert_eq!(
                finish(constant(&Runtime, &mut budget, &mut store, input)),
                Err(error)
            );
            assert_eq!(store.bits64(first).unwrap(), 9);
            assert!(!store.contains(BigIntId::new(2)));
            assert_eq!(budget.used(Resource::MemoryBytes), memory);
        }
        let second = finish(constant(
            &Runtime,
            &mut budget,
            &mut store,
            &[1, 2].map(u32::to_le_bytes),
        ))
        .unwrap();
        assert_eq!(second.index(), 2);
        assert_eq!(store.get(second).unwrap().limbs(), [1, 2]);
    }
}

/// Every string conversion must pay for the whole limb buffer before
/// calling the host, even when the first digit is invalid.
#[test]
fn string_scratch_requires_fuel_before_allocation() {
    // The last unit requires a 1025th limb, which Runtime refuses.
    let text = vec![u16::from(b'z'); 8 * 1024 + 1];
    let mut store = BigInts::new();
    for fuel in [0, 1024, 1025, usize::MAX] {
        let mut policy = Policy::default();
        policy.set(Resource::Fuel, jillclimb_policy::Limit::Finite(fuel));
        let expected = if fuel < 1025 {
            Fault::Exhausted(Resource::Fuel)
        } else {
            Fault::Host(fmt::Error)
        };
        let mut budget = Budget::new(&policy);
        let rhs = Operand::String(&text);
        let result = finish(compare(
            &Runtime,
            &mut budget,
            &store,
            BigIntId::new(0),
            rhs,
        ));
        assert_eq!(result.unwrap_err(), expected);
        assert_eq!(
            budget.used(Resource::Fuel),
            if fuel < 1025 { 0 } else { 1025 }
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);

        let mut budget = Budget::new(&policy);
        let result = finish(from_string(&Runtime, &mut budget, &mut store, &text));
        assert_eq!(result.unwrap_err(), expected);

        let mut budget = Budget::new(&policy);
        let result = finish(truncate_string(
            &Runtime,
            &mut budget,
            &mut store,
            &text,
            8,
            false,
        ));
        assert_eq!(result.unwrap_err(), expected);
    }
}

/// A string with an invalid last digit is unordered only if parsing reaches
/// it. Running out of fuel while scanning must release scratch and stay terminal.
#[test]
fn interrupted_comparison_is_not_unordered() {
    let text = b"18446744073709551616!".map(u16::from);
    let zero = BigIntId::new(0);
    let store = BigInts::new();
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut full = Budget::new(&policy);
        let compare_text = |budget: &mut Budget| {
            finish(compare(
                &Runtime,
                budget,
                &store,
                zero,
                Operand::String(&text),
            ))
        };
        assert_eq!(compare_text(&mut full), Ok(None));
        let required = full.used(Resource::Fuel);
        for fuel in [0, required - 1, required] {
            policy.set(Resource::Fuel, jillclimb_policy::Limit::Finite(fuel));
            let mut budget = Budget::new(&policy);
            let result = compare_text(&mut budget);
            if fuel == required {
                assert_eq!(result, Ok(None));
            } else {
                assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
                assert_eq!(
                    budget.check(&Runtime),
                    Err(Fault::Exhausted(Resource::Fuel))
                );
            }
            assert_eq!(budget.used(Resource::Fuel), fuel);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            assert!(!store.contains(BigIntId::new(1)));
        }
    }
}

/// A nonzero high word makes the integer truthy. An oversized count
/// saturates a right shift and rejects an impossible left shift or power.
#[test]
fn high_words_control_truthiness_and_shift_bounds() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut store = BigInts::new();
        let zero = BigIntId::new(0);
        let high = finish(constant(
            &Runtime,
            &mut budget,
            &mut store,
            &[0, 0, 1].map(u32::to_le_bytes),
        ))
        .unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        for (op, input, expected) in [
            (UnaryOp::Not, zero, Value::Boolean(true)),
            (UnaryOp::Not, high, Value::Boolean(false)),
            (UnaryOp::Void, high, Value::Undefined),
        ] {
            assert_eq!(
                finish(unary(&Runtime, &mut budget, &mut store, op, input)),
                Ok(BuiltinStep::Return(expected))
            );
        }
        assert_eq!(
            finish(unary(
                &Runtime,
                &mut budget,
                &mut store,
                UnaryOp::Typeof,
                high
            )),
            Err(Fault::Unsupported)
        );
        for (op, expected) in [
            (
                NumericOp::RightShift,
                Ok(BuiltinStep::Return(Value::BigInt(zero))),
            ),
            (
                NumericOp::LeftShift,
                Ok(BuiltinStep::Error(ErrorKind::Range)),
            ),
            (
                NumericOp::Exponentiate,
                Ok(BuiltinStep::Error(ErrorKind::Range)),
            ),
        ] {
            assert_eq!(
                finish(binary(&Runtime, &mut budget, &mut store, op, high, high)),
                expected
            );
        }
        assert_eq!(store.get(high).unwrap().limbs(), [0, 0, 1]);
        assert!(!store.contains(BigIntId::new(2)));
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
    }
}

fn funded<F>(future: F, grants: &mut usize) -> F::Output
where
    F: Future + Send,
{
    assert!(size_of_val(&future) <= 8192);
    let mut task = pin!(future);
    loop {
        match task.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(result) => return result,
            Poll::Pending => *grants += 1,
        }
    }
}

/// Every charged arithmetic and parsing step can park. Digits, carries,
/// quotient bits and interned identities survive exactly as in a funded run.
#[test]
fn single_unit_grants() {
    let input: Vec<u16> = "  -123456789012345678901234567890  "
        .encode_utf16()
        .collect();
    let compute = |limit| {
        let mut policy = Policy::default();
        policy.set(Resource::Fuel, limit);
        let mut budget = Budget::new(&policy);
        budget.start_execution();
        let mut store = BigInts::new();
        let mut grants = 0;
        let a = funded(
            from_string(&OneUnit, &mut budget, &mut store, &input),
            &mut grants,
        )
        .unwrap()
        .unwrap();
        let b = funded(store.intern64(&OneUnit, &mut budget, 5, false), &mut grants).unwrap();
        let mut operate = |op, left, right| {
            let step = funded(
                binary(&OneUnit, &mut budget, &mut store, op, left, right),
                &mut grants,
            )
            .unwrap();
            returned(step)
        };
        let square = operate(NumericOp::Multiply, a, a);
        assert_eq!(operate(NumericOp::Divide, square, a), a);
        assert_eq!(operate(NumericOp::Remainder, square, a), BigIntId::new(0));
        let power = operate(NumericOp::Exponentiate, a, b);
        let shifted = operate(NumericOp::LeftShift, power, b);
        assert_eq!(operate(NumericOp::RightShift, shifted, b), power);
        let result = store.get(power).unwrap();
        assert!(result.negative());
        (result.limbs().to_vec(), budget.used(Resource::Fuel), grants)
    };
    let (value, spent, grants) = compute(jillclimb_policy::Limit::Unlimited);
    assert_eq!(grants, 0);
    for credit in [0, spent / 2, spent] {
        let (sliced, charged, grants) = compute(jillclimb_policy::Limit::Finite(credit));
        assert_eq!(sliced, value);
        assert_eq!(charged, spent);
        assert_eq!(grants, spent - credit);
    }
}

/// The enlarged scratch must pass the live memory check before asking
/// the host. Neither kind of refusal may publish a result or lose inputs.
#[test]
fn dense_power_storage() {
    // The last square in 3^65536 needs at most 2048 input words.
    // The two one-word arguments each have one packed offset.
    const PEAK: usize = (2048 * 8 + 4) * size_of::<u32>();
    for preset in [Policy::default(), Policy::permissive()] {
        for available in [PEAK - 1, PEAK, PEAK + 1] {
            let mut policy = preset.clone();
            policy.set(Resource::MemoryBytes, Limit::Finite(available));
            let mut meter = Budget::new(&policy);
            let mut store = BigInts::new();
            let base = finish(store.intern_i128(&Runtime, &mut meter, 3)).unwrap();
            let exponent = finish(store.intern_i128(&Runtime, &mut meter, 65_536)).unwrap();
            let memory = meter.used(Resource::MemoryBytes);
            assert_eq!(memory, 4 * size_of::<u32>());
            let result = finish(binary(
                &Runtime,
                &mut meter,
                &mut store,
                NumericOp::Exponentiate,
                base,
                exponent,
            ));
            if available < PEAK {
                assert_eq!(result, Err(Fault::Exhausted(Resource::MemoryBytes)));
            } else {
                assert_eq!(result, Err(Fault::Host(fmt::Error)));
            }
            assert_eq!(store.bits64(base).unwrap(), 3);
            assert_eq!(store.bits64(exponent).unwrap(), 65_536);
            assert!(!store.contains(BigIntId::new(3)));
            assert_eq!(meter.used(Resource::MemoryBytes), memory);
        }
    }
}

/// Equal slots from differently funded tables cannot substitute the Number
/// conversion or comparison, or spend the requesting meter's fuel.
#[test]
fn operands_keep_their_payer() {
    let mut meter = Budget::new(&Policy::permissive());
    let mut other = Budget::new(&Policy::permissive());
    let mut values = BigInts::new();
    let mut foreign = BigInts::new();
    let local = finish(values.intern_i128(&Runtime, &mut meter, 12)).unwrap();
    let alias = finish(foreign.intern_i128(&Runtime, &mut other, 37)).unwrap();
    assert_eq!(local, alias);
    let fuel = meter.used(Resource::Fuel);
    assert_eq!(
        to_number(&Runtime, &mut meter, &foreign, local),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        finish(compare(
            &Runtime,
            &mut meter,
            &foreign,
            local,
            Operand::Number(12.0)
        )),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        finish(unary(
            &Runtime,
            &mut meter,
            &mut foreign,
            UnaryOp::ToNumeric,
            local
        )),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        finish(binary(
            &Runtime,
            &mut meter,
            &mut foreign,
            NumericOp::Divide,
            local,
            BigIntId::new(0)
        )),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        finish(truncate(
            &Runtime,
            &mut meter,
            &mut foreign,
            local,
            2,
            false
        )),
        Err(Fault::InvalidState)
    );
    assert_eq!(meter.used(Resource::Fuel), fuel);
    assert_eq!(to_number(&Runtime, &mut meter, &values, local), Ok(12.0));
    assert_eq!(to_number(&Runtime, &mut other, &foreign, alias), Ok(37.0));
}
