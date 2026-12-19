//! Resolve the collected results of an observable `RegExp` exec in order.
#![no_std]

use core::ops::ControlFlow;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind, Source, WorkStep};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault};
use jillclimb_regexp_replace_names::{Names, Next, Pending};
use jillclimb_regexp_steps::Op;
use jillclimb_regexp_substitute::{Capture, Replacement, Subject};
use jillclimb_value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    rows: Rows,
    after: After,
}

#[derive(Clone, Copy, Debug)]
enum After {
    Prepared(usize, Preparation),
    Read(Field, jillclimb_regexp_steps::Resume),
    Named(Pending),
    Called,
}

#[derive(Clone, Copy, Debug)]
enum Preparation {
    Start,
    Row,
    Named(Names),
}

/// Object identities occupy the first `total` registers. Starting at
/// `total`, completed rows contain only immutable replacement material.
/// Drive the current row at `at` until all its guest effects finish.
#[derive(Clone, Copy, Debug)]
struct Rows {
    subject: Subject,
    total: usize,
    index: usize,
    at: usize,
    captures: usize,
}

impl Rows {
    const fn prepare(self, slots: usize, purpose: Preparation) -> WorkStep<Resume> {
        WorkStep::Prepare {
            slots,
            resume: Resume {
                rows: self,
                after: After::Prepared(slots, purpose),
            },
        }
    }

    /// Retain the matched text and position while reusing the rest
    /// of the current row for the replacer's arguments.
    fn callback_window<'r, E>(
        &self,
        registers: &'r mut [Value],
    ) -> Result<(usize, &'r mut [Value]), Fault<E>> {
        let first = self.at.checked_add(2).ok_or(Fault::Overflow)?;
        let row = registers.get_mut(self.at..).ok_or(Fault::Capacity)?;
        Ok((first, row))
    }

    const fn forward(self, callee: ObjectId, first: usize, count: usize) -> WorkStep<Resume> {
        WorkStep::Run(CallStep::Forward {
            callee,
            receiver: Value::Undefined,
            new_target: None,
            args: Source::Registers { first, count },
            resume: Resume {
                rows: self,
                after: After::Called,
            },
        })
    }

    fn object<E>(&self, registers: &[Value]) -> Result<ObjectId, Fault<E>> {
        let Some(&Value::Object(id)) = registers.get(self.index) else {
            return Err(Fault::InvalidState);
        };
        Ok(id)
    }

    fn next<E>(&mut self, at: usize) -> Result<Action, Fault<E>> {
        self.at = at;
        self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(Action::Row)
    }

    fn ready<E>(&self, registers: &mut [Value]) -> Result<Action, Fault<E>> {
        let id = self.object(registers)?;
        let count = Length::new(self.captures).ok_or(Fault::Overflow)?;
        let Some([_, _, slot, ..]) = registers.get_mut(self.at..) else {
            return Err(Fault::Capacity);
        };
        *slot = Value::Number(count.number());
        Ok(Action::Read(Field::Whole, Op::WholeText(id)))
    }

    /// During named reads the groups slot retains the observable receiver.
    /// Only a finished row replaces it with the renderer's presence bit.
    fn groups<E>(&self) -> Result<usize, Fault<E>> {
        let head = self.at.checked_add(3).ok_or(Fault::Overflow)?;
        head.checked_add(Capture::width(self.captures)?)
            .ok_or(Fault::Overflow)
    }

    fn capture<E>(&self, registers: &[Value], index: usize) -> Result<Action, Fault<E>> {
        let id = self.object(registers)?;
        if index < self.captures {
            let slot = index.checked_add(1).ok_or(Fault::Overflow)?;
            Ok(Action::Read(
                Field::Raw(Target::Numbered(index)),
                Op::GetIndex(id, slot),
            ))
        } else {
            Ok(Action::Read(Field::Groups, Op::Groups(id)))
        }
    }

    fn save<E>(
        &self,
        registers: &mut [Value],
        target: Target,
        capture: Capture,
    ) -> Result<Action, Fault<E>> {
        match target {
            Target::Numbered(index) => {
                let start = self.at.checked_add(3).ok_or(Fault::Overflow)?;
                capture.write(registers.get_mut(start..).ok_or(Fault::Capacity)?, index)?;
                self.capture(registers, index.checked_add(1).ok_or(Fault::Overflow)?)
            }
            Target::Named(pending) => Ok(Action::Names(pending.save(registers, capture)?)),
        }
    }

    fn receive<H>(
        &mut self,
        heap: &Heap<H>,
        registers: &mut [Value],
        field: Field,
        value: Value,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match field {
            Field::Length => {
                let Value::Number(length) = value else {
                    return Err(Fault::InvalidState);
                };
                self.captures = Length::from_number(length).get().saturating_sub(1);
                let pairs = Capture::width(self.captures)?;
                let tail = match self.subject.replacement {
                    Replacement::Function(_) => {
                        pairs.max(self.captures.checked_add(3).ok_or(Fault::Overflow)?)
                    }
                    Replacement::Template(_) => pairs.checked_add(1).ok_or(Fault::Overflow)?,
                };
                let end = self
                    .at
                    .checked_add(3)
                    .and_then(|i| i.checked_add(tail))
                    .ok_or(Fault::Overflow)?;
                if registers.len() < end {
                    return Ok(Action::Prepare(end, Preparation::Row));
                }
                self.ready(registers)
            }
            Field::Whole => {
                *registers.get_mut(self.at).ok_or(Fault::Capacity)? = value;
                Ok(Action::Read(
                    Field::Index,
                    Op::Index(self.object(registers)?),
                ))
            }
            Field::Index => Ok(Action::Read(Field::Position, Op::Number(value))),
            Field::Position => {
                let Value::Number(position) = value else {
                    return Err(Fault::InvalidState);
                };
                let len = heap.string(self.subject.input)?.len();
                let position = Length::from_number(position).get().min(len);
                let position = Length::new(position).ok_or(Fault::Overflow)?.number();
                let slot = self.at.checked_add(1).ok_or(Fault::Overflow)?;
                *registers.get_mut(slot).ok_or(Fault::Capacity)? = Value::Number(position);
                self.capture(registers, 0)
            }
            Field::Raw(target) => {
                if matches!(value, Value::Undefined) {
                    self.save(registers, target, Capture::Absent)
                } else {
                    Ok(Action::Read(Field::Converted(target), Op::Text(value)))
                }
            }
            Field::Converted(target) => self.save(registers, target, Capture::Present(value)),
            Field::Groups => {
                let template = match self.subject.replacement {
                    Replacement::Function(callee) => return Ok(Action::Call(callee, value)),
                    Replacement::Template(template) => template,
                };
                if matches!(value, Value::Null) {
                    return Ok(Action::TypeError);
                }
                let named = !matches!(value, Value::Undefined);
                let tail = self.groups()?;
                let end = tail.checked_add(1).ok_or(Fault::Overflow)?;
                let slot = registers.get_mut(tail).ok_or(Fault::Capacity)?;
                if named && let Value::String(source) = template {
                    *slot = value;
                    return Ok(Action::Names(Names::new(source, self.captures, end)));
                }
                *slot = Value::Boolean(named);
                self.next(end)
            }
            Field::Replacement => {
                let slot = self.at.checked_add(2).ok_or(Fault::Overflow)?;
                *registers.get_mut(slot).ok_or(Fault::Capacity)? = value;
                self.next(self.at.checked_add(3).ok_or(Fault::Overflow)?)
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Length,
    Whole,
    Index,
    Position,
    Raw(Target),
    Converted(Target),
    Groups,
    Replacement,
}

#[derive(Clone, Copy, Debug)]
enum Target {
    Numbered(usize),
    Named(Pending),
}

enum Action {
    Row,
    Prepare(usize, Preparation),
    Read(Field, Op),
    Names(Names),
    Call(ObjectId, Value),
    TypeError,
}

/// Every completed row needs at least its header and groups flag or
/// the callback arguments. Request that space before entering the
/// reader, so collection and reading never nest on the native stack.
pub fn begin<E>(subject: Subject, total: usize) -> Result<WorkStep<Resume>, Fault<E>> {
    if total == 0 {
        return Err(Fault::InvalidState);
    }
    let width = match subject.replacement {
        Replacement::Function(_) => 6,
        Replacement::Template(_) => 4,
    };
    let slots = total.checked_add(width).ok_or(Fault::Overflow)?;
    let rows = Rows {
        subject,
        total,
        index: 0,
        at: total,
        captures: 0,
    };
    Ok(rows.prepare(slots, Preparation::Start))
}

async fn receive<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<ControlFlow<WorkStep<Resume>, (Rows, Action)>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(ControlFlow::Break(WorkStep::Run(CallStep::Complete(
            BuiltinStep::Throw(value),
        ))));
    }
    let mut rows = resume.rows;
    let action = match resume.after {
        After::Prepared(slots, purpose) => {
            if slots != registers.len() {
                return Err(Fault::Capacity);
            }
            if !matches!(value, Value::Undefined) {
                return Err(Fault::InvalidState);
            }
            match purpose {
                Preparation::Start => Action::Row,
                Preparation::Row => rows.ready(registers)?,
                Preparation::Named(names) => Action::Names(names),
            }
        }
        After::Read(field, pending) => {
            let step = pin!(jillclimb_regexp_steps::resume(
                host, budget, heap, pending, result
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(ControlFlow::Break(pause(rows, step, |pending| {
                    After::Read(field, pending)
                })));
            };
            rows.receive(heap, registers, field, value)?
        }
        After::Named(names) => {
            rows.receive(heap, registers, Field::Raw(Target::Named(names)), value)?
        }
        After::Called => Action::Read(Field::Replacement, Op::Text(value)),
    };
    Ok(ControlFlow::Continue((rows, action)))
}

fn pause<R>(rows: Rows, step: CallStep<R>, after: impl FnOnce(R) -> After) -> WorkStep<Resume>
where
    R: Copy,
{
    WorkStep::Run(step.map_resume(|pending| Resume {
        rows,
        after: after(pending),
    }))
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
    H: HeapHost,
{
    // Release the reply frame before reading more results or finishing
    // substitutions on a small native stack.
    let (mut rows, mut action) =
        match pin!(receive(host, budget, heap, registers, resume, result)).await? {
            ControlFlow::Break(step) => return Ok(step),
            ControlFlow::Continue(rows) => rows,
        };
    let result = loop {
        budget.charge_fuel(host, 1).await?;
        action = match action {
            Action::Row => {
                if rows.index == rows.total {
                    let records = registers
                        .get(rows.total..rows.at)
                        .ok_or(Fault::InvalidState)?;
                    let output = pin!(rows.subject.finish(host, budget, heap, records)).await?;
                    break match output {
                        Some(id) => BuiltinStep::Return(Value::String(id)),
                        None => BuiltinStep::Error(ErrorKind::Range),
                    };
                }
                Action::Read(Field::Length, Op::GetLength(rows.object(registers)?))
            }
            Action::Prepare(slots, purpose) => return Ok(rows.prepare(slots, purpose)),
            Action::Read(field, op) => {
                let step = pin!(jillclimb_regexp_steps::begin(host, budget, heap, op)).await?;
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    return Ok(pause(rows, step, |pending| After::Read(field, pending)));
                };
                rows.receive(heap, registers, field, value)?
            }
            Action::Names(names) => {
                let capacity = registers.len();
                let groups = registers.get_mut(rows.groups()?).ok_or(Fault::Capacity)?;
                let next = pin!(names.next(host, budget, heap, groups, capacity)).await?;
                match next {
                    Next::End(at) => {
                        *groups = Value::Boolean(true);
                        rows.next(at)?
                    }
                    Next::Prepare(slots, names) => {
                        Action::Prepare(slots, Preparation::Named(names))
                    }
                    Next::Read(CallStep::Complete(BuiltinStep::Return(value)), pending) => {
                        rows.receive(heap, registers, Field::Raw(Target::Named(pending)), value)?
                    }
                    Next::Read(step, pending) => {
                        return Ok(pause(rows, step, |()| After::Named(pending)));
                    }
                }
            }
            Action::Call(callee, groups) => {
                let (first, row) = rows.callback_window(registers)?;
                return pin!(rows.subject.arguments(host, budget, heap, row, groups))
                    .await
                    .map(|count| rows.forward(callee, first, count));
            }
            Action::TypeError => break BuiltinStep::Error(ErrorKind::Type),
        };
    };
    Ok(WorkStep::Run(CallStep::Complete(result)))
}
