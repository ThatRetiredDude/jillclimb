//! Stable typed-array sorting with numeric default order. A checked
//! native frame owns all input values across guest comparator calls.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::BufferHost;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{HeapHost, ObjectKind};
use jillclimb_intrinsic::{Role, TypedArrayMethod};
use jillclimb_policy::{Fault, Resource};
use jillclimb_typed_create::{Creation, Source, constructor};
use jillclimb_typed_index::Index;
use jillclimb_typed_write::Update;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::Views;

const TYPE: WorkStep<Resume> =
    WorkStep::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    object: ObjectId,
    length: usize,
    copy: bool,
    comparator: Option<ObjectId>,
    comparison: Option<Comparison>,
}

impl Resume {
    async fn run<H>(
        self,
        state: &mut Views<'_, H>,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let host = state.host;
        state.budget.charge(host, Resource::Fuel, 1)?;
        let size = jillclimb_stable_sort::slots(self.length).ok_or(Fault::Overflow)?;
        let slots = registers.get_mut(..size).ok_or(Fault::Capacity)?;
        let mut step = if let Some(Comparison { merge, next }) = self.comparison {
            let compared = pin!(jillclimb_array_compare::resume(
                host,
                state.budget,
                state.heap,
                state.integers,
                next,
                result
            ))
            .await?;
            match compared {
                jillclimb_array_compare::Step::Compared(order) => {
                    merge.accept(host, state.budget, slots, order)?
                }
                jillclimb_array_compare::Step::Invoke(step) => return Ok(self.invoke(merge, step)),
            }
        } else {
            if result.is_err() {
                return Err(Fault::InvalidState);
            }
            // No guest callbacks before the complete original list is captured.
            let input = slots.get_mut(..self.length).ok_or(Fault::Capacity)?;
            for (index, dest) in input.iter_mut().enumerate() {
                *dest = pin!(state.get(self.object, Index::At(index)))
                    .await?
                    .ok_or(Fault::InvalidState)?;
            }
            jillclimb_stable_sort::start(host, state.budget, slots, self.length)?
        };
        loop {
            match step {
                jillclimb_stable_sort::Step::Compare {
                    left,
                    right,
                    resume: merge,
                } => {
                    let order = if self.comparator.is_some() {
                        let compared = pin!(jillclimb_array_compare::begin(
                            host,
                            state.budget,
                            state.heap,
                            state.integers,
                            self.comparator,
                            left,
                            right
                        ))
                        .await?;
                        match compared {
                            jillclimb_array_compare::Step::Invoke(next) => {
                                return Ok(self.invoke(merge, next));
                            }
                            jillclimb_array_compare::Step::Compared(_) => {
                                return Err(Fault::InvalidState);
                            }
                        }
                    } else {
                        pin!(numeric(state, left, right)).await?
                    };
                    step = merge.accept(host, state.budget, slots, order)?;
                }
                jillclimb_stable_sort::Step::Done { first, count } => {
                    let end = first.checked_add(count).ok_or(Fault::Overflow)?;
                    let values = slots.get(first..end).ok_or(Fault::Capacity)?;
                    let outcome = pin!(self.publish(state, values)).await;
                    return Ok(CallStep::Complete(match outcome {
                        Ok(value) => BuiltinStep::Return(value),
                        Err(error) => error.completion()?,
                    }));
                }
            }
        }
    }

    fn invoke(
        self,
        merge: jillclimb_stable_sort::Resume,
        step: CallStep<jillclimb_array_compare::Resume>,
    ) -> CallStep<Self> {
        step.map_resume(|next| Self {
            comparison: Some(Comparison { merge, next }),
            ..self
        })
    }

    async fn publish<H>(
        self,
        state: &mut Views<'_, H>,
        values: &[Value],
    ) -> Result<Value, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let indexed = state.indexed(self.object)?;
        if !self.copy {
            // Use live bounds. A detached or out-of-bounds view accepts no
            // writes, while a shrunk tracking view accepts a sorted prefix.
            let update = Update::prefix(indexed, values, Value::Object(self.object));
            return pin!(update.finish(state)).await;
        }
        // Same-type creation never reads constructor or @@species. The
        // result is invisible until return, so publish only after callbacks.
        let element = indexed.view.element();
        let Role::Constructor { prototype, .. } = constructor(element).definition().role else {
            return Err(Fault::InvalidState.into());
        };
        let creation = Creation::Allocate {
            prototype: state.heap.intrinsic(prototype)?,
            element,
            length: self.length,
            source: Source::List(values),
        };
        Ok(Value::Object(pin!(creation.finish(state)).await?))
    }
}

#[derive(Clone, Copy, Debug)]
struct Comparison {
    merge: jillclimb_stable_sort::Resume,
    next: jillclimb_array_compare::Resume,
}

pub const fn handles(method: TypedArrayMethod) -> bool {
    matches!(method, TypedArrayMethod::Sort | TypedArrayMethod::ToSorted)
}

pub fn begin<H>(
    state: &mut Views<'_, H>,
    method: TypedArrayMethod,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    state.budget.charge(state.host, Resource::Fuel, 1)?;
    if !handles(method) {
        return Err(Fault::Unsupported);
    }
    let value = call.arg(0);
    let comparator = if matches!(value, Value::Undefined) {
        None
    } else if let Value::Object(callee) = value
        && state.heap.kind(callee)?.is_callable()
    {
        Some(callee)
    } else {
        return Ok(TYPE);
    };
    let Value::Object(object) = call.receiver else {
        return Ok(TYPE);
    };
    if call.new_target.is_some()
        || !matches!(state.heap.kind(object)?, ObjectKind::TypedArray { .. })
    {
        return Ok(TYPE);
    }
    let indexed = state.indexed(object)?;
    let shape = indexed.backing.shape;
    if (method == TypedArrayMethod::Sort && shape.is_immutable())
        || indexed.view.bounds(shape).is_err()
    {
        return Ok(TYPE);
    }
    let length = indexed.view.length(shape);
    Ok(WorkStep::Prepare {
        slots: jillclimb_stable_sort::slots(length).ok_or(Fault::Overflow)?,
        resume: Resume {
            object,
            length,
            copy: method == TypedArrayMethod::ToSorted,
            comparator,
            comparison: None,
        },
    })
}

pub async fn resume<H>(
    state: &mut Views<'_, H>,
    registers: &mut [Value],
    next: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    Ok(WorkStep::Run(
        pin!(next.run(state, registers, result)).await?,
    ))
}

/// `CompareTypedArrayElements` orders negative zero before positive zero
/// and treats every NaN as equal, after all other numbers.
async fn numeric<H>(
    state: &mut Views<'_, H>,
    left: Value,
    right: Value,
) -> Result<Ordering, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => Ok(if a.is_nan() || b.is_nan() {
            a.is_nan().cmp(&b.is_nan())
        } else {
            a.total_cmp(&b)
        }),
        (Value::BigInt(a), Value::BigInt(b)) => pin!(jillclimb_bigint_ops::compare(
            state.host,
            state.budget,
            state.integers,
            a,
            jillclimb_bigint_ops::Operand::BigInt(b)
        ))
        .await?
        .ok_or(Fault::InvalidState),
        _ => Err(Fault::InvalidState),
    }
}
