//! Indexed traversal and callback semantics for arrays and typed arrays.
//! The caller decides which positions are present and obtains their live values.
#![no_std]
#![forbid(unsafe_code)]

use core::ops::Range;

use jillclimb_call::{Arguments, BuiltinStep, ErrorKind};
use jillclimb_coerce::to_boolean;
use jillclimb_heap::{Heap, HeapHost, IndexBound, ObjectKind};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub enum Visit {
    ForEach,
    Some,
    Every,
    Find,
    FindIndex,
    Reduce,
}

impl Visit {
    /// An omitted initial accumulator consumes the first element visited.
    /// An explicitly supplied undefined still invokes the callback.
    pub fn arguments(
        self,
        source: ObjectId,
        index: Length,
        value: Value,
        argument: &mut Option<Value>,
    ) -> Option<(Value, Arguments)> {
        let number = Value::Number(index.number());
        let object = Value::Object(source);
        let (receiver, args) = if matches!(self, Self::Reduce) {
            let Some(accumulator) = *argument else {
                *argument = Some(value);
                return None;
            };
            (
                Value::Undefined,
                Arguments::Four([accumulator, value, number, object]),
            )
        } else {
            (
                argument.unwrap_or(Value::Undefined),
                Arguments::Three([value, number, object]),
            )
        };
        Some((receiver, args))
    }

    /// Some means the operation has a final result. Find methods return
    /// the original element even if the callback has since replaced it.
    pub fn returned<H>(
        self,
        heap: &Heap<H>,
        index: Length,
        element: Value,
        result: Value,
        argument: &mut Option<Value>,
    ) -> Result<Option<Value>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(match self {
            Self::ForEach => None,
            Self::Reduce => {
                *argument = Some(result);
                None
            }
            Self::Find => to_boolean(heap, result)?.then_some(element),
            Self::FindIndex => to_boolean(heap, result)?.then_some(Value::Number(index.number())),
            Self::Some => to_boolean(heap, result)?.then_some(Value::Boolean(true)),
            Self::Every => (!to_boolean(heap, result)?).then_some(Value::Boolean(false)),
        })
    }

    pub const fn finish(self, argument: Option<Value>) -> BuiltinStep {
        let value = match self {
            Self::ForEach | Self::Find => Value::Undefined,
            Self::FindIndex => Value::Number(-1.0),
            Self::Some => Value::Boolean(false),
            Self::Every => Value::Boolean(true),
            Self::Reduce => {
                let Some(accumulator) = argument else {
                    return BuiltinStep::Error(ErrorKind::Type);
                };
                accumulator
            }
        };
        BuiltinStep::Return(value)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Indices {
    object: ObjectId,
    reverse: bool,
    start: usize,
    end: usize,
}

impl Indices {
    pub const fn new(object: ObjectId, length: Length, reverse: bool) -> Self {
        Self {
            object,
            reverse,
            start: 0,
            end: length.get(),
        }
    }

    pub const fn object(self) -> ObjectId {
        self.object
    }

    pub const fn remaining(self) -> usize {
        self.end.saturating_sub(self.start)
    }

    /// Take one position from the captured range. Values are read live,
    /// including after an intervening guest call.
    pub fn advance<E>(&mut self) -> Result<Option<Length>, Fault<E>> {
        if self.start == self.end {
            return Ok(None);
        }
        let index = if self.reverse {
            self.end = self.end.checked_sub(1).ok_or(Fault::InvalidState)?;
            self.end
        } else {
            let index = self.start;
            self.start = self.start.checked_add(1).ok_or(Fault::Overflow)?;
            index
        };
        Ok(Some(Length::new(index).ok_or(Fault::InvalidState)?))
    }

    /// Advance past a proven gap after an absent sparse read.
    pub fn skip_holes<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        holes: &mut Holes,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let range = holes.skip(
            host,
            budget,
            heap,
            self.object,
            self.start..self.end,
            self.reverse,
        )?;
        self.start = range.start;
        self.end = range.end;
        Ok(())
    }
}

/// Consecutive synchronous sparse misses. Discard this count when
/// encountering a value or suspending to run guest code.
#[derive(Default)]
pub struct Holes(usize);

impl Holes {
    /// Inspect live keys once the gap reaches the heap slot count, an
    /// upper bound on the receiver and prototype property lists combined.
    /// Remove only the leading gap in traversal order. Guest code may
    /// create any later index before the next read.
    pub fn skip<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        object: ObjectId,
        mut range: Range<usize>,
        reverse: bool,
    ) -> Result<Range<usize>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.0 = self.0.checked_add(1).ok_or(Fault::Overflow)?;
        if range.len() < self.0 {
            return Ok(range);
        }
        let mut remaining = heap.slot_count()?;
        if usize::try_from(remaining).map_err(|_| Fault::Overflow)? != self.0 {
            return Ok(range);
        }
        // Larger array-like ranges can contain non-index property names.
        let Ok(end) = u32::try_from(range.end) else {
            return Ok(range);
        };
        let start = u32::try_from(range.start).map_err(|_| Fault::InvalidState)?;
        let (bound, mut edge) = if reverse {
            (IndexBound::Before(end), start)
        } else {
            (IndexBound::From(start), end)
        };
        let mut next = Some(object);
        while let Some(object) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            remaining = remaining.checked_sub(1).ok_or(Fault::InvalidState)?;
            // An interposed proxy or virtual index can observe each Has.
            if !matches!(
                heap.kind(object)?,
                ObjectKind::Ordinary | ObjectKind::Array { .. }
            ) {
                return Ok(range);
            }
            let keys = heap.own_keys(host, budget, object)?;
            if let Some(index) = keys.stored_index(host, budget, heap, bound)? {
                edge = if reverse {
                    edge.max(index.checked_add(1).ok_or(Fault::Overflow)?)
                } else {
                    edge.min(index)
                };
            }
            next = heap.prototype(object)?;
        }
        budget.check(host)?;
        let edge = usize::try_from(edge).map_err(|_| Fault::Overflow)?;
        if reverse {
            range.end = edge;
        } else {
            range.start = edge;
        }
        Ok(range)
    }
}
