//! Resumable slicing of integer-indexed objects.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffer_span::{Overlap, Span};
use jillclimb_buffers::BufferHost;
use jillclimb_call::BuiltinStep::{Error, Return};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Call, CallStep, ErrorKind};
use jillclimb_heap::{HeapHost, ObjectKind};
use jillclimb_intrinsic::TypedArrayMethod;
use jillclimb_length::Length;
use jillclimb_policy::Fault;
use jillclimb_primitive::Hint;
use jillclimb_typed_species::Request;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::{Indexed, Views};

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
        views.budget.charge_fuel(views.host, 1).await?;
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
        pin!(range.advance(views, Bound::Start { end: call.arg(1) }, step)).await
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

impl Resume {
    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        match self.0 {
            Phase::Bound(range, bound, next) => {
                let step = pin!(jillclimb_primitive::resume(
                    views.host,
                    views.budget,
                    views.heap,
                    next,
                    result
                ))
                .await?;
                pin!(range.advance(views, bound, step)).await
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
    Bound(Capture, Bound, jillclimb_primitive::Resume),
    Construct(Option<CopyRange>, jillclimb_typed_species::Resume),
}

/// Keep the unconverted end argument only until the start has converted.
#[derive(Clone, Copy, Debug)]
enum Bound {
    Start { end: Value },
    End { first: usize },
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
        mut bound: Bound,
        mut step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let (first, end) = loop {
            views.budget.charge_fuel(views.host, 1).await?;
            let Complete(Return(value)) = step else {
                return Ok(step.map_resume(|next| Resume(Phase::Bound(self, bound, next))));
            };
            let index = match views.inputs().integer(value) {
                Ok(index) => self.length.clamped_index(index),
                Err(error) => return error.completion().map(Complete),
            };
            let end = match bound {
                Bound::Start { end } => end,
                Bound::End { first } => break (first, Some(index)),
            };
            if matches!(end, Value::Undefined) {
                break (index, None);
            }
            bound = Bound::End { first: index };
            step = pin!(jillclimb_primitive::begin(
                views.host,
                views.budget,
                views.heap,
                end,
                Hint::Number
            ))
            .await?;
        };
        let request = match self.method {
            Method::Subarray => self.subarray(&views.indexed(self.source)?, first, end),
            Method::Slice => {
                let count = end
                    .unwrap_or_else(|| self.length.get())
                    .saturating_sub(first);
                Length::new(count).map(Request::Length)
            }
        }
        .ok_or(Fault::Overflow)?;
        // The species minimum also bounds the later copy. Subarray never copies.
        let copy = match request {
            Request::Length(count) => Some(CopyRange {
                source: self.source,
                first,
                count,
            }),
            Request::Subarray { .. } => None,
        };
        let step = pin!(jillclimb_typed_species::begin(views, self.source, request)).await?;
        pin!(finish(views, copy, step)).await
    }

    fn subarray(self, source: &Indexed, first: usize, end: Option<usize>) -> Option<Request> {
        let (offset, count) = source
            .view
            .subarray_arguments(self.length.get(), first, end)
            .ok()?;
        let byte_offset = Length::new(offset)?;
        let length = match count {
            Some(n) => Some(Length::new(n)?),
            None => None,
        };
        Some(Request::Subarray {
            byte_offset,
            length,
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct CopyRange {
    source: ObjectId,
    first: usize,
    count: Length,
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
    if copy.count.get() == 0 {
        return Ok(done);
    }
    let Some(length) = views.length(copy.source)? else {
        return Ok(TYPE_ERROR);
    };
    let count = copy
        .count
        .get()
        .min(length.get().saturating_sub(copy.first));
    if count == 0 {
        return Ok(done);
    }
    let from = views.indexed(copy.source)?;
    let to = views.indexed(target)?;
    let source = Span::elements(
        from.backing.id,
        from.view,
        from.backing.shape,
        copy.first,
        count,
    )?;
    let target = Span::elements(to.backing.id, to.view, to.backing.shape, 0, count)?;
    pin!(target.copy_from(
        views.host,
        views.budget,
        views.buffers,
        source,
        Overlap::Forward
    ))
    .await?;
    Ok(done)
}
