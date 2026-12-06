//! ECMA-262 Array.fromAsync. Only the VM parks frames and schedules jobs.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use array_from::{Factory, Operation};
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, HeapHost};
use intrinsic::WellKnownSymbol;
use iterator_record::{Progress, Record};
use policy::{Budget, Fault, Resource};
use promise_objects::Capability;
use value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

pub type Step = Operation<Resume>;

/// Retain only guest handles and the stage of the current callback.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    cap: Capability,
    returned: bool,
    stage: Stage,
}

impl Resume {
    pub const fn capability(&self) -> Capability {
        self.cap
    }

    /// Return the promise once, at the first suspension or at completion
    /// if no await parked the frame.
    pub const fn take_output(&mut self) -> Value {
        if self.returned {
            Value::Undefined
        } else {
            self.returned = true;
            Value::Object(self.cap.promise)
        }
    }

    const fn at(self, stage: Stage) -> Self {
        Self { stage, ..self }
    }

    /// A saved factory must already have returned its promise.
    pub fn parked(&self) -> Option<array_from::Parked> {
        if let Stage::Factory(next) = self.stage
            && self.returned
        {
            next.parked()
        } else {
            None
        }
    }

    pub fn restore(cap: Capability, parked: array_from::Parked) -> Option<Self> {
        Some(Self {
            cap,
            returned: true,
            stage: Stage::Factory(parked.resume()?),
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Method(Protocol),
    Open(Protocol, iterator_record::Resume),
    Factory(array_from::Resume),
    Settled,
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
                    match pin!(access::get_v(host, budget, heap, items, key)).await? {
                        None => return Ok(Acquired::Step(CallStep::Complete(TYPE_ERROR))),
                        Some(Get::Getter(callee)) => {
                            return Ok(Acquired::Step(CallStep::Call {
                                callee,
                                receiver: items,
                                args: Arguments::None,
                                resume: Stage::Method(protocol),
                            }));
                        }
                        Some(Get::Value(method)) => Self::Method(protocol, method),
                    }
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
                    let wrapper = pin!(async_iterator::wrap(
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
    budget.charge(host, Resource::Fuel, 1)?;
    let (state, event) = if let Some((mut state, result)) = next {
        let (Ok(value) | Err(value)) = result;
        heap.check_value(value)?;
        if let Stage::Settled = state.stage {
            result.map_err(|_| Fault::InvalidState)?;
            let done = BuiltinStep::Return(state.take_output());
            return Ok(Step::Run(CallStep::Complete(done)));
        }
        (state, Some((state.stage, result)))
    } else {
        if call.new_target.is_some() {
            return Ok(Step::Run(CallStep::Complete(TYPE_ERROR)));
        }
        let cap = pin!(Capability::intrinsic(host, budget, heap)).await?;
        let state = Resume {
            cap,
            returned: false,
            stage: Stage::Method(Protocol::Async),
        };
        (state, None)
    };
    let op = pin!(proceed(host, budget, heap, call, is_constructor, event)).await?;
    let Operation::Run(CallStep::Complete(done)) = op else {
        return Ok(op.map_resume(|stage| state.at(stage)));
    };
    let callbacks = state.cap.callbacks;
    let (callee, arg) = match done {
        BuiltinStep::Return(value) => (callbacks.resolve, value),
        BuiltinStep::Throw(reason) => (callbacks.reject, reason),
        BuiltinStep::Error(kind) => {
            let reason = pin!(bootstrap::guest_error(host, budget, heap, kind)).await?;
            (callbacks.reject, reason)
        }
    };
    Ok(Step::Run(CallStep::Call {
        callee,
        receiver: Value::Undefined,
        args: Arguments::One(arg),
        resume: state.at(Stage::Settled),
    }))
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
        Some((Stage::Settled, _)) => return Err(Fault::InvalidState),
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
