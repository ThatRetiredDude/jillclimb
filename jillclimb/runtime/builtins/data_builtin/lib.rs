//! `DataView` access and construction across observable guest coercions.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::{ByteOrder, ElementType, Numeric};
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::BufferHost;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_constructor_prototype::Step;
use jillclimb_heap::{HeapHost, ObjectKind};
use jillclimb_intrinsic::{DataViewMethod, Intrinsic};
use jillclimb_length::Length;
use jillclimb_policy::{Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_typed_array::DataView;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::Views;

const DEFAULT: Intrinsic = Intrinsic::DataViewPrototype;

/// A suspended operation retains no borrowed storage or writable span.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Number(Input, jillclimb_primitive::Resume),
    Prototype(Create, ObjectId),
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Offset(ObjectId, ObjectId, Value),
    Length(Create, ObjectId, usize),
    Index(Access, Option<Value>),
    Value(Access, usize),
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
            Self::Index(access, operand) => {
                let index = state.inputs().index(value)?;
                match operand {
                    Some(value) => Ok(Action::Convert(Self::Value(access, index), value)),
                    None => access.perform(state, index, None),
                }
            }
            Self::Value(access, index) => {
                let numeric = state.numeric(access.element, value)?;
                access.perform(state, index, Some(numeric))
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
        let ObjectKind::ArrayBuffer(id) = state.heap.kind(self.buffer)? else {
            return Err(Fault::InvalidState);
        };
        let shape = state.buffers.get(id)?.0;
        let view = match DataView::new(shape, self.offset, self.length) {
            Ok(view) => view,
            Err(error) => return Ok(CallStep::Complete(Failure::from(error).completion()?)),
        };
        pin!(state.heap.reserve(state.host, state.budget, 1, 0)).await?;
        let kind = ObjectKind::DataView {
            buffer: self.buffer,
            view,
        };
        let object = state
            .heap
            .create_object(state.host, state.budget, kind, Some(prototype))?;
        Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
            object,
        ))))
    }
}

#[derive(Clone, Copy, Debug)]
struct Access {
    object: ObjectId,
    element: ElementType,
    endian: Value,
}

impl Access {
    fn perform<H>(
        self,
        state: &mut Views<'_, H>,
        index: usize,
        value: Option<Numeric>,
    ) -> Result<Action, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let element = self.element;
        let order = if element.size() == 1 || jillclimb_coerce::to_boolean(state.heap, self.endian)?
        {
            ByteOrder::Little
        } else {
            ByteOrder::Big
        };
        let ObjectKind::DataView { buffer, view } = state.heap.kind(self.object)? else {
            return Err(Fault::InvalidState.into());
        };
        let backing = state.inputs().buffer(Value::Object(buffer))?;
        let span = view.access(backing.shape, index, element)?;
        if let Some(value) = value {
            let bytes = state
                .buffers
                .get_mut(backing.id)?
                .1
                .get_mut(span)
                .ok_or(Fault::Capacity)?;
            state.budget.check(state.host)?;
            element
                .set(bytes, order, value)
                .map_err(|_| Fault::InvalidState)?;
            Ok(Action::Return(Value::Undefined))
        } else {
            let bytes = state
                .buffers
                .get(backing.id)?
                .1
                .get(span)
                .ok_or(Fault::Capacity)?;
            let numeric = element.get(bytes, order).map_err(|_| Fault::InvalidState)?;
            Ok(Action::Read(numeric))
        }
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
    if method == DataViewMethod::Constructor {
        let target = call.new_target.ok_or(Failure::Guest(ErrorKind::Type))?;
        let buffer = state.inputs().buffer(call.arg(0))?.object;
        return Ok(Action::Convert(
            Input::Offset(buffer, target, call.arg(2)),
            call.arg(1),
        ));
    }
    if call.new_target.is_some() {
        return Err(Failure::Guest(ErrorKind::Type));
    }
    let Value::Object(object) = call.receiver else {
        return Err(Failure::Guest(ErrorKind::Type));
    };
    let ObjectKind::DataView { buffer, view } = state.heap.kind(object)? else {
        return Err(Failure::Guest(ErrorKind::Type));
    };
    let (element, write) = match method {
        DataViewMethod::Buffer => return Ok(Action::Return(Value::Object(buffer))),
        DataViewMethod::ByteLength | DataViewMethod::ByteOffset => {
            let backing = state.inputs().buffer(Value::Object(buffer))?;
            // Both accessors return +0 for an out-of-bounds view (§25.3.4).
            let bounds = view.bounds(backing.shape).unwrap_or(0..0);
            let size = if method == DataViewMethod::ByteLength {
                bounds.len()
            } else {
                bounds.start
            };
            let length = Length::new(size).ok_or(Fault::Overflow)?;
            return Ok(Action::Return(Value::Number(length.number())));
        }
        DataViewMethod::GetInt8 => (ElementType::Int8, false),
        DataViewMethod::GetUint8 => (ElementType::Uint8, false),
        DataViewMethod::GetInt16 => (ElementType::Int16, false),
        DataViewMethod::GetUint16 => (ElementType::Uint16, false),
        DataViewMethod::GetInt32 => (ElementType::Int32, false),
        DataViewMethod::GetUint32 => (ElementType::Uint32, false),
        DataViewMethod::GetBigInt64 => (ElementType::BigInt64, false),
        DataViewMethod::GetBigUint64 => (ElementType::BigUint64, false),
        DataViewMethod::GetFloat16 => (ElementType::Float16, false),
        DataViewMethod::GetFloat32 => (ElementType::Float32, false),
        DataViewMethod::GetFloat64 => (ElementType::Float64, false),
        DataViewMethod::SetInt8 => (ElementType::Int8, true),
        DataViewMethod::SetUint8 => (ElementType::Uint8, true),
        DataViewMethod::SetInt16 => (ElementType::Int16, true),
        DataViewMethod::SetUint16 => (ElementType::Uint16, true),
        DataViewMethod::SetInt32 => (ElementType::Int32, true),
        DataViewMethod::SetUint32 => (ElementType::Uint32, true),
        DataViewMethod::SetBigInt64 => (ElementType::BigInt64, true),
        DataViewMethod::SetBigUint64 => (ElementType::BigUint64, true),
        DataViewMethod::SetFloat16 => (ElementType::Float16, true),
        DataViewMethod::SetFloat32 => (ElementType::Float32, true),
        DataViewMethod::SetFloat64 => (ElementType::Float64, true),
        DataViewMethod::Constructor => return Err(Fault::InvalidState.into()),
    };
    if write
        && state
            .inputs()
            .buffer(Value::Object(buffer))?
            .shape
            .is_immutable()
    {
        return Err(Failure::Guest(ErrorKind::Type));
    }
    let access = Access {
        object,
        element,
        endian: call.arg(if write { 2 } else { 1 }),
    };
    let operand = if write { Some(call.arg(1)) } else { None };
    Ok(Action::Convert(Input::Index(access, operand), call.arg(0)))
}

pub async fn begin<H>(
    state: &mut Views<'_, H>,
    method: DataViewMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    state.budget.charge(state.host, Resource::Fuel, 1)?;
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
    state.budget.charge(state.host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(value) => {
            state.heap.check_value(value)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(value)));
        }
    };
    match next.0 {
        Next::Prototype(plan, target) => {
            let Some(prototype) = jillclimb_constructor_prototype::finish(
                state.host,
                state.budget,
                state.heap,
                target,
                value,
                DEFAULT,
            )?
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
                return Ok(step.map_resume(|next| Resume(Next::Number(input, next))));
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
                    return Ok(step.map_resume(|next| Resume(Next::Number(input, next))));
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
                    Step::Invoke(step) => {
                        Ok(step.map_resume(|()| Resume(Next::Prototype(plan, target))))
                    }
                };
            }
        }
    }
}
