//! Realm storage and locale resolution for ECMA-402 number formatting.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint::BigInt;
use bigint_store::{BigIntHost, BigInts};
use call::{BuiltinStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intl_record::Source;
use number_localize::{Localized, Part};
use number_options::Resolved;
use number_parse::Intl;
use number_round::{Magnitude, WIDTH};
use number_style::{Options, PluralSelector};
use policy::{Budget, Fault, Resource};
use value::{BigIntId, ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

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

impl intl_render::Pattern for Pattern<'_> {
    type Field = Option<Source>;

    fn visit<E>(
        &self,
        mut emit: impl FnMut(&'static str, Part<'_>, Option<Source>) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        match self {
            Self::Single(amount) => amount.parts(|kind, text| emit(kind, text, None)),
            Self::Approximate(amount) => {
                emit(
                    "approximatelySign",
                    Part::Text(amount.approximately_sign()),
                    Some(Source::Shared),
                )?;
                amount.parts(|kind, text| emit(kind, text, Some(Source::Shared)))
            }
            Self::Range(start, end) => {
                // CollapseNumberRange permits keeping both complete patterns.
                start.parts(|kind, text| emit(kind, text, Some(Source::Start)))?;
                emit(
                    "literal",
                    Part::Text(start.range_separator()),
                    Some(Source::Shared),
                )?;
                end.parts(|kind, text| emit(kind, text, Some(Source::End)))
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
        let digits = bigint_format::capacity(value, 10)?;
        let workspace = number_localize::integer_capacity(digits, options)?;
        digits.checked_add(workspace).ok_or(Fault::Overflow)
    }

    fn localized<'b, H>(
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
                let capacity = bigint_format::capacity(value, 10)?;
                let (spelling, output) = scratch
                    .split_at_mut_checked(capacity)
                    .ok_or(Fault::Capacity)?;
                let text = bigint_format::decimal(host, budget, value, spelling)?;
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
    let len = resolved.locale_units().count();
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
    let resolved = match pin!(number_options::resolve(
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
    let mut guard = budget.reserve(host, Resource::MemoryBytes, 0)?;
    let mut storage = if len == 0 {
        None
    } else {
        Some(pin!(guard.extend_storage(host, len, || host.string_units(len))).await?)
    };
    // Returning host storage can signal cancellation. Check before publishing
    // anything to the guest, including a catchable exception.
    let release = |storage, budget: &mut Budget| {
        drop(storage);
        budget.check(host)
    };
    let scratch = if let Some(buffer) = &mut storage {
        buffer.as_mut()
    } else {
        &mut []
    };
    guard.check(host)?;
    if scratch.len() != len {
        return Err(Fault::Capacity);
    }
    let (left, right) = scratch
        .split_at_mut_checked(first_len)
        .ok_or(Fault::Capacity)?;
    let mut first = [0; WIDTH];
    let mut last = [0; WIDTH];
    let Some(start) = start.localized(host, &mut guard, heap, options, &mut first, left)? else {
        release(storage, &mut guard)?;
        return Ok(TYPE_ERROR);
    };
    let other;
    let pattern = if let Some(end) = end {
        let Some(value) = end.localized(host, &mut guard, heap, options, &mut last, right)? else {
            release(storage, &mut guard)?;
            return Ok(TYPE_ERROR);
        };
        other = value;
        if start.is_nan() || other.is_nan() {
            release(storage, &mut guard)?;
            return Ok(BuiltinStep::Error(ErrorKind::Range));
        }
        if start.same_display(&other, || guard.charge(host, Resource::Fuel, 1))? {
            Pattern::Approximate(&start)
        } else {
            Pattern::Range(&start, &other)
        }
    } else {
        Pattern::Single(&start)
    };
    let (batch, value) = match output {
        Output::Plural(rules) => {
            let category =
                pattern.category(rules, |cost| guard.charge(host, Resource::Fuel, cost))?;
            pin!(heap.reserve(host, &mut guard, 1, category.len())).await?;
            let mut batch = heap.batch();
            let value = Value::String(batch.intern_str(host, &mut guard, category)?);
            (batch, value)
        }
        Output::Text | Output::Parts => {
            let mode = if matches!(output, Output::Parts) {
                intl_render::Output::Parts
            } else {
                intl_render::Output::Text
            };
            pin!(intl_render::stage(host, &mut guard, heap, &pattern, mode)).await?
        }
    };
    release(storage, &mut guard)?;
    batch.commit();
    Ok(BuiltinStep::Return(value))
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
            let parsed = number_parse::intl(heap.string(id)?, &mut prefix, || {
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
            let Some(number) = coerce::to_number(host, budget, heap, value)? else {
                return Ok(None);
            };
            number
        }
    };
    let amount = Localized::number(number, options, digits).map_err(|_| Fault::InvalidState)?;
    Ok(Some(amount))
}
