//! ECMAScript buffer view constructors and methods.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint_store::{BigIntHost, BigInts};
use binary::Numeric;
use buffer_builtin::Failure;
use buffers::{BufferHost, Buffers};
use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{ArrayMethod, Builtin, TypedArrayMethod};
use length::Length;
use policy::{Budget, Fault, Resource};
use typed_create::Creation;
use typed_index::Index;
use typed_write::Update;
use value::Value;
use view_access::Views;

enum Action<'a> {
    Name(&'static str),
    Update(Update<'a>),
    Codec(uint8_builtin::Plan),
    Typed(Creation<'a>),
    Return(Value),
    Read(Numeric),
}

/// Select operations that need the realm's buffer store. Array iterators
/// share one next method even when the source is a typed array.
pub fn handles<H>(heap: &Heap<H>, method: Builtin, receiver: Value) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    if method == Builtin::Array(ArrayMethod::Next) {
        return typed_iterator::handles_next(heap, receiver);
    }
    Ok(matches!(
        method,
        Builtin::ArrayBuffer(_)
            | Builtin::SharedArrayBuffer(_)
            | Builtin::DataView(_)
            | Builtin::TypedArray(_)
    ))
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
    if let Builtin::TypedArray(
        op @ (TypedArrayMethod::Entries | TypedArrayMethod::Keys | TypedArrayMethod::Values),
    ) = method
    {
        return pin!(typed_iterator::create(&mut state, op, call)).await;
    }
    if method == Builtin::Array(ArrayMethod::Next) {
        return pin!(typed_iterator::next(&mut state, call))
            .await?
            .ok_or(Fault::InvalidState);
    }
    if let Builtin::DataView(method) = method {
        let step = pin!(data_builtin::begin(&mut state, method, call)).await?;
        let CallStep::Complete(done) = step else {
            // Direct callers have no callback stack. The VM enters data_builtin directly.
            return Err(Fault::Unsupported);
        };
        return Ok(done);
    }
    let Builtin::TypedArray(method) = method else {
        return Err(Fault::InvalidState);
    };
    if let Some(op) = typed_slice::Method::select(method) {
        let step = pin!(op.begin(&mut state, call)).await?;
        let CallStep::Complete(done) = step else {
            return Err(Fault::Unsupported);
        };
        return Ok(done);
    }
    let value = match typed(&mut state, method, call) {
        Err(error) => return error.completion(),
        Ok(Action::Return(value)) => value,
        Ok(Action::Name(name)) => {
            let id = pin!(coerce::ascii_string(
                host,
                state.budget,
                state.heap,
                name.as_bytes()
            ))
            .await?;
            Value::String(id)
        }
        Ok(Action::Update(plan)) => match pin!(plan.finish(&mut state)).await {
            Ok(value) => value,
            Err(error) => return error.completion(),
        },
        Ok(Action::Codec(plan)) => match pin!(plan.finish(&mut state)).await {
            Ok(value) => value,
            Err(error) => return error.completion(),
        },
        Ok(Action::Typed(plan)) => match pin!(plan.finish(&mut state)).await {
            Ok(object) => Value::Object(object),
            Err(error) => return error.completion(),
        },
        Ok(Action::Read(numeric)) => pin!(state.value(numeric)).await?,
    };
    Ok(BuiltinStep::Return(value))
}

fn typed<'a, H>(
    state: &mut Views<'_, H>,
    method: TypedArrayMethod,
    call: Call<'a>,
) -> Result<Action<'a>, Failure<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    if let Some(element) = typed_create::element(method) {
        return Ok(Action::Typed(typed_create::construct(
            state, element, call,
        )?));
    }
    if call.new_target.is_some() || method == TypedArrayMethod::Constructor {
        return Err(Failure::Guest(ErrorKind::Type));
    }
    if method == TypedArrayMethod::Species {
        return Ok(Action::Return(call.receiver));
    }
    if matches!(method, TypedArrayMethod::From | TypedArrayMethod::Of) {
        return Ok(Action::Typed(typed_create::factory(state, method, call)?));
    }
    if let Some(plan) = uint8_builtin::Plan::prepare(state, method, call)? {
        return Ok(Action::Codec(plan));
    }
    if method == TypedArrayMethod::ToStringTag {
        if let Value::Object(id) = call.receiver
            && let ObjectKind::TypedArray { view, .. } = state.heap.kind(id)?
        {
            let constructor = typed_create::constructor(view.element());
            return Ok(Action::Name(constructor.definition().name));
        }
        return Ok(Action::Return(Value::Undefined));
    }
    let Value::Object(object) = call.receiver else {
        return Err(Failure::Guest(ErrorKind::Type));
    };
    if !matches!(state.heap.kind(object)?, ObjectKind::TypedArray { .. }) {
        return Err(Failure::Guest(ErrorKind::Type));
    }
    let indexed = state.indexed(object)?;
    let shape = indexed.backing.shape;
    if method == TypedArrayMethod::Buffer {
        return Ok(Action::Return(Value::Object(indexed.backing.object)));
    }
    if matches!(
        method,
        TypedArrayMethod::Length | TypedArrayMethod::ByteLength | TypedArrayMethod::ByteOffset
    ) {
        let range = indexed.view.bounds(shape).unwrap_or(0..0);
        let n = if method == TypedArrayMethod::Length {
            indexed.view.length(shape)
        } else if method == TypedArrayMethod::ByteLength {
            range.len()
        } else {
            range.start
        };
        let value = Length::new(n).ok_or(Fault::Overflow)?.number();
        return Ok(Action::Return(Value::Number(value)));
    }
    if method == TypedArrayMethod::At {
        indexed.view.bounds(shape)?;
        let length = Length::new(indexed.view.length(shape)).ok_or(Fault::Overflow)?;
        let i = state.inputs().integer(call.arg(0))?;
        if let Some(i) = length.relative_index(i)
            && let Some(numeric) = state.read(object, Index::At(i))?
        {
            return Ok(Action::Read(numeric));
        }
        return Ok(Action::Return(Value::Undefined));
    }
    if matches!(
        method,
        TypedArrayMethod::Includes | TypedArrayMethod::IndexOf | TypedArrayMethod::LastIndexOf
    ) {
        return Ok(Action::Return(typed_methods::search(
            state, indexed, object, method, call,
        )?));
    }
    if matches!(
        method,
        TypedArrayMethod::ToReversed | TypedArrayMethod::With
    ) {
        return Ok(Action::Typed(typed_methods::copy(
            state, indexed, object, method, call,
        )?));
    }
    if matches!(
        method,
        TypedArrayMethod::Set
            | TypedArrayMethod::CopyWithin
            | TypedArrayMethod::Fill
            | TypedArrayMethod::Reverse
    ) {
        return Ok(Action::Update(Update::prepare(
            state, indexed, method, call,
        )?));
    }
    // TODO(anp) dispatch remaining prototype methods and guest callbacks.
    Err(Fault::Unsupported.into())
}
