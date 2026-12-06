//! Call a guest replacer over a sequence of immutable native matches.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, CallStep, Source, WorkStep};
use coerce::Text;
use heap::{Heap, HeapHost};
use policy::{Budget, Fault, Resource};
use regexp_exec::{MatchHost, MatchStack};
use regexp_history::Tracking;
use regexp_instance::PatternSource;
use regexp_replace::Sequence;
use regexp_result::Captures;
use regexp_steps::Op;
use regexp_substitute::{Replacement, Subject};
use value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    cursor: Cursor,
    after: After,
}

#[derive(Clone, Copy, Debug)]
enum After {
    Prepared,
    Called,
    Text(regexp_steps::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Cursor {
    sequence: Sequence,
    callee: ObjectId,
    input: Value,
    filled: usize,
}

impl Cursor {
    fn records<E>(&self) -> Result<usize, Fault<E>> {
        self.sequence.count.checked_mul(3).ok_or(Fault::Overflow)
    }

    /// Materialize only arguments about to enter guest code. Even if a
    /// previous callback changed the instance, use the frozen source
    /// and next index. Never overwrite writes made by a callback.
    async fn invoke<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + MatchHost,
    {
        let first = self.records()?;
        let (records, args) = registers
            .split_at_mut_checked(first)
            .ok_or(Fault::Capacity)?;
        let record = records
            .get_mut(self.filled..)
            .and_then(<[Value]>::first_chunk_mut::<3>)
            .ok_or(Fault::InvalidState)?;
        let sequence = &mut self.sequence;
        let original =
            PatternSource::new(heap.string(sequence.source)?, heap.string(sequence.flags)?)
                .ok_or(Fault::InvalidState)?;
        let mut history = None;
        let batch = {
            let (mut slots, mut live) = pin!(original.reserve(host, budget)).await?;
            let pattern = original
                .parse(host, &mut live, slots.as_mut())?
                .ok_or(Fault::InvalidState)?;
            let text = Text::new(self.input)?.ok_or(Fault::InvalidState)?;
            let input = text.units(heap.strings()?)?;
            let mut stack = MatchStack::empty();
            // All exec calls precede the first replacer. Replay the final
            // success under the same budget so guest frames need not retain
            // an extra array of captures. Later callbacks preserve re-entry.
            let replay = self.filled == 0 && sequence.count > 1;
            let start = if replay {
                usize::try_from(sequence.last_match).map_err(|_| Fault::Overflow)?
            } else {
                sequence.first
            };
            let mut matched = pin!(stack.run(host, &mut live, input, pattern, start))
                .await?
                .ok_or(Fault::InvalidState)?;
            if self.filled == 0 {
                history = Tracking::receiver(heap, sequence.object, self.input)?.matched(
                    host,
                    &mut live,
                    pattern.captures(),
                    &matched,
                )?;
            }
            if replay {
                matched = pin!(stack.run(host, &mut live, input, pattern, sequence.first))
                    .await?
                    .ok_or(Fault::InvalidState)?;
            }
            let captures =
                Captures::primitive(host, &mut live, heap, self.input, pattern, matched)?;
            let range = captures.range();
            sequence.first = if range.is_empty() {
                regexp_index::advance(input, range.end, sequence.unicode).ok_or(Fault::Overflow)?
            } else {
                range.end
            };
            let offset = usize::try_from(pattern.captures())
                .map_err(|_| Fault::Overflow)?
                .checked_add(1)
                .ok_or(Fault::Overflow)?;
            if captures.argument_count() != Some(args.len()) {
                return Err(Fault::InvalidState);
            }
            pin!(heap.reserve(host, &mut live, captures.slots(), captures.units())).await?;
            let mut batch = heap.batch();
            captures.arguments(host, &mut live, &mut batch, args)?;
            let matched = *args.first().ok_or(Fault::InvalidState)?;
            let Some(&[position, input @ Value::String(_), ..]) = args.get(offset..) else {
                return Err(Fault::InvalidState);
            };
            *record = [matched, position, Value::Undefined];
            self.input = input;
            batch
        };
        // Scratch release can itself request cancellation.
        budget.check(host)?;
        let write = sequence
            .update
            .take()
            .map(|(key, index)| (sequence.object, key, Value::Number(f64::from(index))));
        batch.commit_regexp(host, budget, history.as_ref(), write, None)?;
        Ok(WorkStep::Run(CallStep::Forward {
            callee: self.callee,
            receiver: Value::Undefined,
            new_target: None,
            args: Source::Registers {
                first,
                count: args.len(),
            },
            resume: Resume {
                cursor: self,
                after: After::Called,
            },
        }))
    }

    async fn record<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        value: Value,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + MatchHost,
    {
        let end = self.records()?;
        let records = registers.get_mut(..end).ok_or(Fault::Capacity)?;
        let Some([_, _, output, ..]) = records.get_mut(self.filled..) else {
            return Err(Fault::InvalidState);
        };
        *output = value;
        self.filled = self.filled.checked_add(3).ok_or(Fault::Overflow)?;
        if self.filled < end {
            return pin!(self.invoke(host, budget, heap, registers)).await;
        }
        let Value::String(input) = self.input else {
            return Err(Fault::InvalidState);
        };
        let subject = Subject {
            input,
            replacement: Replacement::Function(self.callee),
        };
        let output = pin!(subject.finish(host, budget, heap, records)).await?;
        Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
            Value::String(output),
        ))))
    }
}

/// One checked work window holds a triple for each result and the
/// reusable argument list. No result arrays or indices reach the heap.
pub fn begin<E>(
    sequence: Sequence,
    input: Value,
    callee: ObjectId,
) -> Result<WorkStep<Resume>, Fault<E>> {
    if sequence.count == 0 || sequence.arguments < 3 {
        return Err(Fault::InvalidState);
    }
    let cursor = Cursor {
        sequence,
        callee,
        input,
        filled: 0,
    };
    let slots = cursor
        .records()?
        .checked_add(sequence.arguments)
        .ok_or(Fault::Overflow)?;
    Ok(WorkStep::Prepare {
        slots,
        resume: Resume {
            cursor,
            after: After::Prepared,
        },
    })
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(value))));
    }
    let cursor = resume.cursor;
    if registers.len().checked_sub(cursor.sequence.arguments) != Some(cursor.records()?) {
        return Err(Fault::Capacity);
    }
    let step = match resume.after {
        After::Prepared => {
            if !matches!(value, Value::Undefined) {
                return Err(Fault::InvalidState);
            }
            return pin!(cursor.invoke(host, budget, heap, registers)).await;
        }
        After::Called => pin!(regexp_steps::begin(host, budget, heap, Op::Text(value))).await?,
        After::Text(pending) => {
            pin!(regexp_steps::resume(host, budget, heap, pending, result)).await?
        }
    };
    if let CallStep::Complete(BuiltinStep::Return(value)) = step {
        pin!(cursor.record(host, budget, heap, registers, value)).await
    } else {
        Ok(WorkStep::Run(step.map_resume(|pending| Resume {
            cursor,
            after: After::Text(pending),
        })))
    }
}
