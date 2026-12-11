//! Numeric operations that share the calling realm's integer store.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{
    BigIntMethod, Builtin, NumberFormatMethod, NumberMethod, PluralRulesMethod,
};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

// Poll each family into the same destination on the native stack.
macro_rules! invoke {
    ($output:ident, $family:ident, $handler:expr) => {
        pin!(jillclimb_call::wrap(
            pin!($handler),
            Resume::$family,
            &mut $output
        ))
        .await
    };
}

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

/// Only the original formatter brand identifies a bound number formatter.
pub enum Method {
    Number(NumberMethod),
    BigInt(BigIntMethod),
    Format(NumberFormatMethod),
    Plural(PluralRulesMethod),
    Bound(ObjectId),
}

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Number(jillclimb_number_builtin::Resume),
    BigInt(jillclimb_bigint_builtin::Resume),
    Format(jillclimb_number_format_call::Resume),
}

pub fn resolve<H>(heap: &Heap<H>, kind: ObjectKind) -> Result<Option<Method>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let ObjectKind::Builtin(Builtin::Number(method)) = kind {
        return Ok(Some(Method::Number(method)));
    }
    if let ObjectKind::Builtin(Builtin::BigInt(method)) = kind {
        return Ok(Some(Method::BigInt(method)));
    }
    if let ObjectKind::Builtin(Builtin::NumberFormat(method)) = kind {
        return Ok(Some(Method::Format(method)));
    }
    if let ObjectKind::Builtin(Builtin::PluralRules(method)) = kind {
        return Ok(Some(Method::Plural(method)));
    }
    if let ObjectKind::FormatFunction(id) = kind
        && matches!(heap.kind(id)?, ObjectKind::NumberFormat { .. })
    {
        return Ok(Some(Method::Bound(id)));
    }
    Ok(None)
}

/// Select the operation before any guest-visible coercion.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    method: Method,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let mut output = Err(Fault::InvalidState);
    // In a realm without ECMA-402, use the built-in decimal conversion.
    // A supplied locale must never be coerced into a radix.
    let (method, call) = match method {
        Method::Number(NumberMethod::ToLocaleString) if !heap.has_intl() => (
            Method::Number(NumberMethod::ToString),
            Call { args: &[], ..call },
        ),
        Method::BigInt(BigIntMethod::ToLocaleString) if !heap.has_intl() => (
            Method::BigInt(BigIntMethod::ToString),
            Call { args: &[], ..call },
        ),
        Method::Number(_)
        | Method::BigInt(_)
        | Method::Format(_)
        | Method::Plural(_)
        | Method::Bound(_) => (method, call),
    };
    match method {
        Method::Number(NumberMethod::ToLocaleString)
        | Method::BigInt(BigIntMethod::ToLocaleString) => {
            let value = if matches!(method, Method::Number(_)) {
                let Some(number) =
                    jillclimb_number_builtin::this_number_value(heap, call.receiver)?
                else {
                    return Ok(TYPE_ERROR);
                };
                Value::Number(number)
            } else {
                let Some(integer) = jillclimb_bigint_builtin::receiver(heap, call.receiver)? else {
                    return Ok(TYPE_ERROR);
                };
                integers.get(integer)?;
                Value::BigInt(integer)
            };
            invoke!(
                output,
                Format,
                jillclimb_number_format_call::locale(host, budget, heap, integers, value, call)
            );
        }
        Method::Number(method) => invoke!(
            output,
            Number,
            jillclimb_number_builtin::begin(host, budget, heap, integers, method, call)
        ),
        Method::BigInt(method) => invoke!(
            output,
            BigInt,
            jillclimb_bigint_builtin::begin(host, budget, heap, integers, method, call)
        ),
        Method::Format(method) => invoke!(
            output,
            Format,
            jillclimb_number_format_call::begin(host, budget, heap, integers, method, call)
        ),
        Method::Plural(method) => invoke!(
            output,
            Format,
            jillclimb_number_format_call::plural(host, budget, heap, integers, method, call)
        ),
        Method::Bound(formatter) => invoke!(
            output,
            Format,
            jillclimb_number_format_call::invoke(host, budget, heap, integers, formatter, call)
        ),
    }
    output
}

/// Guest returns and throws continue in the initiating numeric operation.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    state: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let mut output = Err(Fault::InvalidState);
    match state {
        Resume::Number(next) => invoke!(
            output,
            Number,
            jillclimb_number_builtin::resume(host, budget, heap, integers, next, result)
        ),
        Resume::BigInt(next) => invoke!(
            output,
            BigInt,
            jillclimb_bigint_builtin::resume(host, budget, heap, integers, next, result)
        ),
        Resume::Format(next) => invoke!(
            output,
            Format,
            jillclimb_number_format_call::resume(host, budget, heap, integers, next, call, result)
        ),
    }
    output
}
