//! Call a guest replacer over a sequence of immutable native matches.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind, Source, WorkStep};
use jillclimb_heap::{Batch, Heap, HeapHost};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_regexp_exec::{MatchStack, RegExpAccess};
use jillclimb_regexp_history::History;
use jillclimb_regexp_instance::PatternSource;
use jillclimb_regexp_replace::{FirstCallback, MatchCursor, Sequence};
use jillclimb_regexp_result::{Captures, Found};
use jillclimb_regexp_steps::Op;
use jillclimb_regexp_substitute::{Replacement, Subject};
use jillclimb_value::{ObjectId, PropertyKey, Value};

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    cursor: Cursor,
    after: After,
}

impl Resume {
    /// The outer protocol must verify the owner before handling an abrupt return.
    pub fn check_heap<H>(&self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.cursor.sequence.capture(heap)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum After {
    Prepared(FirstCallback),
    Called,
    Text(jillclimb_regexp_steps::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Cursor {
    sequence: MatchCursor,
    callee: ObjectId,
    input: Value,
    filled: usize,
}

impl Cursor {
    fn record_slots<E>(&self) -> Result<usize, Fault<E>> {
        self.sequence
            .count
            .get()
            .checked_mul(3)
            .ok_or(Fault::Overflow)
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
    fn advance<H>(
        &mut self,
        captures: &Captures<'_, '_, '_, H>,
        groups: u32,
        unicode: bool,
    ) -> Result<usize, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let range = captures.range();
        self.sequence.first = if range.is_empty() {
            jillclimb_regexp_index::advance(captures.subject()?, range.end, unicode)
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
        commit: Option<FirstCallback>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let Window { records, args } = window;
        let first = records.len();
        let record = self.current_record(records)?;
        let sequence = &self.sequence;
        let matcher = sequence.capture(heap)?;
        let original = PatternSource::original(heap, matcher.source, matcher.flags)?;
        let mut history = None;
        let batch = {
            let mut slots = None;
            let prepared = pin!(original.reserve(host, budget, &mut slots)).await?;
            let (pattern, live) = pin!(prepared.parse_original(host))
                .await
                .map_err(Fault::widen)?;
            let mut stack = MatchStack::new(host, live)?;
            // All exec calls precede the first replacer. Replay the final
            // success under the same budget without retaining another array.
            if let Some(first) = commit
                && sequence.count.get() > 1
            {
                let start = usize::try_from(first.last_match).map_err(|_| Fault::Overflow)?;
                let mut last = pin!(Found::search(
                    host, &mut stack, heap, self.input, pattern, start
                ))
                .await?
                .ok_or(Fault::InvalidState)?;
                history = last.history(host, matcher.object)?;
            }
            let mut matched = pin!(Found::search(
                host,
                &mut stack,
                heap,
                self.input,
                pattern,
                sequence.first
            ))
            .await?
            .ok_or(Fault::InvalidState)?;
            if commit.is_some() && sequence.count.get() == 1 {
                history = matched.history(host, matcher.object)?;
            }
            let captures = pin!(matched.measure(host)).await?;
            let offset = self.advance(&captures, pattern.captures(), matcher.unicode)?;
            let (batch, _) = pin!(captures.arguments(host, args)).await?;
            let (Some(&matched), Some(&[position, input @ Value::String(_), ..])) =
                (args.first(), args.get(offset..))
            else {
                return Err(Fault::InvalidState);
            };
            *record = [matched, position, Value::Undefined];
            self.input = input;
            batch
        };
        let write = commit
            .and_then(|first| first.update)
            .map(|(key, index)| (matcher.object, key, Value::Number(f64::from(index))));
        self.publish(host, budget, batch, write, history.as_ref(), first)
    }

    /// Publish the final index and history before the first callback.
    /// Later callbacks commit their arguments without touching either.
    fn publish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        batch: Batch<'_, H>,
        write: Option<(ObjectId, PropertyKey, Value)>,
        history: Option<&History>,
        first: usize,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        // Scratch release can itself request cancellation.
        budget.check(host)?;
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
            return pin!(self.invoke(host, budget, heap, window, None)).await;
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
pub fn begin<E>(plan: Sequence) -> Result<WorkStep<Resume>, Fault<E>> {
    let (sequence, input, callee, commit) = plan.into_parts();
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
            after: After::Prepared(commit),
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
    resume.check_heap(heap)?;
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(value))));
    }
    let cursor = resume.cursor;
    let window = Window::new(&cursor, registers)?;
    let step = match resume.after {
        After::Prepared(commit) => {
            if !matches!(value, Value::Undefined) {
                return Err(Fault::InvalidState);
            }
            return pin!(cursor.invoke(host, budget, heap, window, Some(commit))).await;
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
