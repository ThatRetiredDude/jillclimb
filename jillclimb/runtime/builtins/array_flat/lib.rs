//! `FlattenIntoArray`. A suspended traversal retains each parent
//! source, captured length and next position in the native frame window.
#![no_std]

use core::pin::pin;

use jillclimb_binary::to_integer_saturating;
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_value::{ObjectId, Value};

const WIDTH: usize = 3;
const TYPE_ERROR: Step = Step::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

type Step = WorkStep<Phase>;

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Flat,
    FlatMap,
}

/// Only a guest call or a checked growth of the work window suspends
/// the traversal. All state survives by value.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Phase>);

#[derive(Clone, Copy, Debug)]
enum Operation {
    Flat(Value),
    FlatMap { mapper: Value, this_arg: Value },
}

// Finish argument and species conversion before polling the traversal.
enum Ready {
    Create(Input, Traversal),
    Step(Step),
    Walk(Walk, Action),
}

impl Ready {
    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let step = loop {
            match self {
                Self::Create(input, traversal) => {
                    self = pin!(input.create(host, budget, heap, traversal)).await?;
                }
                Self::Step(step) => break step,
                Self::Walk(walk, action) => {
                    break pin!(walk.run(host, budget, heap, registers, action)).await?;
                }
            }
        };
        step.try_map_resume(|next| heap.suspend_getter(next).map(Resume))
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Length(Operation, Value, jillclimb_array_length::Resume),
    Depth(Input, jillclimb_primitive::Resume),
    Species(Source, Traversal, jillclimb_array_species::Resume),
    Walk(Walk, Pending),
}

#[derive(Clone, Copy, Debug)]
enum Traversal {
    Flat(usize),
    Map(ObjectId, Value),
}

impl Traversal {
    const fn depth(self) -> usize {
        match self {
            Self::Flat(depth) => depth,
            Self::Map(..) => 1,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Input {
    receiver: Value,
    length: Length,
}

impl Input {
    fn depth<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<Ready, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(Ready::Step(Step::Run(
                step.map_resume(|r| Phase::Depth(self, r)),
            )));
        };
        let Some(n) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
            return Ok(Ready::Step(TYPE_ERROR));
        };
        // Positive infinity and larger finite depths saturate beyond
        // the number of parent triples a 64-bit work window can hold.
        let depth = usize::try_from(to_integer_saturating(n)).unwrap_or(0);
        Ok(Ready::Create(self, Traversal::Flat(depth)))
    }

    async fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        traversal: Traversal,
    ) -> Result<Ready, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (object, step) = if let Value::Object(object) = self.receiver {
            let step = pin!(jillclimb_array_species::begin(
                host, budget, heap, object, 0
            ))
            .await?;
            (object, step)
        } else if self.length.get() == 0 {
            let result = pin!(jillclimb_array_species::array_create(
                host, budget, heap, 0, None
            ))
            .await?;
            return Ok(Ready::Step(Step::Run(CallStep::Complete(result))));
        } else {
            pin!(heap.reserve(host, budget, 2, 0)).await?;
            let mut batch = heap.batch();
            let (object, target) =
                jillclimb_array_species::boxed_in(host, budget, &mut batch, self.receiver, 0)?;
            budget.check(host)?;
            batch.commit();
            (
                object,
                CallStep::Complete(BuiltinStep::Return(Value::Object(target))),
            )
        };
        let source = Source {
            object,
            length: self.length,
            index: 0,
        };
        constructed(source, traversal, step)
    }
}

#[derive(Clone, Copy, Debug)]
struct Walk {
    source: Source,
    target: ObjectId,
    output: usize,
    traversal: Traversal,
    level: usize,
    slots: usize,
}

impl Walk {
    fn push<E>(&mut self, registers: &mut [Value], child: Source) -> Result<(), Fault<E>> {
        let (parents, _) = registers.as_chunks_mut::<WIDTH>();
        let parent = parents.get_mut(self.level).ok_or(Fault::Capacity)?;
        *parent = self.source.encode()?;
        self.level = self.level.checked_add(1).ok_or(Fault::Overflow)?;
        self.source = child;
        Ok(())
    }

    fn pop<E>(&mut self, registers: &mut [Value]) -> Result<(), Fault<E>> {
        self.level = self.level.checked_sub(1).ok_or(Fault::InvalidState)?;
        let (parents, _) = registers.as_chunks_mut::<WIDTH>();
        let parent = parents.get_mut(self.level).ok_or(Fault::Capacity)?;
        self.source = Source::decode(parent)?;
        *parent = [Value::Undefined; WIDTH];
        Ok(())
    }

    fn descend<E>(
        &mut self,
        registers: &mut [Value],
        object: ObjectId,
        length: Length,
    ) -> Result<Action, Fault<E>> {
        if length.get() == 0 {
            return Ok(Action::Read(None));
        }
        let child = Source {
            object,
            length,
            index: 0,
        };
        let slots = self
            .level
            .checked_add(1)
            .and_then(|n| n.checked_mul(WIDTH))
            .ok_or(Fault::Overflow)?;
        if slots > self.slots {
            self.slots = slots;
            return Ok(Action::Yield(Step::Prepare {
                slots,
                resume: Phase::Walk(*self, Pending::Grow(child)),
            }));
        }
        self.push(registers, child)?;
        Ok(Action::Read(None))
    }

    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        mut action: Action,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            budget.charge_fuel(host, 1).await?;
            action = match action {
                Action::Read(returned) => {
                    if self.source.index == self.source.length.get() {
                        if self.level == 0 {
                            return Ok(Step::Run(CallStep::Complete(BuiltinStep::Return(
                                Value::Object(self.target),
                            ))));
                        }
                        self.pop(registers)?;
                        heap.check_value(Value::Object(self.source.object))?;
                        Action::Read(None)
                    } else {
                        pin!(self.read(host, budget, heap, returned)).await?
                    }
                }
                Action::Element(value) => pin!(self.element(host, budget, heap, value)).await?,
                Action::Child(object, returned) => {
                    pin!(self.child(host, budget, heap, registers, object, returned)).await?
                }
                Action::Yield(step) => return Ok(step),
            };
        }
    }

    async fn read<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        returned: Option<(jillclimb_array_read::Resume, Value)>,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Source { object, index, .. } = self.source;
        let step = if let Some((next, value)) = returned {
            pin!(next.resume(host, budget, heap, value)).await?
        } else {
            pin!(jillclimb_array_read::begin(
                host,
                budget,
                heap,
                object,
                index,
                jillclimb_array_read::Mode::Sparse
            ))
            .await?
        };
        if let jillclimb_array_read::Step::Invoke(step) = step {
            return Ok(Action::Yield(Step::Run(
                step.map_resume(|r| Phase::Walk(*self, Pending::Read(r))),
            )));
        }
        self.source.index = index.checked_add(1).ok_or(Fault::Overflow)?;
        let jillclimb_array_read::Step::Value(value) = step else {
            return Ok(Action::Read(None));
        };
        if self.level == 0
            && let Traversal::Map(callee, receiver) = self.traversal
        {
            let i = Length::new(index).ok_or(Fault::InvalidState)?;
            return Ok(Action::Yield(Step::Run(CallStep::Call {
                callee,
                receiver,
                args: Arguments::Three([value, Value::Number(i.number()), Value::Object(object)]),
                resume: Phase::Walk(*self, Pending::Mapper),
            })));
        }
        Ok(Action::Element(value))
    }

    async fn element<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        // IsArray can throw for a revoked proxy, so never check a
        // leaf or check a value before mapping it.
        if self.level < self.traversal.depth()
            && let Value::Object(object) = value
        {
            let Some(flatten) = jillclimb_array_like::is_array(host, budget, heap, value)? else {
                return Ok(Action::Yield(TYPE_ERROR));
            };
            if flatten {
                return Ok(Action::Child(object, None));
            }
        }
        if self.output >= Length::MAX.get() {
            return Ok(Action::Yield(TYPE_ERROR));
        }
        let step = pin!(jillclimb_array_write::begin(
            host,
            budget,
            heap,
            self.target,
            self.output,
            jillclimb_array_write::Action::Define(value)
        ))
        .await?;
        self.output = self.output.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(if let Some(step) = step {
            Action::Yield(Step::Run(
                step.map_resume(|r| Phase::Walk(*self, Pending::Write(r))),
            ))
        } else {
            Action::Read(None)
        })
    }

    async fn child<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &mut [Value],
        object: ObjectId,
        returned: Option<(jillclimb_array_length::Resume, Value)>,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let step = if let Some((next, value)) = returned {
            pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?
        } else {
            pin!(jillclimb_array_length::begin(host, budget, heap, object)).await?
        };
        match step {
            jillclimb_array_length::Step::Invoke(step) => {
                Ok(Action::Yield(Step::Run(step.map_resume(|r| {
                    Phase::Walk(*self, Pending::Child(object, r))
                }))))
            }
            jillclimb_array_length::Step::Length(length) => self.descend(registers, object, length),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    Read(jillclimb_array_read::Resume),
    Mapper,
    Child(ObjectId, jillclimb_array_length::Resume),
    Write(jillclimb_array_write::Resume),
    Grow(Source),
}

enum Action {
    Yield(Step),
    Read(Option<(jillclimb_array_read::Resume, Value)>),
    Element(Value),
    Child(ObjectId, Option<(jillclimb_array_length::Resume, Value)>),
}

/// A parent cursor can contain a generic receiver's full safe-integer
/// extent, even after earlier getters have shortened the source.
#[derive(Clone, Copy, Debug)]
struct Source {
    object: ObjectId,
    length: Length,
    index: usize,
}

impl Source {
    fn encode<E>(self) -> Result<[Value; WIDTH], Fault<E>> {
        let index = Length::new(self.index).ok_or(Fault::InvalidState)?;
        Ok([
            Value::Object(self.object),
            Value::Number(self.length.number()),
            Value::Number(index.number()),
        ])
    }

    fn decode<E>(slots: &[Value; WIDTH]) -> Result<Self, Fault<E>> {
        if let [
            Value::Object(object),
            Value::Number(length),
            Value::Number(index),
        ] = *slots
            && let Some(length) = Length::from_exact(length)
            && let Some(index) = Length::from_exact(index)
            && index.get() > 0
            && index.get() <= length.get()
        {
            return Ok(Self {
                object,
                length,
                index: index.get(),
            });
        }
        Err(Fault::InvalidState)
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let ready = pin!(start(host, budget, heap, method, call)).await?;
    pin!(ready.run(host, budget, heap, &mut [])).await
}

async fn start<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<Ready, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() {
        return Ok(Ready::Step(TYPE_ERROR));
    }
    let Some(mut object) = Receiver::new(call.receiver) else {
        return Ok(Ready::Step(TYPE_ERROR));
    };
    let operation = match method {
        Method::Flat => Operation::Flat(call.arg(0)),
        Method::FlatMap => Operation::FlatMap {
            mapper: call.arg(0),
            this_arg: call.arg(1),
        },
    };
    let step = pin!(jillclimb_array_length::of(host, budget, heap, &mut object)).await?;
    pin!(length(host, budget, heap, operation, object.value(), step)).await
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
    heap.check_payer(budget)?;
    let phase = resume.0.enter(heap)?;
    let ready = pin!(advance(host, budget, heap, registers, phase, result)).await?;
    pin!(ready.run(host, budget, heap, registers)).await
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    phase: Phase,
    result: Result<Value, Value>,
) -> Result<Ready, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let slots = match phase {
        Phase::Walk(walk, _) => walk.slots,
        Phase::Length(..) | Phase::Depth(..) | Phase::Species(..) => 0,
    };
    if registers.len() != slots {
        return Err(Fault::Capacity);
    }
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(Ready::Step(Step::Run(CallStep::Complete(
                BuiltinStep::Throw(reason),
            ))));
        }
    };
    heap.check_value(value)?;
    let (mut walk, pending) = match phase {
        Phase::Length(operation, object, next) => {
            let step = pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            return pin!(length(host, budget, heap, operation, object, step)).await;
        }
        Phase::Depth(input, next) => {
            let step = pin!(jillclimb_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            return input.depth(host, budget, heap, step);
        }
        Phase::Species(source, traversal, next) => {
            let step = pin!(jillclimb_array_species::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            return constructed(source, traversal, step);
        }
        Phase::Walk(walk, pending) => (walk, pending),
    };
    let action = match pending {
        Pending::Read(next) => Action::Read(Some((next, value))),
        Pending::Mapper => Action::Element(value),
        Pending::Child(object, next) => Action::Child(object, Some((next, value))),
        Pending::Write(next) => {
            if !next.accepted(value)? {
                return Ok(Ready::Step(TYPE_ERROR));
            }
            Action::Read(None)
        }
        Pending::Grow(child) => {
            if !matches!(value, Value::Undefined) {
                return Err(Fault::InvalidState);
            }
            walk.push(registers, child)?;
            Action::Read(None)
        }
    };
    Ok(Ready::Walk(walk, action))
}

async fn length<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    operation: Operation,
    receiver: Value,
    step: jillclimb_array_length::Step,
) -> Result<Ready, Fault<H::Error>>
where
    H: HeapHost,
{
    let length = match step {
        jillclimb_array_length::Step::Length(n) => n,
        jillclimb_array_length::Step::Invoke(step) => {
            return Ok(Ready::Step(Step::Run(
                step.map_resume(|r| Phase::Length(operation, receiver, r)),
            )));
        }
    };
    let input = Input { receiver, length };
    let arg = match operation {
        Operation::Flat(depth) => depth,
        Operation::FlatMap { mapper, this_arg } => {
            let Value::Object(callee) = mapper else {
                return Ok(Ready::Step(TYPE_ERROR));
            };
            if !heap.kind(callee)?.is_callable() {
                return Ok(Ready::Step(TYPE_ERROR));
            }
            let traversal = Traversal::Map(callee, this_arg);
            return Ok(Ready::Create(input, traversal));
        }
    };
    let step = if matches!(arg, Value::Undefined) {
        CallStep::Complete(BuiltinStep::Return(Value::Number(1.0)))
    } else {
        pin!(jillclimb_primitive::begin(
            host,
            budget,
            heap,
            arg,
            Hint::Number
        ))
        .await?
    };
    input.depth(host, budget, heap, step)
}

fn constructed<E>(
    source: Source,
    traversal: Traversal,
    step: CallStep<jillclimb_array_species::Resume>,
) -> Result<Ready, Fault<E>> {
    let CallStep::Complete(BuiltinStep::Return(result)) = step else {
        return Ok(Ready::Step(Step::Run(
            step.map_resume(|r| Phase::Species(source, traversal, r)),
        )));
    };
    let Value::Object(target) = result else {
        return Err(Fault::InvalidState);
    };
    let walk = Walk {
        source,
        target,
        output: 0,
        traversal,
        level: 0,
        slots: 0,
    };
    Ok(Ready::Walk(walk, Action::Read(None)))
}
