//! ECMA-262 §27.1.3.2.1 and §27.1.3.4.1. Resume concatenation
//! and joint iteration on the native guest-frame stack.
#![no_std]

use core::pin::pin;

use jillclimb_array_like::{array_from_list, list_capacity};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{
    ActiveIterator, GeneratorState, Heap, HeapHost, JointIterator, JointKind, ObjectKind, ZipMode,
};
use jillclimb_intrinsic::IteratorMethod;
use jillclimb_iterator_record::{Progress, Record};
use jillclimb_iterator_result::Resumption;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const DONE: BuiltinStep = BuiltinStep::Return(Value::Undefined);

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    helper: Helper,
    next: Next,
}

impl Resume {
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
        budget.charge(host, Resource::Fuel, 1)?;
        let mut helper = self.helper;
        helper.realms.activate(heap)?;
        let flow = match self.next {
            Next::Prepared => {
                let joint = helper.joint(heap)?;
                let (JointKind::Zip(mode) | JointKind::Keyed(mode)) = joint.kind else {
                    return Err(Fault::InvalidState);
                };
                Row::check_window(joint.count, registers)?;
                if !matches!(result, Ok(Value::Undefined)) {
                    return Err(Fault::InvalidState);
                }
                helper.enter(host, budget, heap, false)?;
                let row = Row::new(mode);
                helper.advance(host, budget, heap, registers, Phase::Zip(row), None)?
            }
            Next::Record(phase, pending) => {
                let progress = pending.resume(host, budget, heap, result)?;
                helper.advance(host, budget, heap, registers, phase, Some(progress))?
            }
            Next::Close(pending) => {
                let step = pending.resume(host, budget, heap, result, |i| helper.live(heap, i))?;
                Flow::Step(step.map_resume(Next::Close))
            }
        };
        pin!(helper.report(host, budget, heap, registers, flow)).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Prepared,
    Record(Phase, jillclimb_iterator_record::Resume),
    Close(jillclimb_iterator_close::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Helper {
    id: ObjectId,
    realms: Resumption,
}

impl Helper {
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
        let mut joint = self.joint(heap)?;
        joint.state = match joint.state {
            // Initial return completes the helper before calling any underlying return.
            GeneratorState::SuspendedStart if returning => GeneratorState::Completed,
            GeneratorState::SuspendedStart | GeneratorState::SuspendedYield => {
                self.realms.enter(heap, self.id)?;
                GeneratorState::Executing
            }
            GeneratorState::Completed | GeneratorState::Executing => {
                return Err(Fault::InvalidState);
            }
        };
        heap.batch()
            .commit_kind(host, budget, self.id, ObjectKind::JointIterator(joint))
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

    fn close<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        completion: BuiltinStep,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let joint = self.joint(heap)?;
        let count = if let JointKind::Concat(active) = joint.kind {
            u32::from(active.is_some())
        } else {
            joint.count
        };
        let step = jillclimb_iterator_close::begin(host, budget, heap, count, completion, |i| {
            self.live(heap, i)
        })?;
        Ok(Flow::Step(step.map_resume(Next::Close)))
    }

    fn advance<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        mut phase: Phase,
        mut pending: Option<Progress>,
    ) -> Result<Flow, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let joint = self.joint(heap)?;
        if joint.state != GeneratorState::Executing {
            return Err(Fault::InvalidState);
        }
        // A guest call ends the borrow of the prepared row. Check the
        // entire new window before writing a value or closing any input.
        if matches!(phase, Phase::Zip(_)) {
            Row::check_window(joint.count, registers)?;
        }
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            let progress = if let Some(progress) = pending.take() {
                progress
            } else {
                match phase {
                    Phase::Open(index) => {
                        if index == joint.count {
                            return Ok(Flow::done());
                        }
                        let item = heap.joint_item(self.id, index)?;
                        let method = item.method.ok_or(Fault::InvalidState)?;
                        Record::from_method(
                            host,
                            budget,
                            heap,
                            Value::Object(item.object),
                            Value::Object(method),
                        )
                    }
                    Phase::Concat(active) => {
                        Record::captured(active.iterator, active.next).step(host, budget, heap)
                    }
                    Phase::Zip(row) => {
                        if row.index == joint.count {
                            return Ok(row.finish());
                        }
                        let item = heap.joint_item(self.id, row.index)?;
                        if item.done {
                            if !matches!(row.mode, RowMode::Longest { .. }) {
                                return Err(Fault::InvalidState);
                            }
                            phase = row.push(registers, item.padding)?;
                            continue;
                        }
                        let record = Record::captured(item.object, item.method);
                        if matches!(row.mode, RowMode::StrictEnd) {
                            record.step_result(host, budget, heap)
                        } else {
                            record.step(host, budget, heap)
                        }
                    }
                }?
            };
            match progress {
                Progress::Step(CallStep::Complete(error)) => {
                    if let Phase::Zip(row) = phase {
                        heap.finish_joint_item(host, budget, self.id, row.index)?;
                        return self.close(host, budget, heap, error);
                    }
                    return Ok(Flow::Step(CallStep::Complete(error)));
                }
                Progress::Step(step) => {
                    return Ok(Flow::Step(
                        step.map_resume(|next| Next::Record(phase, next)),
                    ));
                }
                Progress::Opened(record) => {
                    let Phase::Open(index) = phase else {
                        return Err(Fault::InvalidState);
                    };
                    phase = Phase::Concat(ActiveIterator {
                        index,
                        iterator: record.iterator(),
                        next: record.next_method(),
                    });
                }
                Progress::Value(value) => match phase {
                    Phase::Open(_) => return Err(Fault::InvalidState),
                    Phase::Concat(active) => return Ok(Flow::Value(active, value)),
                    Phase::Zip(mut row) => {
                        match &mut row.mode {
                            RowMode::StrictEnd => {
                                return self.close(host, budget, heap, TYPE_ERROR);
                            }
                            RowMode::Longest { yielded } => *yielded = true,
                            RowMode::Strict | RowMode::Shortest => {}
                        }
                        phase = row.push(registers, value)?;
                    }
                },
                Progress::Done => match phase {
                    Phase::Open(_) => return Err(Fault::InvalidState),
                    Phase::Concat(active) => {
                        phase = Phase::Open(active.index.checked_add(1).ok_or(Fault::Overflow)?);
                    }
                    Phase::Zip(mut row) => {
                        heap.finish_joint_item(host, budget, self.id, row.index)?;
                        match row.mode {
                            RowMode::Shortest => return self.close(host, budget, heap, DONE),
                            RowMode::Strict if row.index != 0 => {
                                return self.close(host, budget, heap, TYPE_ERROR);
                            }
                            RowMode::Strict | RowMode::StrictEnd => {
                                row.mode = RowMode::StrictEnd;
                                phase = row.push(registers, Value::Undefined)?;
                            }
                            RowMode::Longest { .. } => {
                                let item = heap.joint_item(self.id, row.index)?;
                                phase = row.push(registers, item.padding)?;
                            }
                        }
                    }
                },
            }
        }
    }

    async fn report<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &[Value],
        flow: Flow,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut joint = self.joint(heap)?;
        let mut value = Value::Undefined;
        let (slots, units) = match flow {
            Flow::Step(CallStep::Complete(completion)) => {
                joint.state = GeneratorState::Completed;
                if matches!(joint.kind, JointKind::Concat(_)) {
                    joint.kind = JointKind::Concat(None);
                }
                if !matches!(completion, BuiltinStep::Return(_)) {
                    heap.batch().commit_kind(
                        host,
                        budget,
                        self.id,
                        ObjectKind::JointIterator(joint),
                    )?;
                    return Ok(WorkStep::Run(CallStep::Complete(completion)));
                }
                (0, 0)
            }
            Flow::Step(step) => {
                return Ok(WorkStep::Run(
                    step.map_resume(|next| Resume { helper: self, next }),
                ));
            }
            Flow::Value(active, item) => {
                joint.state = GeneratorState::SuspendedYield;
                joint.kind = JointKind::Concat(Some(active));
                value = item;
                (0, 0)
            }
            Flow::Row => {
                joint.state = GeneratorState::SuspendedYield;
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
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        if let Flow::Row = flow {
            let result = if matches!(joint.kind, JointKind::Keyed(_)) {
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
                object
            } else {
                array_from_list(host, budget, &mut batch, registers)?
            };
            value = Value::Object(result);
        }
        let done = joint.state == GeneratorState::Completed;
        let object = self.realms.create(host, budget, &mut batch, value, done)?;
        batch.commit_kind(host, budget, self.id, ObjectKind::JointIterator(joint))?;
        Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
            Value::Object(object),
        ))))
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Open(u32),
    Concat(ActiveIterator),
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

    const fn finish(self) -> Flow {
        let yielded = match self.mode {
            RowMode::Shortest | RowMode::Strict => self.index != 0,
            RowMode::Longest { yielded } => yielded,
            RowMode::StrictEnd => false,
        };
        if yielded { Flow::Row } else { Flow::done() }
    }

    fn push<E>(mut self, registers: &mut [Value], value: Value) -> Result<Phase, Fault<E>> {
        let slot = registers
            .get_mut(size(self.index)?)
            .ok_or(Fault::InvalidState)?;
        self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
        *slot = value;
        Ok(Phase::Zip(self))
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
    method: IteratorMethod,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let Value::Object(id) = call.receiver else {
        return Err(Fault::InvalidState);
    };
    let mut helper = Helper {
        id,
        realms: Resumption::new(heap.realm()),
    };
    let joint = helper.joint(heap)?;
    let flow = if joint.state == GeneratorState::Executing {
        return Ok(WorkStep::Run(CallStep::Complete(TYPE_ERROR)));
    } else if joint.state == GeneratorState::Completed || joint.count == 0 {
        Flow::done()
    } else if method == IteratorMethod::HelperReturn {
        helper.enter(host, budget, heap, true)?;
        helper.close(host, budget, heap, DONE)?
    } else if let JointKind::Concat(active) = joint.kind {
        helper.enter(host, budget, heap, false)?;
        let phase = active.map_or(Phase::Open(0), Phase::Concat);
        helper.advance(host, budget, heap, &mut [], phase, None)?
    } else {
        return Ok(WorkStep::Prepare {
            slots: size(joint.count)?,
            resume: Resume {
                helper,
                next: Next::Prepared,
            },
        });
    };
    pin!(helper.report(host, budget, heap, &[], flow)).await
}

fn size<E>(value: u32) -> Result<usize, Fault<E>> {
    usize::try_from(value).map_err(|_| Fault::Overflow)
}
