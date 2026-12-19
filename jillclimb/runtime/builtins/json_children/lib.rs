//! JSON traversal captures an array length or ordered property names.
//! Access to the corresponding values remains live until each visit.
#![no_std]

use core::ops::Range;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_json_output::{Children, Frame, Key, Member, Source};
use jillclimb_json_work::{Entry, JsonHost, Work};
use jillclimb_own_properties::Properties;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, PropertyKey, Value};

pub enum Step {
    Ready(Children),
    Invoke(CallStep<Resume>),
}

impl Step {
    fn length(step: jillclimb_array_length::Step) -> Self {
        match step {
            jillclimb_array_length::Step::Length(length) => Self::Ready(Children::Indexed {
                source: Source::Elements,
                next: 0,
                end: length.get(),
            }),
            jillclimb_array_length::Step::Invoke(step) => {
                Self::Invoke(step.map_resume(Resume::Length))
            }
        }
    }

    fn names<H>(
        heap: &mut Heap<H>,
        step: CallStep<jillclimb_own_properties::Resume>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let CallStep::Complete(BuiltinStep::Return(value)) = step {
            // This dense private array came directly from the original
            // enumerable-key operation. No guest iterator is consulted.
            let array = jillclimb_key_list::Array::new(heap, value)?;
            Ok(Self::Ready(Children::Captured(array)))
        } else {
            Ok(Self::Invoke(step.map_resume(Resume::Names)))
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Length(jillclimb_array_length::Resume),
    Names(jillclimb_own_properties::Resume),
}

impl Resume {
    /// Release any live enumeration when a terminal fault prevents
    /// returning its next internal call to the VM.
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Self::Names(next) = self {
            next.abandon(budget, heap)?;
        }
        Ok(())
    }
}

/// A child cannot be the synthetic root. Its holder is the
/// container that owns the enumeration.
pub enum Child {
    Element(usize),
    Property(Key),
}

impl Child {
    pub fn of(self, frame: &Frame) -> Option<Member> {
        match self {
            Self::Element(index) => Some(Member::Element(frame.object, index)),
            Self::Property(key) => frame.property(key),
        }
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    object: ObjectId,
    list: Option<Range<usize>>,
) -> Result<Step, Fault<H::Error>>
where
    H: JsonHost,
{
    let kind = heap.kind(object)?;
    if let ObjectKind::Array { length, .. } = kind {
        return Ok(Step::Ready(Children::Indexed {
            source: Source::Elements,
            next: 0,
            end: usize::try_from(length).map_err(|_| Fault::Overflow)?,
        }));
    }
    if matches!(kind, ObjectKind::Proxy { .. }) {
        match jillclimb_array_like::is_array(host, budget, heap, Value::Object(object))? {
            None => {
                return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Error(
                    ErrorKind::Type,
                ))));
            }
            Some(true) => {
                let step = pin!(jillclimb_array_length::begin(host, budget, heap, object)).await?;
                return Ok(Step::length(step));
            }
            Some(false) => {}
        }
    }
    let names = if let Some(list) = list {
        list
    } else if jillclimb_descriptor_value::requires_dispatch(kind) {
        let step = pin!(jillclimb_own_properties::begin(
            host,
            budget,
            heap,
            Value::Object(object),
            Properties::Keys
        ))
        .await?;
        return Step::names(heap, step);
    } else {
        pin!(work.names(host, budget, heap, object)).await?
    };
    Ok(Step::Ready(Children::Indexed {
        source: Source::Names,
        next: names.start,
        end: names.end,
    }))
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    state: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    match state {
        Resume::Length(next) => {
            let step = pin!(jillclimb_array_length::resume(
                host, budget, heap, next, result
            ))
            .await?;
            Ok(Step::length(step))
        }
        Resume::Names(next) => {
            let step = pin!(jillclimb_own_properties::resume(
                host, budget, heap, next, result
            ))
            .await?;
            Step::names(heap, step)
        }
    }
}

/// Advance one captured index or key. Reading the corresponding property
/// can invoke guest code, so the caller saves this cursor before the read.
pub fn member<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    work: &Work<H>,
    cursor: &mut Children,
) -> Result<Option<Child>, Fault<H::Error>>
where
    H: JsonHost,
{
    let member = match cursor {
        Children::Indexed { source, next, end } => {
            if *next >= *end {
                return Ok(None);
            }
            let member = match source {
                Source::Elements => Child::Element(*next),
                Source::Names => {
                    let Entry::Key(key) = work.read(*next)? else {
                        return Err(Fault::InvalidState);
                    };
                    Child::Property(key)
                }
            };
            *next = next.checked_add(1).ok_or(Fault::Overflow)?;
            member
        }
        Children::Captured(array) => match array.next(host, budget, heap)? {
            Some(PropertyKey::String(id)) => Child::Property(Key::Name(id)),
            Some(PropertyKey::Symbol(_)) => return Err(Fault::InvalidState),
            None => return Ok(None),
        },
    };
    Ok(Some(member))
}
