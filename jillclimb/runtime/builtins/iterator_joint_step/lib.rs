//! ECMA-262 §27.1.3.2.1 and §27.1.3.4.1. Resume concatenation
//! and joint iteration on the native guest-frame stack.
#![no_std]

use core::convert::Infallible;
use core::pin::pin;

use jillclimb_array_like::{array_from_list, list_capacity};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{
    ActiveIterator, Batch, GeneratorState, Heap, HeapHost, JointIterator, JointKind, JointStep,
    ObjectKind, PendingGetter, ZipMode,
};
use jillclimb_iterator_record::{Acquisition, Progress, Record};
use jillclimb_iterator_result::Resumption;
use jillclimb_iterator_state::Command;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const DONE: BuiltinStep = BuiltinStep::Return(Value::Undefined);

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    helper: PendingGetter<Helper>,
    next: Next,
}

impl Resume {
    pub fn preserves_throw<H>(&self, heap: &Heap<H>) -> bool
    where
        H: HeapHost,
    {
        matches!(&self.next, Next::Close(next) if next.preserves_throw(heap))
    }

    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut helper = self.helper.enter(heap)?;
        heap.check_payer(budget)?;
        budget.charge_fuel(host, 1).await?;
        helper.realms.activate(heap)?;
        let action = match self.next {
            Next::Prepared => helper.prepared(host, budget, heap, registers, result)?,
            Next::Open(index, pending) => {
                let checked = pending.check(host, budget, heap, result)?;
                let progress = pin!(checked.report(host, budget, heap)).await?;
                helper.advance(
                    host,
                    budget,
                    heap,
                    registers,
                    Phase::Open(index, Some(progress)),
                )?
            }
            Next::Record(phase, pending) => {
                let checked = pending.check(host, budget, heap, result)?;
                let progress = pin!(checked.report(host, budget, heap)).await?;
                helper.advance(
                    host,
                    budget,
                    heap,
                    registers,
                    Phase::Read(phase, Some(progress)),
                )?
            }
            Next::Close(pending) => {
                let step = pin!(
                    pending
                        .resume(result)
                        .run(host, budget, heap, |heap, i| helper.live(heap, i))
                )
                .await?;
                Action::Ready(Flow::Step(step.map_resume(Next::Close)))
            }
        };
        pin!(helper.report(host, budget, heap, registers, action)).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Prepared,
    Open(u32, jillclimb_iterator_record::Opening),
    Record(Read, jillclimb_iterator_record::Resume),
    Close(jillclimb_iterator_close::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Helper {
    id: ObjectId,
    realms: Resumption,
}

impl Helper {
    fn prepared<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let joint = self.joint(heap)?;
        let (JointKind::Zip(mode) | JointKind::Keyed(mode)) = joint.kind else {
            return Err(Fault::InvalidState);
        };
        Row::check_window(joint.count, registers)?;
        if !matches!(result, Ok(Value::Undefined)) {
            return Err(Fault::InvalidState);
        }
        self.enter(host, budget, heap, false)?;
        let row = Row::new(mode);
        self.advance(
            host,
            budget,
            heap,
            registers,
            Phase::Read(Read::Zip(row), None),
        )
    }

    fn joint<H>(self, heap: &Heap<H>) -> Result<JointIterator, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let ObjectKind::JointIterator(joint) = heap.kind(self.id)? else {
            return Err(Fault::InvalidState);
        };
        Ok(joint)
    }

    fn enter<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        returning: bool,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        // Issuing a heap identity can fail. Admit suspension before advancing
        // the helper, even when its first guest call is a lazy concat open.
        heap.suspend_getter(())?;
        let step = match self.joint(heap)?.state {
            // Initial return completes the helper before calling any underlying return.
            GeneratorState::SuspendedStart if returning => JointStep::Complete,
            GeneratorState::SuspendedStart | GeneratorState::SuspendedYield => {
                self.realms.enter(heap, self.id)?;
                JointStep::Enter
            }
            GeneratorState::Completed | GeneratorState::Executing => {
                return Err(Fault::InvalidState);
            }
        };
        heap.batch().commit_joint(host, budget, self.id, step)
    }

    fn live<H>(self, heap: &Heap<H>, index: u32) -> Result<Option<ObjectId>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let JointKind::Concat(active) = self.joint(heap)?.kind {
            return Ok(active.map(|item| item.iterator));
        }
        let item = heap.joint_item(self.id, index)?;
        Ok((!item.done).then_some(item.object))
    }

    async fn resolve<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        action: Action,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let completion = match action {
            Action::Ready(flow) => return Ok(flow),
            Action::Close(completion) => completion,
            Action::Unequal => {
                // IteratorZip creates the error before closing any remaining input.
                let issue = Diagnostic::Type("strict zip: iterators have different lengths");
                let id = pin!(issue.create(host, budget, heap)).await?;
                BuiltinStep::Throw(Value::Object(id))
            }
        };
        let joint = self.joint(heap)?;
        let count = if let JointKind::Concat(active) = joint.kind {
            u32::from(active.is_some())
        } else {
            joint.count
        };
        let close = jillclimb_iterator_close::CloseAll::new(count, completion);
        let step = pin!(close.run(host, budget, heap, |heap, i| self.live(heap, i))).await?;
        Ok(Flow::Step(step.map_resume(Next::Close)))
    }

    fn advance<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        mut phase: Phase,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let joint = self.joint(heap)?;
        if joint.state != GeneratorState::Executing {
            return Err(Fault::InvalidState);
        }
        // A guest call ends the borrow of the prepared row. Check the
        // entire new window before writing a value or closing any input.
        if matches!(phase, Phase::Read(Read::Zip(_), _)) {
            Row::check_window(joint.count, registers)?;
        }
        let flow = loop {
            if let Err(stop) = budget.spend(host, Resource::Fuel, 1) {
                return Err(stop.fault());
            }
            let input = self.input(host, budget, heap, phase, joint.count)?;
            let (row, value) = match input {
                Input::End => break Flow::done(),
                Input::Row => break Flow::Row,
                Input::Padding(row, padding) => (row, padding),
                Input::Open(index, Acquisition::Step(step)) => {
                    break Flow::Step(step.map_resume(|r| Next::Open(index, r)));
                }
                Input::Open(index, Acquisition::Opened(record)) => {
                    phase = Phase::Read(Read::Concat(index, record), None);
                    continue;
                }
                Input::Progress(read, progress) => match (read, progress) {
                    (Read::Zip(row), Progress::Step(CallStep::Complete(error))) => {
                        heap.finish_joint_item(host, budget, self.id, row.index)?;
                        return Ok(Action::Close(error));
                    }
                    (_, Progress::Step(step)) => {
                        break Flow::Step(step.map_resume(|next| Next::Record(read, next)));
                    }
                    (Read::Concat(index, record), Progress::Value(value)) => {
                        let active = ActiveIterator {
                            index,
                            iterator: record.iterator(),
                            next: record.next_method().ok_or(Fault::InvalidState)?,
                        };
                        break Flow::Value(active, value);
                    }
                    (Read::Concat(index, _), Progress::Done) => {
                        let Some(index) = index.checked_add(1) else {
                            return Err(Fault::Overflow);
                        };
                        phase = Phase::Open(index, None);
                        continue;
                    }
                    (Read::Zip(mut row), Progress::Value(value)) => {
                        match &mut row.mode {
                            RowMode::StrictEnd => return Ok(Action::Unequal),
                            RowMode::Longest { yielded } => *yielded = true,
                            RowMode::Strict | RowMode::Shortest => {}
                        }
                        (row, value)
                    }
                    (Read::Zip(mut row), Progress::Done) => {
                        heap.finish_joint_item(host, budget, self.id, row.index)?;
                        match row.mode {
                            RowMode::Shortest => return Ok(Action::Close(DONE)),
                            RowMode::Strict if row.index != 0 => return Ok(Action::Unequal),
                            RowMode::Strict | RowMode::StrictEnd => {
                                row.mode = RowMode::StrictEnd;
                                (row, Value::Undefined)
                            }
                            RowMode::Longest { .. } => {
                                (row, heap.joint_item(self.id, row.index)?.padding)
                            }
                        }
                    }
                },
            };
            phase = row.push(registers, value)?;
        };
        Ok(Action::Ready(flow))
    }

    fn input<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        phase: Phase,
        count: u32,
    ) -> Result<Input, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let read = match phase {
            Phase::Open(index, Some(first)) => return Ok(Input::Open(index, first)),
            Phase::Read(read, Some(progress)) => return Ok(Input::Progress(read, progress)),
            Phase::Read(read, None) => read,
            Phase::Open(index, None) => {
                if index == count {
                    return Ok(Input::End);
                }
                let item = heap.joint_item(self.id, index)?;
                let method = item.method.ok_or(Fault::InvalidState)?;
                let step = Record::from_method(
                    host,
                    budget,
                    heap,
                    Value::Object(item.object),
                    Value::Object(method),
                )?;
                return Ok(Input::Open(index, Acquisition::Step(step)));
            }
        };
        let step = match read {
            Read::Concat(_, record) => record.step(host, budget, heap),
            Read::Zip(row) => {
                if row.index == count {
                    return Ok(row.finish());
                }
                let item = heap.joint_item(self.id, row.index)?;
                if item.done {
                    if !matches!(row.mode, RowMode::Longest { .. }) {
                        return Err(Fault::InvalidState);
                    }
                    return Ok(Input::Padding(row, item.padding));
                }
                let record = Record::captured(item.object, item.method);
                if matches!(row.mode, RowMode::StrictEnd) {
                    record.step_result(host, budget, heap)
                } else {
                    record.step(host, budget, heap)
                }
            }
        }?;
        Ok(Input::Progress(read, Progress::Step(step)))
    }

    async fn report<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &[Value],
        action: Action,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let flow = pin!(self.resolve(host, budget, heap, action)).await?;
        let joint = self.joint(heap)?;
        let output = match flow {
            Flow::Step(CallStep::Complete(completion)) => {
                if !matches!(completion, BuiltinStep::Return(_)) {
                    heap.batch()
                        .commit_joint(host, budget, self.id, JointStep::Complete)?;
                    return Ok(WorkStep::Run(CallStep::Complete(completion)));
                }
                Output::Done
            }
            Flow::Step(step) => {
                let helper = heap.suspend_getter(self)?;
                return Ok(WorkStep::Run(
                    step.map_resume(|next| Resume { helper, next }),
                ));
            }
            Flow::Value(active, item) => Output::Item(active, item),
            Flow::Row => Output::Row,
        };
        let (slots, units) = output.capacity(joint, registers).map_err(Fault::widen)?;
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let object = self.publish(host, budget, heap, registers, joint, &output)?;
        Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
            Value::Object(object),
        ))))
    }

    fn publish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &[Value],
        joint: JointIterator,
        output: &Output,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut batch = heap.batch();
        let (value, step) = match output {
            Output::Item(active, item) => (*item, JointStep::YieldConcat(*active)),
            Output::Row => (
                Value::Object(self.row(host, budget, &mut batch, joint, registers)?),
                JointStep::YieldZip,
            ),
            Output::Done => (Value::Undefined, JointStep::Complete),
        };
        let done = matches!(step, JointStep::Complete);
        let object = self.realms.create(host, budget, &mut batch, value, done)?;
        batch.commit_joint(host, budget, self.id, step)?;
        Ok(object)
    }

    fn row<H>(
        self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
        joint: JointIterator,
        registers: &[Value],
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if !matches!(joint.kind, JointKind::Keyed(_)) {
            return array_from_list(host, budget, batch, registers);
        }
        let object = batch.create_object(host, budget, ObjectKind::Ordinary, None)?;
        for (index, &value) in (0..joint.count).zip(registers) {
            let key = batch
                .joint_item(self.id, index)?
                .key
                .ok_or(Fault::InvalidState)?;
            if !batch.define(host, budget, object, key, Descriptor::data(value).into())? {
                return Err(Fault::InvalidState);
            }
        }
        Ok(object)
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Open(u32, Option<Acquisition>),
    Read(Read, Option<Progress>),
}

#[derive(Clone, Copy, Debug)]
enum Read {
    Concat(u32, Record),
    Zip(Row),
}

#[derive(Clone, Copy, Debug)]
struct Row {
    index: u32,
    mode: RowMode,
}

impl Row {
    const fn new(mode: ZipMode) -> Self {
        Self {
            index: 0,
            mode: match mode {
                ZipMode::Shortest => RowMode::Shortest,
                ZipMode::Strict => RowMode::Strict,
                ZipMode::Longest => RowMode::Longest { yielded: false },
            },
        }
    }

    fn check_window<E>(count: u32, registers: &[Value]) -> Result<(), Fault<E>> {
        if registers.len() != size(count)? {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    const fn finish(self) -> Input {
        let yielded = match self.mode {
            RowMode::Shortest | RowMode::Strict => self.index != 0,
            RowMode::Longest { yielded } => yielded,
            RowMode::StrictEnd => false,
        };
        if yielded { Input::Row } else { Input::End }
    }

    fn push<E>(mut self, registers: &mut [Value], value: Value) -> Result<Phase, Fault<E>> {
        let slot = registers
            .get_mut(size(self.index)?)
            .ok_or(Fault::InvalidState)?;
        self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
        *slot = value;
        Ok(Phase::Read(Read::Zip(self), None))
    }
}

#[derive(Clone, Copy, Debug)]
enum RowMode {
    Shortest,
    Strict,
    /// The first input ended. Probe the others with `IteratorStep`, skipping value.
    StrictEnd,
    /// Padding can precede the first actual yield, even when both are undefined.
    Longest {
        yielded: bool,
    },
}

enum Input {
    Open(u32, Acquisition),
    Progress(Read, Progress),
    // Filling a previously exhausted lane must never mark the row as yielded.
    Padding(Row, Value),
    Row,
    End,
}

/// Only a completed row or a single result needs a new guest object.
enum Output {
    Done,
    Item(ActiveIterator, Value),
    Row,
}

impl Output {
    fn capacity(
        &self,
        joint: JointIterator,
        registers: &[Value],
    ) -> Result<(usize, usize), Fault<Infallible>> {
        let (slots, units) = match self {
            Self::Done | Self::Item(..) => (0, 0),
            Self::Row => {
                Row::check_window(joint.count, registers)?;
                if matches!(joint.kind, JointKind::Keyed(_)) {
                    (registers.len().checked_add(1).ok_or(Fault::Overflow)?, 0)
                } else {
                    list_capacity(registers.len()).ok_or(Fault::Overflow)?
                }
            }
        };
        let slots = slots
            .checked_add(jillclimb_iterator_result::SLOTS)
            .ok_or(Fault::Overflow)?;
        let units = units
            .checked_add(jillclimb_iterator_result::UNITS)
            .ok_or(Fault::Overflow)?;
        Ok((slots, units))
    }
}

enum Action {
    Ready(Flow),
    Close(BuiltinStep),
    Unequal,
}

enum Flow {
    Step(CallStep<Next>),
    Value(ActiveIterator, Value),
    Row,
}

impl Flow {
    const fn done() -> Self {
        Self::Step(CallStep::Complete(DONE))
    }
}

/// The receiver brand is checked before selecting this handler.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    command: Command,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let Value::Object(id) = call.receiver else {
        return Err(Fault::InvalidState);
    };
    let mut helper = Helper {
        id,
        realms: Resumption::new(heap.realm()),
    };
    let joint = helper.joint(heap)?;
    let action = if joint.state == GeneratorState::Executing {
        return Ok(WorkStep::Run(CallStep::Complete(TYPE_ERROR)));
    } else if joint.state == GeneratorState::Completed || joint.count == 0 {
        Action::Ready(Flow::done())
    } else if command == Command::Return {
        helper.enter(host, budget, heap, true)?;
        Action::Close(DONE)
    } else if let JointKind::Concat(active) = joint.kind {
        helper.enter(host, budget, heap, false)?;
        let phase = active.map_or(Phase::Open(0, None), |active| {
            let record = Record::captured(active.iterator, Some(active.next));
            Phase::Read(Read::Concat(active.index, record), None)
        });
        helper.advance(host, budget, heap, &mut [], phase)?
    } else {
        return Ok(WorkStep::Prepare {
            slots: size(joint.count)?,
            resume: Resume {
                helper: heap.suspend_getter(helper)?,
                next: Next::Prepared,
            },
        });
    };
    pin!(helper.report(host, budget, heap, &[], action)).await
}

fn size<E>(value: u32) -> Result<usize, Fault<E>> {
    usize::try_from(value).map_err(|_| Fault::Overflow)
}
