//! Observable `RegExp` split operations on explicit guest frames.

#![no_std]

use core::ops::{ControlFlow, Range};
use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_regexp_exec::RegExpAccess;
use jillclimb_regexp_index::advance;
use jillclimb_regexp_result::{Element, List};
use jillclimb_regexp_steps::{Op, suspend};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// All addresses refer to the running realm. No heap slice crosses a guest call.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Waiting>);

#[derive(Clone, Copy, Debug)]
enum Waiting {
    Input(ObjectId, Value, jillclimb_regexp_steps::Resume),
    Species(Arguments, jillclimb_regexp_species::Resume),
    Setup(Setup),
    Scan(Scan, Pending),
    Grow(Scan, Element, Operation),
}

#[derive(Clone, Copy, Debug)]
struct Arguments {
    input: Value,
    limit: Value,
}

impl Arguments {
    async fn construct<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        step: Result<jillclimb_regexp_species::Step, Fault<H::Error>>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut request = match step? {
            jillclimb_regexp_species::Step::Ready(request) => request,
            jillclimb_regexp_species::Step::Other(step) => {
                return Ok(WorkStep::Run(suspend(heap, step, Resume, |p| {
                    Waiting::Species(self, p)
                })?));
            }
        };
        if !request.modes.sticky {
            request.flags = pin!(jillclimb_regexp_species::with_sticky(
                host,
                budget,
                heap,
                request.flags
            ))
            .await?;
        }
        let next = Waiting::Setup(Setup::Construct(self, request.modes.unicode));
        Ok(WorkStep::Run(
            request.forward(Resume(heap.suspend_getter(next)?)),
        ))
    }
}

#[derive(Clone, Copy, Debug)]
struct Matcher {
    input: Value,
    id: ObjectId,
    unicode: bool,
}

#[derive(Clone, Copy, Debug)]
enum Setup {
    Construct(Arguments, bool),
    Limit(Matcher, jillclimb_regexp_steps::Resume),
}

impl Setup {
    async fn start<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<Start, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (matcher, step) = match self {
            Self::Construct(args, unicode) => {
                let Value::Object(id) = value else {
                    return Ok(Start::Run(CallStep::Complete(TYPE_ERROR)));
                };
                let matcher = Matcher {
                    input: args.input,
                    id,
                    unicode,
                };
                let step = if matches!(args.limit, Value::Undefined) {
                    CallStep::Complete(BuiltinStep::Return(Value::Number(f64::from(u32::MAX))))
                } else {
                    pin!(jillclimb_regexp_steps::begin(
                        host,
                        budget,
                        heap,
                        Op::Number(args.limit)
                    ))
                    .await?
                };
                (matcher, step)
            }
            Self::Limit(matcher, pending) => {
                let step = pin!(jillclimb_regexp_steps::resume(
                    host,
                    budget,
                    heap,
                    pending,
                    Ok(value)
                ))
                .await?;
                (matcher, step)
            }
        };
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(Start::Run(suspend(heap, step, Resume, |p| {
                Waiting::Setup(Self::Limit(matcher, p))
            })?));
        };
        let Value::Number(number) = value else {
            return Err(Fault::InvalidState);
        };
        let scan = Scan {
            matcher,
            limit: jillclimb_binary::to_uint32(number),
            count: 0,
            start: 0,
            cursor: 0,
        };
        Ok(Start::Scan(scan))
    }
}

// Leave the limit conversion's native frame before the first search.
enum Start {
    Run(CallStep<Resume>),
    Scan(Scan),
}

#[derive(Clone, Copy, Debug)]
struct Scan {
    matcher: Matcher,
    limit: u32,
    count: u32,
    start: usize,
    cursor: usize,
}

impl Scan {
    fn slots<E>(self) -> Result<usize, Fault<E>> {
        let n = usize::try_from(self.count).map_err(|_| Fault::Overflow)?;
        n.checked_mul(2).ok_or(Fault::Overflow)
    }

    fn next_pair<E>(self) -> Result<Range<usize>, Fault<E>> {
        let start = self.slots()?;
        let slots = start.checked_add(2).ok_or(Fault::Overflow)?;
        Ok(start..slots)
    }

    const fn search(self, size: usize) -> Task {
        if self.count == self.limit {
            Task::Next(Operation::Finish)
        } else if size == 0 {
            Task::Next(Operation::Exec)
        } else if self.cursor < size {
            Task::Next(Operation::Set)
        } else {
            Task::Append(
                Element::Substring {
                    start: self.start,
                    end: size,
                },
                Operation::Finish,
            )
        }
    }

    fn advance<E>(&mut self, input: &[u16]) -> Result<Task, Fault<E>> {
        self.cursor = advance(input, self.cursor, self.matcher.unicode).ok_or(Fault::Overflow)?;
        Ok(Task::Next(Operation::Search))
    }

    fn receive<E>(&mut self, input: &[u16], op: Operation, value: Value) -> Result<Task, Fault<E>> {
        match op {
            Operation::Set => Ok(Task::Next(Operation::Exec)),
            Operation::Exec => match value {
                Value::Null if input.is_empty() => Ok(Task::Append(
                    Element::Substring { start: 0, end: 0 },
                    Operation::Finish,
                )),
                Value::Object(_) if input.is_empty() => Ok(Task::Next(Operation::Finish)),
                Value::Null => self.advance(input),
                Value::Object(id) => Ok(Task::Next(Operation::End(id))),
                Value::Undefined
                | Value::Boolean(_)
                | Value::Number(_)
                | Value::String(_)
                | Value::Symbol(_)
                | Value::BigInt(_) => Err(Fault::InvalidState),
            },
            Operation::End(matched) => {
                let end = integer(value)?.min(input.len());
                if end == self.start {
                    return self.advance(input);
                }
                let text = Element::Substring {
                    start: self.start,
                    end: self.cursor,
                };
                self.start = end;
                self.cursor = end;
                Ok(Task::Append(text, Operation::Length(matched)))
            }
            Operation::Length(matched) => {
                let len = integer(value)?;
                Ok(Task::Next(if len > 1 {
                    Operation::Capture {
                        matched,
                        at: 1,
                        len,
                    }
                } else {
                    Operation::Search
                }))
            }
            Operation::Capture { matched, at, len } => {
                let at = at.checked_add(1).ok_or(Fault::Overflow)?;
                let next = if at < len {
                    Operation::Capture { matched, at, len }
                } else {
                    Operation::Search
                };
                Ok(Task::Append(Element::Capture(value), next))
            }
            Operation::Search | Operation::Finish => Err(Fault::InvalidState),
        }
    }

    async fn request<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        op: Operation,
    ) -> Result<CallStep<Pending>, Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        let id = self.matcher.id;
        let property = match op {
            Operation::Set => Op::SetIndex(id, number(self.cursor)?),
            Operation::Exec => {
                return Pending::wrap(
                    pin!(jillclimb_regexp_exec::begin_primitive(
                        host,
                        budget,
                        heap,
                        id,
                        self.matcher.input
                    ))
                    .await,
                    Pending::Exec,
                );
            }
            Operation::End(_) => Op::LastLength(id),
            Operation::Length(matched) => Op::GetLength(matched),
            Operation::Capture { matched, at, .. } => Op::GetIndex(matched, at),
            Operation::Search | Operation::Finish => return Err(Fault::InvalidState),
        };
        Pending::wrap(
            pin!(jillclimb_regexp_steps::begin(host, budget, heap, property)).await,
            |p| Pending::Property(op, p),
        )
    }

    /// Return the required register capacity before changing the pending row.
    fn append<E>(
        &mut self,
        registers: &mut [Value],
        element: Element,
    ) -> Result<Option<usize>, Fault<E>> {
        let pair = self.next_pair()?;
        let slots = pair.end;
        let Some([first, second]) = registers.get_mut(pair) else {
            return Ok(Some(slots));
        };
        let count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
        // Undefined is never a substring offset. Captures can be
        // arbitrary guest values, including undefined itself.
        (*first, *second) = match element {
            Element::Substring { start, end } => (number(start)?, number(end)?),
            Element::Capture(value) => (Value::Undefined, value),
        };
        self.count = count;
        Ok(None)
    }

    /// Only the private offsets and already observed captures are revisited.
    /// No guest code runs during either pass or during publication.
    async fn publish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &[Value],
        mut size: List,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let prefix = registers.get(..self.slots()?).ok_or(Fault::Capacity)?;
        let (entries, _) = prefix.as_chunks::<2>();
        pin!(fill(host, budget, &mut size.count(heap)?, entries)).await?;
        pin!(size.reserve(host, budget, heap)).await?;
        let mut writer = size.write(host, budget, heap)?;
        pin!(fill(host, budget, &mut writer.pass(), entries)).await?;
        let (batch, array) = writer.finish()?;
        if size.length() != self.count {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        batch.commit();
        Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
            Value::Object(array),
        ))))
    }
}

#[derive(Clone, Copy, Debug)]
enum Operation {
    Search,
    Set,
    Exec,
    End(ObjectId),
    Length(ObjectId),
    Capture {
        matched: ObjectId,
        at: usize,
        len: usize,
    },
    Finish,
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    Property(Operation, jillclimb_regexp_steps::Resume),
    Exec(jillclimb_regexp_exec::Resume),
}

impl Pending {
    /// An exec continuation cannot carry a capture index or property operation.
    const fn operation(self) -> Operation {
        match self {
            Self::Property(op, _) => op,
            Self::Exec(_) => Operation::Exec,
        }
    }

    // Embed a completed request after its future releases the native stack.
    fn wrap<T, E>(
        result: Result<CallStep<T>, Fault<E>>,
        resume: impl FnOnce(T) -> Self,
    ) -> Result<CallStep<Self>, Fault<E>>
    where
        T: Copy,
    {
        Ok(result?.map_resume(resume))
    }

    async fn receive<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
    {
        match self {
            Self::Property(op, state) => Self::wrap(
                pin!(jillclimb_regexp_steps::resume(
                    host,
                    budget,
                    heap,
                    state,
                    Ok(value)
                ))
                .await,
                |p| Self::Property(op, p),
            ),
            Self::Exec(state) => Self::wrap(
                pin!(jillclimb_regexp_exec::resume(
                    host,
                    budget,
                    heap,
                    state,
                    Ok(value)
                ))
                .await,
                Self::Exec,
            ),
        }
    }
}

enum Task {
    Next(Operation),
    Append(Element, Operation),
    Resumed(Pending, Value),
}

fn number<E>(n: usize) -> Result<Value, Fault<E>> {
    Ok(Value::Number(
        Length::new(n).ok_or(Fault::Overflow)?.number(),
    ))
}

fn integer<E>(value: Value) -> Result<usize, Fault<E>> {
    if let Value::Number(n) = value
        && let Some(length) = Length::from_exact(n)
    {
        return Ok(length.get());
    }
    Err(Fault::InvalidState)
}

async fn fill<H>(
    host: &H,
    budget: &mut Budget,
    list: &mut jillclimb_regexp_result::Pass<'_, H>,
    entries: &[[Value; 2]],
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    for &[first, second] in entries {
        let element = if matches!(first, Value::Undefined) {
            Element::Capture(second)
        } else {
            Element::Substring {
                start: integer(first)?,
                end: integer(second)?,
            }
        };
        pin!(list.append(host, budget, element)).await?;
    }
    Ok(())
}

/// Start `RegExp.prototype[Symbol.split]`. Use the private matcher while
/// execution is inert. Its Unsupported exit precedes any observable effect.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    check: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() {
        return Ok(WorkStep::Run(CallStep::Complete(TYPE_ERROR)));
    }
    let Value::Object(receiver) = call.receiver else {
        return Ok(WorkStep::Run(CallStep::Complete(TYPE_ERROR)));
    };
    let step = pin!(jillclimb_regexp_steps::begin(
        host,
        budget,
        heap,
        Op::Text(call.arg(0))
    ))
    .await;
    pin!(input(
        host,
        budget,
        heap,
        receiver,
        call.arg(1),
        step,
        check
    ))
    .await
}

async fn input<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: ObjectId,
    limit: Value,
    step: Result<CallStep<jillclimb_regexp_steps::Resume>, Fault<H::Error>>,
    check: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    let step = step?;
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(WorkStep::Run(suspend(heap, step, Resume, |p| {
            Waiting::Input(receiver, limit, p)
        })?));
    };
    // The call now contains the converted input. Never replay its hooks.
    let call = Call {
        receiver: Value::Object(receiver),
        new_target: None,
        args: &[value, limit],
    };
    match pin!(jillclimb_regexp_split::call(host, budget, heap, call)).await {
        Ok(result) => return Ok(WorkStep::Run(CallStep::Complete(result))),
        Err(Fault::Unsupported) => {}
        Err(fault) => return Err(fault),
    }
    let args = Arguments {
        input: value,
        limit,
    };
    let step = pin!(jillclimb_regexp_species::begin_with(
        host, budget, heap, receiver, check
    ))
    .await;
    pin!(args.construct(host, budget, heap, step)).await
}

/// Continue a guest call, a construction, or growth of the register window.
/// The caller preserves the window prefix until this call exits its frame.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    state: Resume,
    result: Result<Value, Value>,
    check: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    // Finish input, species and limit conversion before the first search.
    let (mut scan, mut task) = match pin!(receive(
        host,
        budget,
        heap,
        registers.len(),
        state,
        result,
        check
    ))
    .await?
    {
        ControlFlow::Break(step) => return Ok(step),
        ControlFlow::Continue(pair) => pair,
    };
    if registers.len() < scan.slots()? {
        return Err(Fault::Capacity);
    }
    let size = List::primitive(heap, scan.matcher.input)?.ok_or(Fault::InvalidState)?;
    loop {
        budget.charge_fuel(host, 1).await?;
        let (op, step) = match task {
            Task::Next(Operation::Search) => {
                task = scan.search(size.subject(heap)?.len());
                continue;
            }
            Task::Next(Operation::Finish) => {
                return pin!(scan.publish(host, budget, heap, registers, size)).await;
            }
            Task::Append(element, next) => {
                if let Some(slots) = scan.append(registers, element)? {
                    return Ok(WorkStep::Prepare {
                        slots,
                        resume: Resume(heap.suspend_getter(Waiting::Grow(scan, element, next))?),
                    });
                }
                task = Task::Next(if scan.count == scan.limit {
                    Operation::Finish
                } else {
                    next
                });
                continue;
            }
            Task::Next(op) => (op, pin!(scan.request(host, budget, heap, op)).await),
            Task::Resumed(pending, value) => (
                pending.operation(),
                pin!(pending.receive(host, budget, heap, value)).await,
            ),
        };
        match step {
            Ok(CallStep::Complete(BuiltinStep::Return(value))) => {
                task = scan.receive(size.subject(heap)?, op, value)?;
            }
            Ok(step) => {
                return Ok(WorkStep::Run(suspend(heap, step, Resume, |p| {
                    Waiting::Scan(scan, p)
                })?));
            }
            Err(error) => return Err(error),
        }
    }
}

async fn receive<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    capacity: usize,
    state: Resume,
    result: Result<Value, Value>,
    check: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<ControlFlow<WorkStep<Resume>, (Scan, Task)>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    let saved = state.0.enter(heap)?;
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(ControlFlow::Break(WorkStep::Run(CallStep::Complete(
            BuiltinStep::Throw(value),
        ))));
    }
    let (scan, task) = match saved {
        Waiting::Input(receiver, limit, pending) => {
            let result = pin!(jillclimb_regexp_steps::resume(
                host,
                budget,
                heap,
                pending,
                Ok(value)
            ))
            .await;
            return pin!(input(host, budget, heap, receiver, limit, result, check))
                .await
                .map(ControlFlow::Break);
        }
        Waiting::Species(args, pending) => {
            let result = pin!(jillclimb_regexp_species::resume_with(
                host,
                budget,
                heap,
                pending,
                Ok(value),
                check
            ))
            .await;
            return pin!(args.construct(host, budget, heap, result))
                .await
                .map(ControlFlow::Break);
        }
        Waiting::Setup(setup) => match pin!(setup.start(host, budget, heap, value)).await {
            Ok(Start::Run(step)) => return Ok(ControlFlow::Break(WorkStep::Run(step))),
            Ok(Start::Scan(scan)) => (scan, Task::Next(Operation::Search)),
            Err(error) => return Err(error),
        },
        Waiting::Scan(scan, pending) => (scan, Task::Resumed(pending, value)),
        Waiting::Grow(scan, element, next) => {
            if !matches!(value, Value::Undefined) {
                return Err(Fault::InvalidState);
            }
            if capacity < scan.next_pair()?.end {
                return Err(Fault::Capacity);
            }
            (scan, Task::Append(element, next))
        }
    };
    Ok(ControlFlow::Continue((scan, task)))
}
