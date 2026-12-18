//! ECMA-262 Array.fromAsync. Only the VM parks frames and schedules jobs.
#![no_std]

use core::pin::pin;

use jillclimb_array_from::{Factory, Operation};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::WellKnownSymbol;
use jillclimb_iterator_record::{Progress, Record};
use jillclimb_policy::{Budget, Fault};
use jillclimb_promise_objects::{AsyncOutput, Capability};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

pub type Step = Operation<Resume>;

/// Retain only guest handles and the stage of the current callback.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    output: AsyncOutput,
    stage: Stage,
}

impl Resume {
    pub const fn capability(&self) -> Capability {
        self.output.capability()
    }

    pub const fn take_output(&mut self) -> Value {
        self.output.take_output()
    }

    const fn at(self, stage: Stage) -> Self {
        Self { stage, ..self }
    }

    /// A saved factory must already have returned its promise.
    pub fn parked(&self) -> Option<jillclimb_array_from::Parked> {
        if let Stage::Factory(next) = self.stage
            && matches!(self.output, AsyncOutput::Returned(_))
        {
            next.parked()
        } else {
            None
        }
    }

    pub fn restore(cap: Capability, parked: jillclimb_array_from::Parked) -> Option<Self> {
        Some(Self {
            output: AsyncOutput::Returned(cap),
            stage: Stage::Factory(parked.resume()?),
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Method(Protocol),
    Open(Protocol, jillclimb_iterator_record::Resume),
    Factory(jillclimb_array_from::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Protocol {
    Async,
    Sync,
}

enum Open {
    Lookup(Protocol),
    Method(Protocol, Value),
    Iterator(Protocol, Progress),
}

impl Open {
    /// Capture next before constructing the result. Only a nullish
    /// method permits lookup of the fallback protocol.
    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        items: Value,
    ) -> Result<Acquired, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            self = match self {
                Self::Lookup(protocol) => {
                    let symbol = match protocol {
                        Protocol::Async => WellKnownSymbol::AsyncIterator,
                        Protocol::Sync => WellKnownSymbol::Iterator,
                    };
                    let key = PropertyKey::Symbol(heap.well_known(symbol)?);
                    let step = pin!(jillclimb_proxy_trap::read_key_v(
                        host, budget, heap, items, key
                    ))
                    .await?;
                    let CallStep::Complete(BuiltinStep::Return(method)) = step else {
                        return Ok(Acquired::Step(
                            step.map_resume(|()| Stage::Method(protocol)),
                        ));
                    };
                    Self::Method(protocol, method)
                }
                Self::Method(protocol, Value::Undefined | Value::Null) => match protocol {
                    Protocol::Async => Self::Lookup(Protocol::Sync),
                    Protocol::Sync => return Ok(Acquired::Record(None)),
                },
                Self::Method(protocol, method) => {
                    let progress = Record::from_method(host, budget, heap, items, method)?;
                    Self::Iterator(protocol, progress)
                }
                Self::Iterator(protocol, Progress::Step(step)) => {
                    return Ok(Acquired::Step(
                        step.map_resume(|next| Stage::Open(protocol, next)),
                    ));
                }
                Self::Iterator(Protocol::Sync, Progress::Opened(record)) => {
                    let next = record.next_method().map_or(Value::Undefined, Value::Object);
                    let wrapper = pin!(jillclimb_async_iterator::wrap(
                        host,
                        budget,
                        heap,
                        record.iterator(),
                        next
                    ))
                    .await?;
                    Self::Iterator(
                        Protocol::Async,
                        Record::direct(host, budget, heap, wrapper)?,
                    )
                }
                Self::Iterator(Protocol::Async, Progress::Opened(record)) => {
                    return Ok(Acquired::Record(Some(record)));
                }
                Self::Iterator(_, Progress::Value(_) | Progress::Done) => {
                    return Err(Fault::InvalidState);
                }
            };
        }
    }
}

enum Acquired {
    Record(Option<Record>),
    Step(CallStep<Stage>),
}

/// Enter or resume the native frame. Only guest completions settle
/// the promise. Terminal faults propagate through the outer Result.
pub async fn invoke<H, C>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    is_constructor: C,
    next: Option<(Resume, Result<Value, Value>)>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
    C: Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
{
    budget.charge_fuel(host, 1).await?;
    let (state, event) = if let Some((state, result)) = next {
        let (Ok(value) | Err(value)) = result;
        heap.check_value(value)?;
        (state, Some((state.stage, result)))
    } else {
        if call.new_target.is_some() {
            return Ok(Step::Run(CallStep::Complete(TYPE_ERROR)));
        }
        let cap = pin!(Capability::intrinsic(host, budget, heap)).await?;
        let state = Resume {
            output: AsyncOutput::Initial(cap),
            stage: Stage::Method(Protocol::Async),
        };
        (state, None)
    };
    let op = pin!(proceed(host, budget, heap, call, is_constructor, event)).await?;
    let Operation::Run(CallStep::Complete(done)) = op else {
        return Ok(op.map_resume(|stage| state.at(stage)));
    };
    let result = match done {
        BuiltinStep::Return(value) => Ok(value),
        BuiltinStep::Throw(reason) => Err(reason),
        BuiltinStep::Error(kind) => {
            Err(pin!(jillclimb_bootstrap::guest_error(host, budget, heap, kind)).await?)
        }
    };
    Ok(Step::Settle(state.output, result))
}

async fn proceed<H, C>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    is_constructor: C,
    event: Option<(Stage, Result<Value, Value>)>,
) -> Result<Operation<Stage>, Fault<H::Error>>
where
    H: HeapHost,
    C: Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
{
    let mut factory = Factory::new(host, budget, heap, call, &is_constructor);
    let open = match event {
        Some((Stage::Factory(next), result)) => {
            let op = pin!(factory.proceed(next, result)).await?;
            return Ok(op.map_resume(Stage::Factory));
        }
        Some((Stage::Open(protocol, next), result)) => {
            Open::Iterator(protocol, next.resume(host, budget, heap, result)?)
        }
        Some((Stage::Method(protocol), Ok(method))) => Open::Method(protocol, method),
        Some((Stage::Method(_), Err(reason))) => {
            return Ok(Operation::Run(CallStep::Complete(BuiltinStep::Throw(
                reason,
            ))));
        }
        None if !factory.valid_mapper()? => {
            return Ok(Operation::Run(CallStep::Complete(TYPE_ERROR)));
        }
        None => Open::Lookup(Protocol::Async),
    };
    let record = match pin!(open.run(host, budget, heap, call.arg(0))).await? {
        Acquired::Record(record) => record,
        Acquired::Step(step) => return Ok(Operation::Run(step)),
    };
    let mut factory = Factory::new(host, budget, heap, call, is_constructor);
    let op = pin!(factory.start_async(record)).await?;
    Ok(op.map_resume(Stage::Factory))
}
