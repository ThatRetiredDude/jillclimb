//! ECMAScript buffer view constructors and methods.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_binary::Numeric;
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{ArrayMethod, Builtin, TypedArrayMethod};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault};
use jillclimb_typed_create::Creation;
use jillclimb_typed_index::Index;
use jillclimb_typed_write::{Target, Update};
use jillclimb_value::Value;
use jillclimb_view_access::Views;

enum Action<'a> {
    Name(&'static str),
    Update(Update<'a>),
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
        return jillclimb_typed_iterator::handles_next(heap, receiver);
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
    budget.charge_fuel(host, 1).await?;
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
        return pin!(jillclimb_typed_iterator::create(&mut state, op, call)).await;
    }
    if method == Builtin::Array(ArrayMethod::Next) {
        return pin!(jillclimb_typed_iterator::next(&mut state, call))
            .await?
            .ok_or(Fault::InvalidState);
    }
    if let Builtin::DataView(method) = method {
        return direct(pin!(jillclimb_data_builtin::begin(&mut state, method, call)).await?);
    }
    let Builtin::TypedArray(method) = method else {
        return Err(Fault::InvalidState);
    };
    if let Some(op) = jillclimb_typed_slice::Method::select(method) {
        return direct(pin!(op.begin(&mut state, call)).await?);
    }
    if let Some(edit) = jillclimb_typed_mutation::Method::select(method) {
        return direct(pin!(edit.begin(&mut state, call)).await?);
    }
    if let Some(method) = jillclimb_uint8_builtin::Method::parse(method) {
        return direct(pin!(jillclimb_uint8_builtin::begin(&mut state, method, call)).await?);
    }
    let value = match typed(&mut state, method, call) {
        Err(error) => return error.completion(),
        Ok(Action::Return(value)) => value,
        Ok(Action::Name(name)) => {
            let id = pin!(jillclimb_coerce::ascii_string(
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
    if let Some(element) = jillclimb_typed_create::element(method) {
        return Ok(Action::Typed(jillclimb_typed_create::construct(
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
        return Ok(Action::Typed(jillclimb_typed_create::factory(
            state, method, call,
        )?));
    }
    if method == TypedArrayMethod::ToStringTag {
        if let Value::Object(id) = call.receiver
            && let ObjectKind::TypedArray { view, .. } = state.heap.kind(id)?
        {
            let constructor = jillclimb_typed_create::constructor(view.element());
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
    if method == TypedArrayMethod::Reverse {
        let (target, _) = Target::new(state, object)?.ok_or(Failure::Guest(ErrorKind::Type))?;
        return Ok(Action::Update(Update::Reverse(target)));
    }
    if method == TypedArrayMethod::ToReversed {
        return Ok(Action::Typed(Creation::reverse(state, object)?));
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
    if let Some(method) = jillclimb_typed_methods::Search::select(method) {
        return Ok(Action::Return(jillclimb_typed_methods::search(
            state, indexed, object, method, call,
        )?));
    }
    if method == TypedArrayMethod::With {
        return Ok(Action::Typed(jillclimb_typed_methods::replace(
            state, indexed, object, call,
        )?));
    }
    // TODO(anp) dispatch remaining prototype methods and guest callbacks.
    Err(Fault::Unsupported.into())
}

/// Direct callers have no callback stack. The VM enters resumable
/// handlers through the dispatch that saves their pending steps.
const fn direct<E, R>(step: CallStep<R>) -> Result<BuiltinStep, Fault<E>>
where
    R: Copy,
{
    let CallStep::Complete(done) = step else {
        return Err(Fault::Unsupported);
    };
    Ok(done)
}
