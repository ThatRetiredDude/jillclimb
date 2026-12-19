//! Call a guest replacer over a sequence of immutable native matches.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind, Source, WorkStep};
use jillclimb_coerce::Text;
use jillclimb_heap::{Batch, Heap, HeapHost};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_regexp_exec::{MatchStack, RegExpAccess};
use jillclimb_regexp_history::{History, Tracking};
use jillclimb_regexp_instance::PatternSource;
use jillclimb_regexp_replace::Sequence;
use jillclimb_regexp_result::Captures;
use jillclimb_regexp_steps::Op;
use jillclimb_regexp_substitute::{Replacement, Subject};
use jillclimb_value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    cursor: Cursor,
    after: After,
}

#[derive(Clone, Copy, Debug)]
enum After {
    Prepared,
    Called,
    Text(jillclimb_regexp_steps::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Cursor {
    sequence: Sequence,
    callee: ObjectId,
    input: Value,
    filled: usize,
}

impl Cursor {
    fn record_slots<E>(&self) -> Result<usize, Fault<E>> {
        self.sequence.count.checked_mul(3).ok_or(Fault::Overflow)
    }

    fn current_record<'r, E>(
        &self,
        records: &'r mut [Value],
    ) -> Result<&'r mut [Value; 3], Fault<E>> {
        records
            .get_mut(self.filled..)
            .and_then(<[Value]>::first_chunk_mut::<3>)
            .ok_or(Fault::InvalidState)
    }

    /// Advance the frozen sequence and locate the position and subject
    /// after the captures in the reusable callback arguments.
    fn advance<E>(
        &mut self,
        input: &[u16],
        captures: &Captures<'_, '_>,
        groups: u32,
    ) -> Result<usize, Fault<E>> {
        let range = captures.range();
        self.sequence.first = if range.is_empty() {
            jillclimb_regexp_index::advance(input, range.end, self.sequence.unicode)
                .ok_or(Fault::Overflow)?
        } else {
            range.end
        };
        let offset = usize::try_from(groups)
            .map_err(|_| Fault::Overflow)?
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        if captures.argument_count() != Some(self.sequence.arguments) {
            return Err(Fault::InvalidState);
        }
        Ok(offset)
    }

    /// Materialize only arguments about to enter guest code. Even if a
    /// previous callback changed the instance, use the frozen source
    /// and next index. Never overwrite writes made by a callback.
    async fn invoke<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        window: Window<'_>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let Window { records, args } = window;
        let first = records.len();
        let record = self.current_record(records)?;
        let sequence = &self.sequence;
        let original = PatternSource::original(heap, sequence.source, sequence.flags)?;
        let mut history = None;
        let batch = {
            let (original, mut slots, mut live) = pin!(original.reserve(host, budget)).await?;
            let pattern = match pin!(original.parse_original(host, &mut live, slots.as_mut())).await
            {
                Ok(pattern) => pattern,
                Err(error) => return Err(error.widen()),
            };
            let text = Text::converted(self.input)?;
            let input = text.units(heap.strings()?)?;
            let mut stack = MatchStack::empty();
            // All exec calls precede the first replacer. Replay the final
            // success under the same budget so guest frames need not retain
            // an extra array of captures. Later callbacks preserve re-entry.
            let mut save_history = self.filled == 0;
            let matched = loop {
                let replay = save_history && sequence.count > 1;
                let start = if replay {
                    usize::try_from(sequence.last_match).map_err(|_| Fault::Overflow)?
                } else {
                    sequence.first
                };
                let Some(matched) = pin!(stack.run(host, &mut live, input, pattern, start)).await?
                else {
                    return Err(Fault::InvalidState);
                };
                if save_history {
                    let tracking = Tracking::receiver(heap, sequence.object, self.input)?;
                    history = tracking.matched(host, &mut live, pattern.captures(), &matched)?;
                }
                if !replay {
                    break matched;
                }
                save_history = false;
            };
            let captures = pin!(Captures::primitive(
                host, &mut live, heap, self.input, pattern, matched
            ))
            .await?;
            let offset = self.advance(input, &captures, pattern.captures())?;
            pin!(heap.reserve(host, &mut live, captures.slots(), captures.units())).await?;
            let mut batch = heap.batch();
            pin!(captures.arguments(host, &mut live, &mut batch, args)).await?;
            let (Some(&matched), Some(&[position, input @ Value::String(_), ..])) =
                (args.first(), args.get(offset..))
            else {
                return Err(Fault::InvalidState);
            };
            *record = [matched, position, Value::Undefined];
            self.input = input;
            batch
        };
        self.publish(host, budget, batch, history.as_ref(), first)
    }

    /// Publish the final index and history before the first callback.
    /// Later callbacks commit their arguments without touching either.
    fn publish<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        batch: Batch<'_, H>,
        history: Option<&History>,
        first: usize,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        // Scratch release can itself request cancellation.
        budget.check(host)?;
        let write = self
            .sequence
            .update
            .take()
            .map(|(key, index)| (self.sequence.object, key, Value::Number(f64::from(index))));
        batch.commit_regexp(host, budget, history, write, None)?;
        Ok(WorkStep::Run(CallStep::Forward {
            callee: self.callee,
            receiver: Value::Undefined,
            new_target: None,
            args: Source::Registers {
                first,
                count: self.sequence.arguments,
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
        window: Window<'_>,
        value: Value,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let [_, _, output] = self.current_record(window.records)?;
        *output = value;
        self.filled = self.filled.checked_add(3).ok_or(Fault::Overflow)?;
        if self.filled < window.records.len() {
            return pin!(self.invoke(host, budget, heap, window)).await;
        }
        let Value::String(input) = self.input else {
            return Err(Fault::InvalidState);
        };
        let subject = Subject {
            input,
            replacement: Replacement::Function(self.callee),
        };
        let output = pin!(subject.finish(host, budget, heap, window.records)).await?;
        Ok(WorkStep::Run(CallStep::Complete(match output {
            Some(id) => BuiltinStep::Return(Value::String(id)),
            None => BuiltinStep::Error(ErrorKind::Range),
        })))
    }
}

struct Window<'a> {
    records: &'a mut [Value],
    args: &'a mut [Value],
}

impl<'a> Window<'a> {
    fn new<E>(cursor: &Cursor, registers: &'a mut [Value]) -> Result<Self, Fault<E>> {
        let (records, args) = registers
            .split_at_mut_checked(cursor.record_slots()?)
            .ok_or(Fault::Capacity)?;
        if args.len() != cursor.sequence.arguments {
            return Err(Fault::Capacity);
        }
        Ok(Self { records, args })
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
        .record_slots()?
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
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(value))));
    }
    let cursor = resume.cursor;
    let window = Window::new(&cursor, registers)?;
    let step = match resume.after {
        After::Prepared => {
            if !matches!(value, Value::Undefined) {
                return Err(Fault::InvalidState);
            }
            return pin!(cursor.invoke(host, budget, heap, window)).await;
        }
        After::Called => {
            pin!(jillclimb_regexp_steps::begin(
                host,
                budget,
                heap,
                Op::Text(value)
            ))
            .await?
        }
        After::Text(pending) => {
            pin!(jillclimb_regexp_steps::resume(
                host, budget, heap, pending, result
            ))
            .await?
        }
    };
    if let CallStep::Complete(BuiltinStep::Return(value)) = step {
        pin!(cursor.record(host, budget, heap, window, value)).await
    } else {
        Ok(WorkStep::Run(step.map_resume(|pending| Resume {
            cursor,
            after: After::Text(pending),
        })))
    }
}
