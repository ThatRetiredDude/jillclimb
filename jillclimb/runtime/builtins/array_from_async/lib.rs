//! ECMA-262 Array.fromAsync. Only the VM parks frames and schedules jobs.
#![no_std]

use core::pin::pin;

use jillclimb_array_from::{Factory, Inputs, Operation};
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind, Request};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::WellKnownSymbol;
use jillclimb_iterator_record::{Acquisition, Record};
use jillclimb_jobs::AwaitOutput;
use jillclimb_policy::{Budget, Fault};
use jillclimb_promise_objects::{AsyncOutput, Capability};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

pub type Step = jillclimb_async_step::AsyncStep<Resume>;

/// The factory stage and output belong to one heap, including after restore.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    output: AsyncOutput,
    stage: Stage,
}

impl Resume {
    pub fn restore<H>(
        heap: &Heap<H>,
        owner: ObjectId,
        expected: Capability,
        parked: jillclimb_array_from::Parked,
        arguments: &[Value],
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let output = AsyncOutput::restore(heap, owner, expected)?;
        if heap.await_callbacks(parked.output())? != expected.callbacks {
            return Err(Fault::InvalidState);
        }
        Ok(Self {
            output,
            stage: Stage::Factory(parked.resume(heap, arguments)?),
        })
    }

    pub fn gc_parked(self, gc: &mut jillclimb_gc::Gc<'_>) -> jillclimb_gc::Result<Self> {
        let Stage::Factory(next) = self.stage else {
            return Err(Fault::InvalidState);
        };
        Ok(Self {
            output: self.output.gc_parked(gc)?,
            stage: Stage::Factory(next.gc_parked(gc)?),
        })
    }

    pub const fn callbacks(&self) -> AwaitOutput {
        self.output.callbacks()
    }

    /// Return the promise once, at the first suspension or at completion
    /// if no await parked the frame.
    pub fn take_output<H>(&mut self, heap: &Heap<H>) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.output.take_output(heap)
    }

    /// A saved factory must already have returned its promise.
    pub fn parked<H>(
        &self,
        heap: &Heap<H>,
    ) -> Result<(Capability, jillclimb_array_from::Parked), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (cap, initial) = self.output.settlement(heap)?;
        if let Stage::Factory(next) = self.stage
            && initial.is_none()
            && let Some(parked) = next.parked(heap)?
        {
            Ok((cap, parked))
        } else {
            Err(Fault::InvalidState)
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Open(Inputs, Pending),
    Factory(jillclimb_array_from::AsyncResume),
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    Method(Protocol),
    Iterator(Protocol, jillclimb_iterator_record::Opening),
}

#[derive(Clone, Copy, Debug)]
enum Protocol {
    Async,
    Sync,
}

enum Open {
    Lookup(Protocol),
    Method(Protocol, Value),
    Iterator(Protocol, Acquisition),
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
                            step.map_resume(|()| Pending::Method(protocol)),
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
                    Self::Iterator(protocol, Acquisition::Step(progress))
                }
                Self::Iterator(protocol, Acquisition::Step(step)) => {
                    return Ok(Acquired::Step(
                        step.map_resume(|next| Pending::Iterator(protocol, next)),
                    ));
                }
                Self::Iterator(Protocol::Sync, Acquisition::Opened(record)) => {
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
                Self::Iterator(Protocol::Async, Acquisition::Opened(record)) => {
                    return Ok(Acquired::Record(Some(record)));
                }
            };
        }
    }
}

enum Acquired {
    Record(Option<Record>),
    Step(CallStep<Pending>),
}

/// Enter or resume the native frame. Only guest completions settle
/// the promise. Terminal faults propagate through the outer Result.
pub async fn invoke<H, C>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    request: Request<'_, Resume>,
    is_constructor: C,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
    C: Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
{
    heap.check_payer(budget)?;
    if let Request::Resume(state, _) = &request {
        heap.await_callbacks(state.callbacks())?;
    }
    budget.charge_fuel(host, 1).await?;
    let (output, step) = match request {
        Request::Begin(call) => {
            if call.new_target.is_some() {
                return Ok(Step::Run(CallStep::Complete(TYPE_ERROR)));
            }
            // Issue the heap identity before publishing a Promise.
            heap.suspend_getter(())?;
            let cap = pin!(Capability::intrinsic(host, budget, heap)).await?;
            let output = AsyncOutput::initial(heap, cap)?;
            let step = if let Some(inputs) = Inputs::new(heap, call)? {
                pin!(acquire(
                    host,
                    budget,
                    heap,
                    inputs,
                    output.callbacks(),
                    Open::Lookup(Protocol::Async),
                    is_constructor
                ))
                .await?
            } else {
                Operation::Run(CallStep::Complete(TYPE_ERROR))
            };
            (output, step)
        }
        Request::Resume(state, result) => {
            let (Ok(value) | Err(value)) = result;
            heap.check_value(value)?;
            let step = match state.stage {
                Stage::Factory(next) => {
                    let mut factory = Factory::new(host, budget, heap, is_constructor);
                    pin!(factory.proceed(next, result))
                        .await?
                        .map_resume(Stage::Factory)
                }
                Stage::Open(_, Pending::Method(_)) if result.is_err() => {
                    Operation::Run(CallStep::Complete(BuiltinStep::Throw(value)))
                }
                Stage::Open(inputs, pending) => {
                    let open = match pending {
                        Pending::Method(protocol) => Open::Method(protocol, value),
                        Pending::Iterator(protocol, next) => {
                            Open::Iterator(protocol, next.resume(host, budget, heap, result)?)
                        }
                    };
                    pin!(acquire(
                        host,
                        budget,
                        heap,
                        inputs,
                        state.output.callbacks(),
                        open,
                        is_constructor
                    ))
                    .await?
                }
            };
            (state.output, step)
        }
    };
    let done = match step {
        Operation::Run(CallStep::Complete(done)) => done,
        Operation::Run(call) => {
            return Ok(Step::Run(call.map_resume(|stage| Resume { output, stage })));
        }
        Operation::Await(value, stage) => return Ok(Step::Await(value, Resume { output, stage })),
    };
    let result = match done {
        BuiltinStep::Return(value) => Ok(value),
        BuiltinStep::Throw(reason) => Err(reason),
        BuiltinStep::Error(kind) => {
            Err(pin!(jillclimb_bootstrap::guest_error(host, budget, heap, kind)).await?)
        }
    };
    Ok(Step::Settle(output, result))
}

async fn acquire<H, C>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    inputs: Inputs,
    output: AwaitOutput,
    open: Open,
    is_constructor: C,
) -> Result<Operation<Stage>, Fault<H::Error>>
where
    H: HeapHost,
    C: Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
{
    let items = inputs.items(heap)?;
    let record = match pin!(open.run(host, budget, heap, items)).await? {
        Acquired::Record(record) => record,
        Acquired::Step(step) => {
            return Ok(Operation::Run(
                step.map_resume(|reader| Stage::Open(inputs, reader)),
            ));
        }
    };
    let mut factory = Factory::new(host, budget, heap, is_constructor);
    let op = pin!(factory.start_async(inputs, record, output)).await?;
    Ok(op.map_resume(Stage::Factory))
}
