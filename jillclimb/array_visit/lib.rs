//! Shared callback semantics for arrays and typed arrays. The caller
//! decides which positions are present and obtains their live values.
#![no_std]
#![forbid(unsafe_code)]

use call::{Arguments, BuiltinStep, ErrorKind};
use coerce::to_boolean;
use heap::{Heap, HeapHost, ObjectKind};
use length::Length;
use policy::{Budget, Fault, Resource};
use value::{ObjectId, Value};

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

    /// Only consecutive, synchronous sparse misses can skip a range.
    /// Inspect live keys once the gap reaches the heap slot count, an
    /// upper bound on the target and prototype property lists combined.
    pub fn skip_holes<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        misses: usize,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if self.reverse || self.remaining() < misses {
            return Ok(());
        }
        let mut remaining = heap.slot_count()?;
        if usize::try_from(remaining).map_err(|_| Fault::Overflow)? != misses {
            return Ok(());
        }
        // Larger array-like ranges can contain non-index property names.
        let Ok(mut first) = u32::try_from(self.end) else {
            return Ok(());
        };
        let from = u32::try_from(self.start).map_err(|_| Fault::InvalidState)?;
        let mut next = Some(self.object);
        while let Some(object) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            remaining = remaining.checked_sub(1).ok_or(Fault::InvalidState)?;
            // An interposed proxy or virtual index can observe each Has.
            if !matches!(
                heap.kind(object)?,
                ObjectKind::Ordinary | ObjectKind::Array { .. }
            ) {
                return Ok(());
            }
            let keys = heap.own_keys(host, budget, object)?;
            if let Some(index) = keys.stored_index_from(host, budget, heap, from)? {
                first = first.min(index);
            }
            next = heap.prototype(object)?;
        }
        budget.check(host)?;
        self.start = usize::try_from(first).map_err(|_| Fault::Overflow)?;
        Ok(())
    }
}
