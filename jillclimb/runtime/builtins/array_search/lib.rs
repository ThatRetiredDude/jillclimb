//! Resumable indexed Array searches over array-like receivers.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_array_read::Mode;
use jillclimb_array_visit::Holes;
use jillclimb_binary::to_integer_saturating;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_value::Value;

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));
type Step = CallStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Search, jillclimb_array_length::Resume),
    Index(Search, Length, jillclimb_primitive::Resume),
    Element(Cursor, jillclimb_array_read::Resume),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Method {
    At,
    Includes,
    IndexOf,
    LastIndexOf,
}

impl Method {
    const fn absent(self) -> Step {
        returned(match self {
            Self::At => Value::Undefined,
            Self::Includes => Value::Boolean(false),
            Self::IndexOf | Self::LastIndexOf => Value::Number(-1.0),
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Search {
    receiver: Receiver,
    method: Method,
}

impl Search {
    async fn length<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        step: jillclimb_array_length::Step,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = match step {
            jillclimb_array_length::Step::Length(n) => n,
            jillclimb_array_length::Step::Invoke(next) => {
                return Ok(next.map_resume(|next| Resume(Phase::Length(self, next))));
            }
        };
        // at converts its argument even with an empty receiver. The
        // other searches return before converting fromIndex in that case.
        if length.get() == 0 && self.method != Method::At {
            return Ok(self.method.absent());
        }
        let index = match self.method {
            Method::At => call.arg(0),
            Method::LastIndexOf if call.args.len() < 2 => Value::Number(length.number()),
            Method::Includes | Method::IndexOf | Method::LastIndexOf => call.arg(1),
        };
        let step = pin!(jillclimb_primitive::begin(
            host,
            budget,
            heap,
            index,
            Hint::Number
        ))
        .await?;
        pin!(self.index(host, budget, heap, call, length, step)).await
    }

    async fn index<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        length: Length,
        step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(step.map_resume(|next| Resume(Phase::Index(self, length, next))));
        };
        let Some(number) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
            return Ok(TYPE_ERROR);
        };
        let index = to_integer_saturating(number);
        let next = match self.method {
            Method::At => length.relative_index(index),
            Method::Includes | Method::IndexOf => Some(length.clamped_index(index)),
            Method::LastIndexOf => length.last_index(index),
        };
        let cursor = Cursor {
            search: self,
            length,
            next,
        };
        pin!(cursor.scan(host, budget, heap, call.arg(0), None)).await
    }
}

#[derive(Clone, Copy, Debug)]
struct Cursor {
    search: Search,
    length: Length,
    next: Option<usize>,
}

impl Cursor {
    async fn scan<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        needle: Value,
        mut result: Option<(jillclimb_array_read::Resume, Value)>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let method = self.search.method;
        let mode = match method {
            Method::At | Method::Includes => Mode::Dense,
            Method::IndexOf | Method::LastIndexOf => Mode::Sparse,
        };
        let reverse = method == Method::LastIndexOf;
        let mut holes = Holes::default();
        while let Some(index) = self.next
            && index < self.length.get()
        {
            budget.charge(host, Resource::Fuel, 1)?;
            let receiver = &mut self.search.receiver;
            let step = if let Some((next, value)) = result.take() {
                pin!(next.received(host, budget, heap, receiver, index, value)).await?
            } else {
                pin!(jillclimb_array_read::of(
                    host, budget, heap, receiver, index, mode
                ))
                .await?
            };
            let value = match step {
                jillclimb_array_read::Step::Absent => None,
                jillclimb_array_read::Step::Value(value) => Some(value),
                jillclimb_array_read::Step::Invoke(step) => {
                    return Ok(step.map_resume(|r| Resume(Phase::Element(self, r))));
                }
            };
            match method {
                Method::At => return Ok(returned(value.unwrap_or(Value::Undefined))),
                Method::Includes => {
                    if value.unwrap_or(Value::Undefined).same_value_zero(needle) {
                        return Ok(returned(Value::Boolean(true)));
                    }
                }
                Method::IndexOf | Method::LastIndexOf => {
                    if value == Some(needle) {
                        let index = Length::new(index).ok_or(Fault::InvalidState)?;
                        return Ok(returned(Value::Number(index.number())));
                    }
                }
            }
            let mut remaining = if reverse {
                0..index
            } else {
                index.checked_add(1).ok_or(Fault::Overflow)?..self.length.get()
            };
            if value.is_none()
                && let Value::Object(object) = receiver.value()
            {
                // Searches charge one unit per logical position even when
                // a single metered key walk proves many positions absent.
                let before = remaining.len();
                remaining = holes.skip(host, budget, heap, object, remaining, reverse)?;
                let skipped = before
                    .checked_sub(remaining.len())
                    .ok_or(Fault::InvalidState)?;
                if skipped != 0 {
                    budget.charge(host, Resource::Fuel, skipped)?;
                }
            } else {
                holes = Holes::default();
            }
            self.next = if reverse {
                remaining.next_back()
            } else {
                remaining.next()
            };
        }
        Ok(method.absent())
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(mut receiver) = Receiver::new(call.receiver) else {
        return Ok(TYPE_ERROR);
    };
    let step = pin!(jillclimb_array_length::of(
        host,
        budget,
        heap,
        &mut receiver
    ))
    .await?;
    pin!(Search { receiver, method }.length(host, budget, heap, call, step)).await
}

/// The enclosing native frame propagates throws without a resumption.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    call: Call<'_>,
    value: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    match resume.0 {
        Phase::Length(search, next) => {
            let step = pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(search.length(host, budget, heap, call, step)).await
        }
        Phase::Index(search, length, next) => {
            let step = pin!(jillclimb_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(search.index(host, budget, heap, call, length, step)).await
        }
        Phase::Element(cursor, next) => {
            pin!(cursor.scan(host, budget, heap, call.arg(0), Some((next, value)))).await
        }
    }
}

const fn returned(value: Value) -> Step {
    Step::Complete(BuiltinStep::Return(value))
}
