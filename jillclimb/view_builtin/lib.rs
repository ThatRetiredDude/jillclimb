//! ECMAScript buffer view constructors and methods.
#![no_std]
#![forbid(unsafe_code)]

use bigint_store::{BigIntHost, BigInts};
use binary::{ByteOrder, ElementType, Numeric};
use buffer_builtin::Failure;
use buffers::{BufferHost, Buffers};
use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Builtin, DataViewMethod, Intrinsic};
use length::Length;
use policy::{Budget, Fault, Resource};
use to_object::get_prototype_from_constructor;
use typed_array::DataView;
use value::{ObjectId, Value};
use view_access::Views;

enum Action {
    Return(Value),
    Read(Numeric),
    Create {
        prototype: ObjectId,
        buffer: ObjectId,
        view: DataView,
    },
}

/// The calling VM validates handles and checks constructibility.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    buffers: &mut Buffers<H>,
    integers: &mut BigInts<H>,
    method: Builtin,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let mut state = Views {
        host,
        budget,
        heap,
        buffers,
        integers,
    };
    let Builtin::DataView(method) = method else {
        // TODO(anp) route concrete typed array methods here.
        return Err(Fault::Unsupported);
    };
    let value = match data_view(&mut state, method, call) {
        Err(error) => return error.completion(),
        Ok(Action::Return(value)) => value,
        Ok(Action::Read(numeric)) => state.value(numeric).await?,
        Ok(Action::Create {
            prototype,
            buffer,
            view,
        }) => {
            state.heap.reserve(host, state.budget, 1, 0).await?;
            let object = state.heap.create_object(
                host,
                state.budget,
                ObjectKind::DataView { buffer, view },
                Some(prototype),
            )?;
            Value::Object(object)
        }
    };
    Ok(BuiltinStep::Return(value))
}

fn data_view<H>(
    state: &mut Views<'_, H>,
    method: DataViewMethod,
    call: Call<'_>,
) -> Result<Action, Failure<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    if method == DataViewMethod::Constructor {
        let target = call.new_target.ok_or(Failure::Guest(ErrorKind::Type))?;
        let mut input = state.inputs();
        let backing = input.buffer(call.arg(0))?;
        let offset = input.index(call.arg(1))?;
        // Check detachment and offset before coercing the length.
        let tracking = DataView::new(backing.shape, offset, None)?;
        let view = match input.optional_index(call.arg(2))? {
            Some(length) => DataView::new(backing.shape, offset, Some(length))?,
            None => tracking,
        };
        // Constructor property lookup cannot run guest code in this path.
        let prototype = get_prototype_from_constructor(
            input.host,
            input.budget,
            input.heap,
            target,
            Intrinsic::DataViewPrototype,
        )?;
        return Ok(Action::Create {
            prototype,
            buffer: backing.object,
            view,
        });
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
    let backing = state.inputs().buffer(Value::Object(buffer))?;
    let (element, write) = match method {
        DataViewMethod::Buffer => return Ok(Action::Return(Value::Object(buffer))),
        DataViewMethod::ByteLength | DataViewMethod::ByteOffset => {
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
    let index = state.inputs().index(call.arg(0))?;
    let numeric = if write {
        Some(state.numeric(element, call.arg(1))?)
    } else {
        None
    };
    let little_endian = call.arg(if write { 2 } else { 1 });
    let order = if element.size() == 1 || coerce::to_boolean(state.heap, little_endian)? {
        ByteOrder::Little
    } else {
        ByteOrder::Big
    };
    let span = view.access(backing.shape, index, element)?;
    if let Some(value) = numeric {
        let bytes = state
            .buffers
            .get_mut(backing.id)?
            .1
            .get_mut(span)
            .ok_or(Fault::Capacity)?;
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
