//! ECMAScript iterator chunks and windows. Scratch grows on receipt
//! of values. Sliding windows retain two immutable blocks between calls.
#![no_std]

use core::pin::pin;

use jillclimb_array_like::{array_from_list, list_capacity};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{Intrinsic, IteratorMethod};
use jillclimb_iterator_argument::Width;
use jillclimb_iterator_record::{Progress, Record};
use jillclimb_iterator_result::Resumption;
use jillclimb_iterator_state::{BufferKind, Buffered, State};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const DONE: BuiltinStep = BuiltinStep::Return(Value::Undefined);

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    pending: Pending,
    realms: Resumption,
}

impl Resume {
    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge_fuel(host, 1).await?;
        self.realms.activate(heap)?;
        let mut cx = Context {
            host,
            budget,
            heap,
            realms: self.realms,
        };
        let work = match self.pending {
            Pending::Begin(method) => pin!(cx.begin(call, method)).await,
            Pending::Record(phase, pending) => {
                let item = pending.resume(host, cx.budget, cx.heap, result)?;
                cx.accept(phase, item, registers.len())
            }
            Pending::Store(visit, len, value) => cx.store(visit, len, value, registers, result),
        }?;
        let realms = cx.realms;
        let (helper, output) = match work {
            Work::Step(step) => return Ok(step.map_resume(|pending| Self { pending, realms })),
            Work::Create(buffer) => {
                let prototype = heap.intrinsic(Intrinsic::IteratorHelperPrototype)?;
                pin!(heap.reserve(host, budget, 1, 0)).await?;
                let kind = ObjectKind::IteratorHelper(State::Buffered(buffer));
                return heap
                    .create_object(host, budget, kind, Some(prototype))
                    .map(return_object);
            }
            Work::Report(helper, output) => (helper, output),
        };
        let Some((slots, units)) = output.capacity(registers.len()) else {
            return Err(Fault::Overflow);
        };
        pin!(heap.reserve(host, budget, slots, units)).await?;
        output
            .publish(host, budget, heap, realms, helper, registers)
            .map(return_object)
    }
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    Begin(IteratorMethod),
    Record(Phase, jillclimb_iterator_record::Resume),
    Store(Visit, usize, Value),
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Open(Buffered),
    Next(Visit),
    Close(Option<ObjectId>),
}

#[derive(Clone, Copy, Debug)]
struct Visit {
    helper: ObjectId,
    buffer: Buffered,
}

impl Visit {
    fn width<E>(self) -> Result<usize, Fault<E>> {
        usize::try_from(self.buffer.width.get()).map_err(|_| Fault::Overflow)
    }

    fn prepare<E>(self, len: usize, value: Value) -> Result<Work, Fault<E>> {
        let width = self.width()?;
        let slots = if matches!(self.buffer.kind, BufferKind::Sliding { .. }) {
            if len != 0 {
                return Err(Fault::InvalidState);
            }
            width
        } else {
            if len >= width {
                return Err(Fault::InvalidState);
            }
            len.checked_add(1).ok_or(Fault::Overflow)?
        };
        Ok(Work::Step(WorkStep::Prepare {
            slots,
            resume: Pending::Store(self, slots, value),
        }))
    }

    const fn finish(self, len: usize) -> Work {
        let partial = matches!(
            self.buffer.kind,
            BufferKind::Chunks { .. } | BufferKind::Windows { partial: true }
        );
        let output = if partial && len > 0 {
            Output::Partial
        } else {
            Output::Done
        };
        Work::Report(self.helper, output)
    }
}

enum Work {
    Step(WorkStep<Pending>),
    Create(Buffered),
    Report(ObjectId, Output),
}

#[derive(Clone, Copy)]
enum Output {
    Done,
    Partial,
    Full(Buffered),
}

impl Output {
    fn capacity(self, len: usize) -> Option<(usize, usize)> {
        let (slots, units) = if matches!(self, Self::Done) {
            (0, 0)
        } else {
            list_capacity(len)?
        };
        let history = if let Self::Full(buffer) = self {
            match buffer.kind {
                BufferKind::Windows { .. } if len > 1 => len,
                BufferKind::Sliding { tail: Some(_), .. } => 1,
                BufferKind::Sliding { tail: None, .. } => 2,
                BufferKind::Chunks { .. } | BufferKind::Windows { .. } => 0,
            }
        } else {
            0
        };
        Some((
            slots
                .checked_add(jillclimb_iterator_result::SLOTS)?
                .checked_add(history)?,
            units.checked_add(jillclimb_iterator_result::UNITS)?,
        ))
    }

    /// Commit the row and its retained history together after storage is reserved.
    fn publish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        realms: Resumption,
        helper: ObjectId,
        registers: &[Value],
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut batch = heap.batch();
        let done = matches!(self, Self::Done);
        let value = if done {
            Value::Undefined
        } else {
            Value::Object(array_from_list(host, budget, &mut batch, registers)?)
        };
        let result = realms.create(host, budget, &mut batch, value, done)?;
        // A final partial row exhausts its source. Neither next nor
        // return may step or close that source again.
        let state = if let Self::Full(mut buffer) = self {
            buffer.kind = retain(host, budget, &mut batch, buffer.kind, registers)?;
            State::Buffered(buffer)
        } else {
            State::Completed
        };
        batch.commit_kind(host, budget, helper, ObjectKind::IteratorHelper(state))?;
        Ok(result)
    }
}

struct Context<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    realms: Resumption,
}

impl<H: HeapHost> Context<'_, H> {
    fn store(
        &mut self,
        visit: Visit,
        len: usize,
        value: Value,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<Work, Fault<H::Error>> {
        if len != registers.len() || !matches!(result, Ok(Value::Undefined)) {
            return Err(Fault::InvalidState);
        }
        let (last, prefix) = registers.split_last_mut().ok_or(Fault::InvalidState)?;
        *last = value;
        if let BufferKind::Sliding { full, tail } = visit.buffer.kind {
            self.load_history(full, tail, prefix)?;
        }
        if len == visit.width()? {
            Ok(Work::Report(visit.helper, Output::Full(visit.buffer)))
        } else {
            self.read(visit, len)
        }
    }

    async fn begin(
        &mut self,
        call: Call<'_>,
        method: IteratorMethod,
    ) -> Result<Work, Fault<H::Error>> {
        let Value::Object(iterator) = call.receiver else {
            return Ok(Work::Step(WorkStep::Run(CallStep::Complete(TYPE_ERROR))));
        };
        if matches!(
            method,
            IteratorMethod::HelperNext | IteratorMethod::HelperReturn
        ) {
            return self.helper(iterator, method == IteratorMethod::HelperReturn);
        }
        let role = if method == IteratorMethod::Chunks {
            Width::Chunk
        } else if method == IteratorMethod::Windows {
            Width::Window
        } else {
            return Err(Fault::InvalidState);
        };
        let issue = match role.read(call.arg(0)) {
            Ok(width) => {
                let kind = match role {
                    Width::Chunk => Some(BufferKind::Chunks { yielded: false }),
                    Width::Window => self
                        .partial(call.arg(1))?
                        .map(|partial| BufferKind::Windows { partial }),
                };
                if let Some(kind) = kind {
                    let buffer = Buffered {
                        iterator,
                        next: None,
                        width,
                        kind,
                    };
                    let opened = Record::direct(self.host, self.budget, self.heap, iterator)?;
                    return self.accept(Phase::Open(buffer), opened, 0);
                }
                Diagnostic::Type("undersized must be 'only-full', 'allow-partial' or undefined")
            }
            Err(issue) => issue,
        };
        let id = pin!(issue.create(self.host, self.budget, self.heap)).await?;
        self.close(iterator, None, BuiltinStep::Throw(Value::Object(id)))
    }

    fn partial(&self, option: Value) -> Result<Option<bool>, Fault<H::Error>> {
        if matches!(option, Value::Undefined) {
            return Ok(Some(false));
        }
        if let Value::String(id) = option {
            let units = self.heap.string(id)?;
            if units == b"only-full".map(u16::from) {
                return Ok(Some(false));
            }
            if units == b"allow-partial".map(u16::from) {
                return Ok(Some(true));
            }
        }
        Ok(None)
    }

    fn helper(&mut self, helper: ObjectId, returning: bool) -> Result<Work, Fault<H::Error>> {
        let ObjectKind::IteratorHelper(State::Buffered(buffer)) = self.heap.kind(helper)? else {
            return Err(Fault::InvalidState);
        };
        let state = if returning && !buffer.yielded() {
            State::Completed
        } else {
            self.realms.enter(self.heap, helper)?;
            State::Executing
        };
        self.set(helper, state)?;
        if returning {
            self.close(buffer.iterator, Some(helper), DONE)
        } else {
            self.read(Visit { helper, buffer }, 0)
        }
    }

    fn set(&mut self, helper: ObjectId, state: State) -> Result<(), Fault<H::Error>> {
        self.heap.transition(self.host, self.budget, helper, |_| {
            Ok(ObjectKind::IteratorHelper(state))
        })
    }

    fn read(&mut self, visit: Visit, len: usize) -> Result<Work, Fault<H::Error>> {
        let record = Record::captured(visit.buffer.iterator, visit.buffer.next);
        let item = record.step(self.host, self.budget, self.heap)?;
        self.accept(Phase::Next(visit), item, len)
    }

    fn close(
        &mut self,
        iterator: ObjectId,
        helper: Option<ObjectId>,
        outcome: BuiltinStep,
    ) -> Result<Work, Fault<H::Error>> {
        let item =
            jillclimb_iterator_record::close(self.host, self.budget, self.heap, iterator, outcome)?;
        self.accept(Phase::Close(helper), item, 0)
    }

    fn accept(
        &mut self,
        phase: Phase,
        item: Progress,
        len: usize,
    ) -> Result<Work, Fault<H::Error>> {
        match (phase, item) {
            (_, Progress::Step(step)) => {
                if let CallStep::Complete(outcome) = step {
                    match phase {
                        Phase::Close(Some(helper)) if matches!(outcome, BuiltinStep::Return(_)) => {
                            return Ok(Work::Report(helper, Output::Done));
                        }
                        Phase::Close(Some(helper)) | Phase::Next(Visit { helper, .. }) => {
                            self.set(helper, State::Completed)?;
                        }
                        Phase::Close(None) | Phase::Open(_) => (),
                    }
                }
                Ok(Work::Step(WorkStep::Run(
                    step.map_resume(|pending| Pending::Record(phase, pending)),
                )))
            }
            (Phase::Open(mut buffer), Progress::Opened(record)) => {
                buffer.next = record.next_method();
                Ok(Work::Create(buffer))
            }
            (Phase::Next(visit), Progress::Value(value)) => visit.prepare(len, value),
            (Phase::Next(visit), Progress::Done) => Ok(visit.finish(len)),
            _ => Err(Fault::InvalidState),
        }
    }

    fn load_history(
        &mut self,
        full: u32,
        tail: Option<u32>,
        dst: &mut [Value],
    ) -> Result<(), Fault<H::Error>> {
        let list = self.heap.argument_list_at(full)?;
        self.heap
            .copy_arguments(self.host, self.budget, list, dst)?;
        let Some(tail) = tail else {
            return Ok(());
        };
        let list = self.heap.argument_list_at(tail)?;
        let count = self.heap.argument_count(list)?;
        if count == 0 || count >= dst.len() {
            return Err(Fault::InvalidState);
        }
        // Discard one old value for each new one before appending the tail.
        for (target, source) in (count..dst.len()).enumerate() {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            let value = *dst.get(source).ok_or(Fault::InvalidState)?;
            *dst.get_mut(target).ok_or(Fault::InvalidState)? = value;
        }
        let start = dst.len().checked_sub(count).ok_or(Fault::InvalidState)?;
        self.heap.copy_arguments(
            self.host,
            self.budget,
            list,
            dst.get_mut(start..).ok_or(Fault::InvalidState)?,
        )
    }
}

/// Both prototype methods and suspended buffered helpers share dispatch.
/// The regular helper handler covers executing and completed receivers.
pub fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: IteratorMethod,
    call: Call<'_>,
) -> impl Future<Output = Result<WorkStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    Resume {
        pending: Pending::Begin(method),
        realms: Resumption::new(heap.realm()),
    }
    .resume(host, budget, heap, call, &mut [], Ok(Value::Undefined))
}

fn retain<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    kind: BufferKind,
    items: &[Value],
) -> Result<BufferKind, Fault<H::Error>>
where
    H: HeapHost,
{
    // Width-one windows never need history and produce the same rows as chunks.
    if items.len() == 1 || matches!(kind, BufferKind::Chunks { .. }) {
        return Ok(BufferKind::Chunks { yielded: true });
    }
    let rest = items.get(1..).ok_or(Fault::InvalidState)?;
    if let BufferKind::Sliding { full, tail } = kind {
        let list = if let Some(tail) = tail {
            heap.argument_list_at(tail)?
        } else {
            heap.extend_list(host, budget, None)?
        };
        let last = *rest.last().ok_or(Fault::InvalidState)?;
        let list = heap.extend_list(host, budget, Some((list, last)))?;
        if heap.argument_count(list)? == rest.len() {
            return Ok(BufferKind::Sliding {
                full: list.index(),
                tail: None,
            });
        }
        return Ok(BufferKind::Sliding {
            full,
            tail: Some(list.index()),
        });
    }
    let mut list = heap.extend_list(host, budget, None)?;
    for &value in rest {
        list = heap.extend_list(host, budget, Some((list, value)))?;
    }
    Ok(BufferKind::Sliding {
        full: list.index(),
        tail: None,
    })
}

const fn return_object(id: ObjectId) -> WorkStep<Resume> {
    WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::Object(id))))
}
