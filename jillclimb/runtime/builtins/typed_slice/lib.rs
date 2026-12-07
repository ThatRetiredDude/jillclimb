//! Resumable slicing of integer-indexed objects.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_call::BuiltinStep::{Error, Return};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Call, CallStep, ErrorKind};
use jillclimb_heap::{HeapHost, ObjectKind};
use jillclimb_intrinsic::TypedArrayMethod;
use jillclimb_length::Length;
use jillclimb_policy::{Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_typed_species::Request;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::{Indexed, ORDER, Views};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Method {
    Slice,
    Subarray,
}

impl Method {
    pub const fn select(method: TypedArrayMethod) -> Option<Self> {
        if matches!(method, TypedArrayMethod::Slice) {
            Some(Self::Slice)
        } else if matches!(method, TypedArrayMethod::Subarray) {
            Some(Self::Subarray)
        } else {
            None
        }
    }

    pub async fn begin<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.budget.charge(views.host, Resource::Fuel, 1)?;
        let Value::Object(source) = call.receiver else {
            return Ok(TYPE_ERROR);
        };
        if !matches!(views.heap.kind(source)?, ObjectKind::TypedArray { .. })
            || call.new_target.is_some()
        {
            return Ok(TYPE_ERROR);
        }
        let length = match views.length(source)? {
            Some(length) => length,
            None if self == Self::Subarray => Length::from_number(0.0),
            None => return Ok(TYPE_ERROR),
        };
        let range = Capture {
            source,
            method: self,
            length,
        };
        let step = pin!(jillclimb_primitive::begin(
            views.host,
            views.budget,
            views.heap,
            call.arg(0),
            Hint::Number
        ))
        .await?;
        pin!(range.advance(views, call, None, step)).await
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

impl Resume {
    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        match self.0 {
            Phase::Bound(range, first, next) => {
                let step = pin!(jillclimb_primitive::resume(
                    views.host,
                    views.budget,
                    views.heap,
                    next,
                    result
                ))
                .await?;
                pin!(range.advance(views, call, first, step)).await
            }
            Phase::Construct(copy, next) => {
                let step = pin!(next.resume(views, result)).await?;
                pin!(finish(views, copy, step)).await
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Bound(Capture, Option<usize>, jillclimb_primitive::Resume),
    Construct(Option<CopyRange>, jillclimb_typed_species::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Capture {
    source: ObjectId,
    method: Method,
    length: Length,
}

impl Capture {
    async fn advance<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        mut first: Option<usize>,
        mut step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let (first, end) = loop {
            views.budget.charge(views.host, Resource::Fuel, 1)?;
            let Complete(Return(value)) = step else {
                return Ok(step.map_resume(|next| Resume(Phase::Bound(self, first, next))));
            };
            let index = match views.inputs().integer(value) {
                Ok(index) => self.length.clamped_index(index),
                Err(error) => return Ok(Complete(error.completion()?)),
            };
            if let Some(first) = first {
                break (first, Some(index));
            }
            let end = call.arg(1);
            if matches!(end, Value::Undefined) {
                break (index, None);
            }
            first = Some(index);
            step = pin!(jillclimb_primitive::begin(
                views.host,
                views.budget,
                views.heap,
                end,
                Hint::Number
            ))
            .await?;
        };
        let (request, copy) = match self.method {
            Method::Subarray => {
                let view = views.indexed(self.source)?.view;
                let (offset, count) = view
                    .subarray_arguments(self.length.get(), first, end)
                    .map_err(|_| Fault::Overflow)?;
                let byte_offset = Length::new(offset).ok_or(Fault::Overflow)?;
                let length = if let Some(n) = count {
                    Some(Length::new(n).ok_or(Fault::Overflow)?)
                } else {
                    None
                };
                (
                    Request::Subarray {
                        byte_offset,
                        length,
                    },
                    None,
                )
            }
            Method::Slice => {
                let count = end
                    .unwrap_or_else(|| self.length.get())
                    .saturating_sub(first);
                let length = Length::new(count).ok_or(Fault::Overflow)?;
                let copy = CopyRange {
                    source: self.source,
                    first,
                    count,
                };
                (Request::Length(length), Some(copy))
            }
        };
        let step = pin!(jillclimb_typed_species::begin(views, self.source, request)).await?;
        pin!(finish(views, copy, step)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct CopyRange {
    source: ObjectId,
    first: usize,
    count: usize,
}

async fn finish<H>(
    views: &mut Views<'_, H>,
    copy: Option<CopyRange>,
    step: CallStep<jillclimb_typed_species::Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let Complete(Return(Value::Object(target))) = step else {
        return Ok(step.map_resume(|next| Resume(Phase::Construct(copy, next))));
    };
    let done = Complete(Return(Value::Object(target)));
    let Some(copy) = copy else { return Ok(done) };
    if copy.count == 0 {
        return Ok(done);
    }
    let Some(length) = views.length(copy.source)? else {
        return Ok(TYPE_ERROR);
    };
    let count = copy.count.min(length.get().saturating_sub(copy.first));
    if count == 0 {
        return Ok(done);
    }
    let from = views.indexed(copy.source)?;
    let to = views.indexed(target)?;
    let host = views.host;
    pin!(views.buffers.update(
        host,
        views.budget,
        to.backing.id,
        |buffers, bytes, budget| {
            let original = buffers.get(from.backing.id)?.1;
            for i in 0..count {
                budget.charge(host, Resource::Fuel, 1)?;
                let index = copy.first.checked_add(i).ok_or(Fault::Overflow)?;
                transfer(original, bytes, from, index, to, i)?;
            }
            Ok(())
        }
    ))
    .await?;
    Ok(done)
}

/// In a slice the custom result may alias the source. Read each element
/// after the preceding write. Equal element kinds have aligned offsets, so
/// a whole raw element gives the specified forward byte order even on overlap.
fn transfer<E>(
    original: &[u8],
    bytes: &mut [u8],
    from: Indexed,
    index: usize,
    to: Indexed,
    dest: usize,
) -> Result<(), Fault<E>> {
    let source = from
        .view
        .index(from.backing.shape, index)
        .ok_or(Fault::InvalidState)?;
    let target = to
        .view
        .index(to.backing.shape, dest)
        .ok_or(Fault::InvalidState)?;
    let data = if from.backing.id == to.backing.id {
        &*bytes
    } else {
        original
    };
    let raw = data.get(source).ok_or(Fault::Capacity)?;
    let element = from.view.element();
    let output = to.view.element();
    if element == output {
        // Preserve NaN payloads, including signalling encodings.
        let mut storage = [0; 8];
        let saved = storage.get_mut(..raw.len()).ok_or(Fault::InvalidState)?;
        saved.copy_from_slice(raw);
        let slot = bytes.get_mut(target).ok_or(Fault::Capacity)?;
        if slot.len() != saved.len() {
            return Err(Fault::InvalidState);
        }
        slot.copy_from_slice(saved);
    } else {
        let value = element.get(raw, ORDER).map_err(|_| Fault::InvalidState)?;
        let slot = bytes.get_mut(target).ok_or(Fault::Capacity)?;
        output
            .set(slot, ORDER, value)
            .map_err(|_| Fault::InvalidState)?;
    }
    Ok(())
}
