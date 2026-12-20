//! ECMAScript iterator chunks and windows. Scratch grows on receipt
//! of values. Sliding windows retain two immutable blocks between calls.
#![no_std]

use core::pin::pin;

use jillclimb_array_like::{array_from_list, list_capacity};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{BufferedMode, Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_iterator_argument::Width;
use jillclimb_iterator_record::{Acquisition, Progress, Record};
use jillclimb_iterator_result::Resumption;
use jillclimb_iterator_state::{BufferKind, Buffered, Command, State};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const DONE: BuiltinStep = BuiltinStep::Return(Value::Undefined);

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Chunks,
    Windows,
    Helper(Command),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    pending: Pending,
    origin: PendingGetter<()>,
    realms: Resumption,
}

impl Resume {
    pub const fn preserves_throw(&self) -> bool {
        matches!(&self.pending, Pending::Close(_, next) if next.preserves_throw())
    }

    pub fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> impl Future<Output = Result<WorkStep<Self>, Fault<H::Error>>>
    where
        H: HeapHost,
    {
        Dispatch::Resume(self).run(host, budget, heap, registers, result)
    }
}

enum Dispatch<'a> {
    Begin(Method, Call<'a>),
    Resume(Resume),
}

impl Dispatch<'_> {
    async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        // Identify the dispatch before putting a helper into its reading
        // state. A later reply may only spend credit or finish that helper
        // on the heap where the guest released its borrow.
        let (realms, origin) = match self {
            Self::Begin(..) => (Resumption::new(heap.realm()), heap.suspend_getter(())?),
            Self::Resume(reply) => {
                reply.origin.enter(heap)?;
                (reply.realms, reply.origin)
            }
        };
        budget.charge_fuel(host, 1).await?;
        realms.activate(heap)?;
        let mut cx = Context {
            host,
            budget,
            heap,
            realms,
        };
        let work = match self {
            Self::Begin(method, call) => pin!(cx.begin(call, method)).await,
            Self::Resume(reply) => match reply.pending {
                Pending::Close(helper, next) => {
                    let step = next.resume(host, cx.budget, cx.heap, result)?;
                    cx.closing(helper, step)
                }
                Pending::Open(iterator, mode, pending) => {
                    let first = pending.resume(host, cx.budget, cx.heap, result)?;
                    Ok(acquire(iterator, mode, first))
                }
                Pending::Next(visit, pending) => {
                    let item = pending.resume(host, cx.budget, cx.heap, result)?;
                    cx.accept(visit, item, registers.len())
                }
                Pending::Store(visit, len, value) => cx.store(visit, len, value, registers, result),
            },
        }?;
        let realms = cx.realms;
        let (helper, output) = match work {
            Work::Step(step) => {
                return Ok(step.map_resume(|pending| Resume {
                    pending,
                    origin,
                    realms,
                }));
            }
            Work::Create(iterator, next, mode) => {
                let prototype = heap.intrinsic(Intrinsic::IteratorHelperPrototype)?;
                pin!(heap.reserve(host, budget, 1, 0)).await?;
                return heap
                    .create_buffered_helper(host, budget, iterator, next, mode, Some(prototype))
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
    Close(Option<ObjectId>, jillclimb_iterator_record::Closing),
    Open(ObjectId, BufferedMode, jillclimb_iterator_record::Opening),
    Next(Visit, jillclimb_iterator_record::Resume),
    Store(Visit, usize, Value),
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
    Create(ObjectId, Option<ObjectId>, BufferedMode),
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
        let row = matches!(self, Self::Full(_)).then_some(registers);
        batch.commit_buffered_step(host, budget, helper, row)?;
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

    async fn begin(&mut self, call: Call<'_>, method: Method) -> Result<Work, Fault<H::Error>> {
        let Value::Object(iterator) = call.receiver else {
            return Ok(Work::Step(WorkStep::Run(CallStep::Complete(TYPE_ERROR))));
        };
        let role = match method {
            Method::Helper(command) => return self.helper(iterator, command == Command::Return),
            Method::Chunks => Width::Chunk,
            Method::Windows => Width::Window,
        };
        let issue = match role.read(call.arg(0)) {
            Ok(width) => {
                let mode = match role {
                    Width::Chunk => Some(BufferedMode::Chunks(width)),
                    Width::Window => self
                        .partial(call.arg(1))?
                        .map(|partial| BufferedMode::Windows { width, partial }),
                };
                if let Some(mode) = mode {
                    let opened = Record::direct(self.host, self.budget, self.heap, iterator)?;
                    return Ok(acquire(iterator, mode, opened));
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
        if !returning || buffer.yielded() {
            self.realms.enter(self.heap, helper)?;
        }
        self.heap
            .begin_buffered_step(self.host, self.budget, helper, buffer, returning)?;
        if returning {
            self.close(buffer.iterator, Some(helper), DONE)
        } else {
            self.read(Visit { helper, buffer }, 0)
        }
    }

    fn read(&mut self, visit: Visit, len: usize) -> Result<Work, Fault<H::Error>> {
        let record = Record::captured(visit.buffer.iterator, visit.buffer.next);
        let item = record.step(self.host, self.budget, self.heap)?;
        self.accept(visit, Progress::Step(item), len)
    }

    fn close(
        &mut self,
        iterator: ObjectId,
        helper: Option<ObjectId>,
        outcome: BuiltinStep,
    ) -> Result<Work, Fault<H::Error>> {
        let step = jillclimb_iterator_record::Closing::begin(
            self.host,
            self.budget,
            self.heap,
            iterator,
            outcome,
        )?;
        self.closing(helper, step)
    }

    fn closing(
        &mut self,
        helper: Option<ObjectId>,
        step: CallStep<jillclimb_iterator_record::Closing>,
    ) -> Result<Work, Fault<H::Error>> {
        if let Some(helper) = helper
            && let CallStep::Complete(outcome) = step
        {
            if matches!(outcome, BuiltinStep::Return(_)) {
                return Ok(Work::Report(helper, Output::Done));
            }
            self.heap
                .finish_buffered_step(self.host, self.budget, helper)?;
        }
        Ok(Work::Step(WorkStep::Run(
            step.map_resume(|r| Pending::Close(helper, r)),
        )))
    }

    fn accept(
        &mut self,
        visit: Visit,
        item: Progress,
        len: usize,
    ) -> Result<Work, Fault<H::Error>> {
        match item {
            Progress::Step(step) => {
                if let CallStep::Complete(_) = step {
                    self.heap
                        .finish_buffered_step(self.host, self.budget, visit.helper)?;
                }
                Ok(Work::Step(WorkStep::Run(
                    step.map_resume(|pending| Pending::Next(visit, pending)),
                )))
            }
            Progress::Value(value) => visit.prepare(len, value),
            Progress::Done => Ok(visit.finish(len)),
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
    method: Method,
    call: Call<'_>,
) -> impl Future<Output = Result<WorkStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    Dispatch::Begin(method, call).run(host, budget, heap, &mut [], Ok(Value::Undefined))
}

const fn return_object(id: ObjectId) -> WorkStep<Resume> {
    WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::Object(id))))
}

fn acquire(iterator: ObjectId, mode: BufferedMode, first: Acquisition) -> Work {
    match first {
        Acquisition::Opened(record) => Work::Create(iterator, record.next_method(), mode),
        Acquisition::Step(step) => Work::Step(WorkStep::Run(
            step.map_resume(|r| Pending::Open(iterator, mode, r)),
        )),
    }
}
