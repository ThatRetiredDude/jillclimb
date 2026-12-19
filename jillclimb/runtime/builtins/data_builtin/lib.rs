//! `DataView` access and construction across observable guest coercions.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::{ElementType, Numeric};
use jillclimb_buffer_builtin::{Failure, suspend};
use jillclimb_buffers::BufferHost;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_constructor_prototype::Step;
use jillclimb_data_access::{Getter, Setter, receiver};
use jillclimb_heap::{HeapHost, PendingGetter};
use jillclimb_intrinsic::{DataViewMethod, Intrinsic};
use jillclimb_length::Length;
use jillclimb_policy::Fault;
use jillclimb_primitive::Hint;
use jillclimb_typed_array::DataView;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::Views;

const DEFAULT: Intrinsic = Intrinsic::DataViewPrototype;

/// A suspended operation retains no borrowed storage or writable span.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Next>);

#[derive(Clone, Copy, Debug)]
enum Next {
    Number(Input, jillclimb_primitive::Resume),
    Prototype(Create, jillclimb_constructor_prototype::Lookup),
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Offset(ObjectId, ObjectId, Value),
    Length(Create, ObjectId, usize),
    Get(Getter),
    Set(Setter, Value),
    Value(Setter, usize),
}

impl Input {
    fn converted<H>(
        self,
        state: &mut Views<'_, H>,
        value: Value,
    ) -> Result<Action, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        match self {
            Self::Offset(buffer, target, length) => {
                let offset = state.inputs().index(value)?;
                let shape = state.inputs().buffer(Value::Object(buffer))?.shape;
                let view = DataView::new(shape, offset, None)?;
                let plan = Create {
                    buffer,
                    offset,
                    length: None,
                };
                if matches!(length, Value::Undefined) {
                    Ok(Action::Prototype(plan, target))
                } else {
                    // Length conversion cannot grant a larger initial range.
                    let available = view.bounds(shape)?.len();
                    Ok(Action::Convert(
                        Self::Length(plan, target, available),
                        length,
                    ))
                }
            }
            Self::Length(mut plan, target, available) => {
                let len = state.inputs().index(value)?;
                if len > available {
                    return Err(Failure::Guest(ErrorKind::Range));
                }
                plan.length = Some(len);
                Ok(Action::Prototype(plan, target))
            }
            Self::Get(access) => {
                let index = state.inputs().index(value)?;
                access.get(state, index).map(Action::Read)
            }
            Self::Set(setter, operand) => {
                let index = state.inputs().index(value)?;
                Ok(Action::Convert(Self::Value(setter, index), operand))
            }
            Self::Value(setter, index) => {
                setter.set(state, index, value)?;
                Ok(Action::Return(Value::Undefined))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Create {
    buffer: ObjectId,
    offset: usize,
    length: Option<usize>,
}

impl Create {
    async fn finish<H>(
        self,
        state: &mut Views<'_, H>,
        prototype: ObjectId,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        // Recheck both detachment and extent after all length and
        // prototype effects, before reserving the new guest identity.
        let object = match pin!(state.heap.create_buffer_alias(
            state.host,
            state.budget,
            state.buffers,
            self.buffer,
            jillclimb_heap::BufferAlias::Data {
                byte_offset: self.offset,
                byte_length: self.length
            },
            Some(prototype),
        ))
        .await?
        {
            Ok(object) => object,
            Err(error) => return Ok(CallStep::Complete(Failure::from(error).completion()?)),
        };
        Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
            object,
        ))))
    }
}

enum Action {
    Convert(Input, Value),
    Prototype(Create, ObjectId),
    Read(Numeric),
    Return(Value),
}

fn prepare<H>(
    state: &mut Views<'_, H>,
    method: DataViewMethod,
    call: Call<'_>,
) -> Result<Action, Failure<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    enum Method {
        Get(ElementType),
        Set(ElementType),
    }
    let method = match method {
        DataViewMethod::Constructor => {
            let target = call.new_target.ok_or(Failure::Guest(ErrorKind::Type))?;
            let buffer = state.inputs().buffer(call.arg(0))?.object;
            return Ok(Action::Convert(
                Input::Offset(buffer, target, call.arg(2)),
                call.arg(1),
            ));
        }
        DataViewMethod::Buffer => {
            let buffer = receiver(state, call)?.buffer;
            return Ok(Action::Return(Value::Object(buffer)));
        }
        DataViewMethod::ByteLength | DataViewMethod::ByteOffset => {
            let receiver = receiver(state, call)?;
            let backing = state.inputs().buffer(Value::Object(receiver.buffer))?;
            // Both accessors return +0 for an out-of-bounds view (§25.3.4).
            let bounds = receiver.view.bounds(backing.shape).unwrap_or(0..0);
            let size = if method == DataViewMethod::ByteLength {
                bounds.len()
            } else {
                bounds.start
            };
            let length = Length::new(size).ok_or(Fault::Overflow)?;
            return Ok(Action::Return(Value::Number(length.number())));
        }
        DataViewMethod::GetInt8 => Method::Get(ElementType::Int8),
        DataViewMethod::GetUint8 => Method::Get(ElementType::Uint8),
        DataViewMethod::GetInt16 => Method::Get(ElementType::Int16),
        DataViewMethod::GetUint16 => Method::Get(ElementType::Uint16),
        DataViewMethod::GetInt32 => Method::Get(ElementType::Int32),
        DataViewMethod::GetUint32 => Method::Get(ElementType::Uint32),
        DataViewMethod::GetBigInt64 => Method::Get(ElementType::BigInt64),
        DataViewMethod::GetBigUint64 => Method::Get(ElementType::BigUint64),
        DataViewMethod::GetFloat16 => Method::Get(ElementType::Float16),
        DataViewMethod::GetFloat32 => Method::Get(ElementType::Float32),
        DataViewMethod::GetFloat64 => Method::Get(ElementType::Float64),
        DataViewMethod::SetInt8 => Method::Set(ElementType::Int8),
        DataViewMethod::SetUint8 => Method::Set(ElementType::Uint8),
        DataViewMethod::SetInt16 => Method::Set(ElementType::Int16),
        DataViewMethod::SetUint16 => Method::Set(ElementType::Uint16),
        DataViewMethod::SetInt32 => Method::Set(ElementType::Int32),
        DataViewMethod::SetUint32 => Method::Set(ElementType::Uint32),
        DataViewMethod::SetBigInt64 => Method::Set(ElementType::BigInt64),
        DataViewMethod::SetBigUint64 => Method::Set(ElementType::BigUint64),
        DataViewMethod::SetFloat16 => Method::Set(ElementType::Float16),
        DataViewMethod::SetFloat32 => Method::Set(ElementType::Float32),
        DataViewMethod::SetFloat64 => Method::Set(ElementType::Float64),
    };
    let input = match method {
        Method::Get(element) => Input::Get(Getter::new(state, call, element)?),
        Method::Set(element) => Input::Set(Setter::new(state, call, element)?, call.arg(1)),
    };
    Ok(Action::Convert(input, call.arg(0)))
}

pub async fn begin<H>(
    state: &mut Views<'_, H>,
    method: DataViewMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    state.budget.charge_fuel(state.host, 1).await?;
    let action = prepare(state, method, call);
    pin!(advance(state, action)).await
}

pub async fn resume<H>(
    state: &mut Views<'_, H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let next = next.0.enter(state.heap)?;
    state.heap.check_buffers(state.buffers)?;
    // Reject a misplaced reply before spending credit or requesting
    // another conversion with the retained operand.
    match &next {
        Next::Number(Input::Get(getter), _) => {
            getter.target().enter(state)?;
        }
        Next::Number(Input::Set(setter, _) | Input::Value(setter, _), _) => {
            setter.target().enter(state)?;
        }
        Next::Number(Input::Offset(..) | Input::Length(..), _) | Next::Prototype(..) => {
            state.buffers.check_payer(state.budget)?;
        }
    }
    state.budget.charge_fuel(state.host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(value) => {
            state.heap.check_value(value)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(value)));
        }
    };
    match next {
        Next::Prototype(plan, lookup) => {
            let Some(prototype) = lookup.finish(state.host, state.budget, state.heap, value)?
            else {
                return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
            };
            pin!(plan.finish(state, prototype)).await
        }
        Next::Number(input, next) => {
            let step = pin!(jillclimb_primitive::resume(
                state.host,
                state.budget,
                state.heap,
                next,
                Ok(value)
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return suspend(
                    state.heap,
                    step.map_resume(|next| Next::Number(input, next)),
                    Resume,
                );
            };
            let action = input.converted(state, value);
            pin!(advance(state, action)).await
        }
    }
}

async fn advance<H>(
    state: &mut Views<'_, H>,
    mut action: Result<Action, Failure<H::Error>>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let host = state.host;
    loop {
        match action {
            Err(error) => return Ok(CallStep::Complete(error.completion()?)),
            Ok(Action::Return(value)) => return Ok(CallStep::Complete(BuiltinStep::Return(value))),
            Ok(Action::Read(numeric)) => {
                let value = pin!(state.value(numeric)).await?;
                return Ok(CallStep::Complete(BuiltinStep::Return(value)));
            }
            Ok(Action::Convert(input, value)) => {
                let step = pin!(jillclimb_primitive::begin(
                    host,
                    state.budget,
                    state.heap,
                    value,
                    Hint::Number
                ))
                .await?;
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    return suspend(
                        state.heap,
                        step.map_resume(|next| Next::Number(input, next)),
                        Resume,
                    );
                };
                action = input.converted(state, value);
            }
            Ok(Action::Prototype(plan, target)) => {
                let step = pin!(jillclimb_constructor_prototype::begin(
                    host,
                    state.budget,
                    state.heap,
                    target,
                    DEFAULT
                ))
                .await?;
                return match step {
                    Step::Ready(proto) => pin!(plan.finish(state, proto)).await,
                    Step::Invoke(step) => suspend(
                        state.heap,
                        step.map_resume(|lookup| Next::Prototype(plan, lookup)),
                        Resume,
                    ),
                };
            }
        }
    }
}
