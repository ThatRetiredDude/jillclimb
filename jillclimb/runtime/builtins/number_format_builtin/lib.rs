//! Realm storage and locale resolution for ECMA-402 number formatting.
#![no_std]

use core::pin::pin;

use jillclimb_bigint::BigInt;
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intl_record::Source;
use jillclimb_intl_render::Staged;
use jillclimb_number_localize::{Localized, Part};
use jillclimb_number_options::Resolved;
use jillclimb_number_parse::Intl;
use jillclimb_number_round::{Magnitude, WIDTH};
use jillclimb_number_style::{Options, PluralSelector};
use jillclimb_policy::{Budget, Fault, Reservation, Resource, live};
use jillclimb_value::{BigIntId, ObjectId, Value};

enum Pattern<'a> {
    Single(&'a Localized<'a>),
    Approximate(&'a Localized<'a>),
    Range(&'a Localized<'a>, &'a Localized<'a>),
}

impl Pattern<'_> {
    fn category<E>(
        &self,
        rules: PluralSelector,
        mut charge: impl FnMut(usize) -> Result<(), E>,
    ) -> Result<&'static str, E> {
        let result = match self {
            // Equal unsigned formatted strings select the first category.
            Self::Single(value) | Self::Approximate(value) => value.select(rules, charge)?,
            Self::Range(start, end) => {
                let left = start.select(rules, &mut charge)?;
                let right = end.select(rules, charge)?;
                rules.locale.range(rules.kind, left, right)
            }
        };
        Ok(result.name())
    }
}

impl jillclimb_intl_render::Pattern for Pattern<'_> {
    type Field = Option<Source>;

    fn visit<E>(
        &self,
        mut emit: impl FnMut(&'static str, Part<'_>, Option<Source>) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        match self {
            Self::Single(amount) => amount.parts(|kind, text| emit(kind, text, None)),
            Self::Approximate(amount) => {
                amount.approximate_parts(|kind, text| emit(kind, text, Some(Source::Shared)))
            }
            Self::Range(start, end) => {
                start.range_parts(end, |kind, text, source| emit(kind, text, Some(source)))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Output {
    Text,
    Parts,
    Plural(PluralSelector),
}

/// Primitive operands after all guest conversion hooks have finished.
#[derive(Clone, Copy, Debug)]
pub enum Values {
    Single(Value),
    Range(Value, Value),
}

#[derive(Clone, Copy)]
enum Endpoint<'a> {
    Primitive(Value),
    Integer(BigInt<'a>),
}

impl<'a> Endpoint<'a> {
    fn new<H>(integers: &'a BigInts<H>, input: Value) -> Result<Self, Fault<H::Error>>
    where
        H: BigIntHost,
    {
        if let Value::BigInt(id) = input {
            Ok(Self::Integer(integers.get(id)?))
        } else {
            Ok(Self::Primitive(input))
        }
    }

    fn capacity<E>(self, options: Options) -> Result<usize, Fault<E>> {
        let Self::Integer(value) = self else {
            return Ok(0);
        };
        let digits =
            jillclimb_bigint_format::capacity(value, jillclimb_bigint_format::Radix::DECIMAL)?;
        let workspace = jillclimb_number_localize::integer_capacity(digits, options)?;
        digits.checked_add(workspace).ok_or(Fault::Overflow)
    }

    async fn localized<'b, H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        options: Options,
        bounded: &'b mut [u8; WIDTH],
        scratch: &'b mut [u16],
    ) -> Result<Option<Localized<'b>>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Primitive(value) => amount(host, budget, heap, value, options, bounded),
            Self::Integer(value) => {
                let capacity = jillclimb_bigint_format::capacity(
                    value,
                    jillclimb_bigint_format::Radix::DECIMAL,
                )?;
                let (spelling, output) = scratch
                    .split_at_mut_checked(capacity)
                    .ok_or(Fault::Capacity)?;
                let text = pin!(jillclimb_bigint_format::decimal(
                    host, budget, value, spelling
                ))
                .await?;
                let digits = if value.negative() {
                    text.strip_prefix(&[u16::from(b'-')])
                        .ok_or(Fault::InvalidState)?
                } else {
                    text
                };
                let localized =
                    Localized::integer(digits, value.negative(), options, output, || {
                        budget.charge(host, Resource::Fuel, 1)
                    })?;
                Ok(Some(localized))
            }
        }
    }
}

/// Install immutable slots after observing the target prototype and options.
pub async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prototype: ObjectId,
    resolved: Resolved,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let len = resolved
        .locale_units()
        .try_fold(0_usize, |len, _| len.checked_add(1))
        .ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, 2, len)).await?;
    let mut batch = heap.batch();
    let locale = batch.create_string(host, budget, len, |_, dest, budget| {
        let mut spelling = resolved.locale_units();
        for unit in dest {
            budget.charge(host, Resource::Fuel, 1)?;
            *unit = spelling.next().ok_or(Fault::InvalidState)?;
        }
        if spelling.next().is_some() {
            return Err(Fault::Capacity);
        }
        Ok(len)
    })?;
    let kind = ObjectKind::NumberFormat {
        locale,
        options: resolved.options,
        bound: None,
    };
    let object = batch.create_object(host, budget, kind, Some(prototype))?;
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(object)))
}

/// `Number.prototype.toLocaleString` after `ThisNumberValue`.
pub async fn locale_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    number: f64,
    locales: Value,
    options: Value,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let resolved = match pin!(jillclimb_number_options::resolve(
        host, budget, heap, locales, options
    ))
    .await?
    {
        Ok(resolved) => resolved,
        Err(error) => return Ok(BuiltinStep::Error(error)),
    };
    pin!(format(
        host,
        budget,
        heap,
        resolved.options,
        Value::Number(number),
        None,
        Output::Text
    ))
    .await
}

/// Single-step formatting for callers without an integer store.
pub async fn format<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    options: Options,
    start: Value,
    end: Option<Value>,
    output: Output,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(present(
        host,
        budget,
        heap,
        options,
        Endpoint::Primitive(start),
        end.map(Endpoint::Primitive),
        output
    ))
    .await
}

/// Preserve the exact mathematical value of each `BigInt` independently
/// of the finite decimal range for Number and String inputs.
pub async fn format_with_integers<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &BigInts<H>,
    options: Options,
    values: Values,
    output: Output,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    heap.check_payer(budget)?;
    integers.check_account(budget)?;
    budget.check(host)?;
    let (start, end) = match values {
        Values::Single(value) => (Endpoint::new(integers, value)?, None),
        Values::Range(a, b) => (
            Endpoint::new(integers, a)?,
            Some(Endpoint::new(integers, b)?),
        ),
    };
    pin!(present(host, budget, heap, options, start, end, output)).await
}

async fn present<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    options: Options,
    start: Endpoint<'_>,
    end: Option<Endpoint<'_>>,
    output: Output,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let first_len = start.capacity(options)?;
    let last_len = if let Some(v) = end {
        v.capacity(options)?
    } else {
        0
    };
    let len = first_len.checked_add(last_len).ok_or(Fault::Overflow)?;
    let mut guard = budget.reserve(host, live::MemoryBytes, 0)?;
    let result = pin!(prepare(
        host,
        &mut guard,
        heap,
        options,
        (start, end),
        output,
        (first_len, len)
    ))
    .await?;
    // Returning storage can signal cancellation. Both successful results
    // and guest errors must cross this boundary before publication.
    match result.map(Staged::publish) {
        Ok(value) => Ok(BuiltinStep::Return(value?)),
        Err(error) => {
            guard.check(host)?;
            Ok(BuiltinStep::Error(error))
        }
    }
}

/// Own the scratch storage so that all exits release it. The pending
/// result borrows the reservation but cannot retain the buffer.
async fn prepare<'a, H>(
    host: &'a H,
    budget: &'a mut Reservation<'_>,
    heap: &'a mut Heap<H>,
    options: Options,
    (start, end): (Endpoint<'_>, Option<Endpoint<'_>>),
    output: Output,
    (first_len, len): (usize, usize),
) -> Result<Result<Staged<'a, H>, ErrorKind>, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut storage = if len == 0 {
        None
    } else {
        Some(pin!(budget.extend_storage(host, len, || host.string_units(len))).await?)
    };
    let scratch = if let Some(buffer) = &mut storage {
        buffer.as_mut()
    } else {
        &mut []
    };
    budget.check(host)?;
    if scratch.len() != len {
        return Err(Fault::Capacity);
    }
    let (left, right) = scratch
        .split_at_mut_checked(first_len)
        .ok_or(Fault::Capacity)?;
    let mut first = [0; WIDTH];
    let mut last = [0; WIDTH];
    let Some(start) = pin!(start.localized(host, budget, heap, options, &mut first, left)).await?
    else {
        return Ok(Err(ErrorKind::Type));
    };
    let other;
    let pattern = if let Some(end) = end {
        let Some(value) =
            pin!(end.localized(host, budget, heap, options, &mut last, right)).await?
        else {
            return Ok(Err(ErrorKind::Type));
        };
        other = value;
        if start.is_nan() || other.is_nan() {
            return Ok(Err(ErrorKind::Range));
        }
        if start.same_display(&other, || budget.charge(host, Resource::Fuel, 1))? {
            Pattern::Approximate(&start)
        } else {
            Pattern::Range(&start, &other)
        }
    } else {
        Pattern::Single(&start)
    };
    let staged = match output {
        Output::Plural(rules) => {
            let category =
                pattern.category(rules, |cost| budget.charge(host, Resource::Fuel, cost))?;
            pin!(Staged::label(host, budget, heap, category)).await?
        }
        Output::Text | Output::Parts => {
            let mode = if matches!(output, Output::Parts) {
                jillclimb_intl_render::Output::Parts
            } else {
                jillclimb_intl_render::Output::Text
            };
            pin!(jillclimb_intl_render::stage(
                host, budget, heap, &pattern, mode
            ))
            .await?
        }
    };
    Ok(Ok(staged))
}

fn amount<'a, H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
    options: Options,
    digits: &'a mut [u8; WIDTH],
) -> Result<Option<Localized<'a>>, Fault<H::Error>>
where
    H: HeapHost,
{
    let number = match value {
        Value::String(id) => {
            let mut prefix = [0; WIDTH];
            let parsed = jillclimb_number_parse::intl(heap.string(id)?, &mut prefix, || {
                budget.charge(host, Resource::Fuel, 1)
            })?
            .ok_or(Fault::InvalidState)?;
            match parsed {
                Intl::Special(value) => value,
                Intl::Exact {
                    digits: input,
                    exponent,
                    negative,
                    sticky,
                } => {
                    let value =
                        Magnitude::new(input, exponent, sticky).map_err(|_| Fault::InvalidState)?;
                    let amount = Localized::decimal(value, negative, options, digits)
                        .map_err(|_| Fault::InvalidState)?;
                    return Ok(Some(amount));
                }
            }
        }
        Value::BigInt(id) if id == BigIntId::new(0) => 0.0,
        // The caller must supply the integer store to resolve a nonzero ID.
        Value::BigInt(_) => return Err(Fault::Unsupported),
        Value::Undefined
        | Value::Null
        | Value::Boolean(_)
        | Value::Number(_)
        | Value::Object(_)
        | Value::Symbol(_) => {
            let Some(number) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
                return Ok(None);
            };
            number
        }
    };
    let amount = Localized::number(number, options, digits).map_err(|_| Fault::InvalidState)?;
    Ok(Some(amount))
}
