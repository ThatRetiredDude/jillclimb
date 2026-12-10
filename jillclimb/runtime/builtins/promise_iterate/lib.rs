//! Synchronous iterator consumption for Promise combinators. Guest effects
//! suspend the consumer on the VM stack. Terminal faults bypass closing and
//! rejection, including when a user-defined iterator is already open.
#![no_std]

use core::pin::pin;

use jillclimb_bootstrap::guest_error;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_iterator_record::{Progress, Record};
use jillclimb_jobs::Callbacks;
use jillclimb_policy::{Budget, Fault};
use jillclimb_promise_aggregate::Collector;
use jillclimb_promise_elements::Kind;
use jillclimb_promise_objects::Capability;
use jillclimb_value::{ObjectId, Value};

#[derive(Clone, Copy)]
pub enum Task {
    Start {
        capability: Capability,
        ctor: ObjectId,
        iterable: Value,
        kind: Option<Kind>,
    },
    Resume(Resume, Result<Value, Value>),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Resolve(Capability, ObjectId, Value, Option<Kind>),
    Iterator(Phase, jillclimb_iterator_record::Resume),
    Element(Consumer),
    Then(Consumer, Value, Callbacks),
    Continue(Consumer),
    Finalized(Capability),
    Returned(ObjectId),
}

#[derive(Clone, Copy, Debug)]
struct Configuration {
    capability: Capability,
    ctor: ObjectId,
    resolve: ObjectId,
    collector: Option<Collector>,
}

#[derive(Clone, Copy, Debug)]
struct Consumer {
    config: Configuration,
    record: Record,
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Open(Configuration),
    Step(Consumer),
    Close(Capability),
}

impl Phase {
    const fn capability(self) -> Capability {
        match self {
            Self::Open(config) | Self::Step(Consumer { config, .. }) => config.capability,
            Self::Close(capability) => capability,
        }
    }

    /// A throwing `IteratorStepValue` is already done. Only an abrupt
    /// completion from consuming a value requires `IteratorClose`.
    fn accept<E>(self, progress: Progress) -> Result<Action, Fault<E>> {
        match progress {
            Progress::Opened(record) => {
                let Self::Open(config) = self else {
                    return Err(Fault::InvalidState);
                };
                Ok(Action::Step(Consumer { config, record }))
            }
            Progress::Value(value) => {
                let Self::Step(consumer) = self else {
                    return Err(Fault::InvalidState);
                };
                Ok(Action::call(
                    consumer.config.resolve,
                    Value::Object(consumer.config.ctor),
                    Arguments::One(value),
                    Next::Element(consumer),
                ))
            }
            Progress::Done => {
                let Self::Step(consumer) = self else {
                    return Err(Fault::InvalidState);
                };
                Ok(Action::Done(consumer.config))
            }
            Progress::Step(CallStep::Complete(BuiltinStep::Error(kind))) => {
                Ok(Action::Error(self.capability(), kind))
            }
            Progress::Step(CallStep::Complete(BuiltinStep::Throw(reason))) => {
                Ok(Action::reject(self.capability(), reason))
            }
            Progress::Step(CallStep::Complete(BuiltinStep::Return(_))) => Err(Fault::InvalidState),
            Progress::Step(step) => Ok(Action::Yield(
                step.map_resume(|next| Resume(Next::Iterator(self, next))),
            )),
        }
    }
}

enum Action {
    Yield(CallStep<Resume>),
    Open(Configuration, Value),
    Step(Consumer),
    Then(Consumer, Value),
    Done(Configuration),
    Close(Consumer, BuiltinStep),
    Error(Capability, ErrorKind),
}

impl Action {
    const fn returned(object: ObjectId) -> Self {
        Self::Yield(CallStep::Complete(BuiltinStep::Return(Value::Object(
            object,
        ))))
    }

    const fn call(callee: ObjectId, receiver: Value, args: Arguments, next: Next) -> Self {
        Self::Yield(CallStep::Call {
            callee,
            receiver,
            args,
            resume: Resume(next),
        })
    }

    const fn reject(cap: Capability, reason: Value) -> Self {
        Self::call(
            cap.callbacks.reject,
            Value::Undefined,
            Arguments::One(reason),
            Next::Returned(cap.promise),
        )
    }
}

struct Context<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
}

impl<H: HeapHost> Context<'_, H> {
    async fn start(&mut self, task: Task) -> Result<Action, Fault<H::Error>> {
        match task {
            Task::Start {
                capability,
                ctor,
                iterable,
                kind,
            } => {
                let step = pin!(jillclimb_proxy_trap::read_named(
                    self.host,
                    self.budget,
                    self.heap,
                    ctor,
                    &b"resolve".map(u16::from)
                ))
                .await?;
                self.read(
                    step,
                    Next::Resolve(capability, ctor, iterable, kind),
                    |kind| Action::Error(capability, kind),
                )
            }
            Task::Resume(next, result) => self.advance(next.0, result),
        }
    }

    fn read(
        &mut self,
        step: CallStep<()>,
        next: Next,
        error: impl FnOnce(ErrorKind) -> Action,
    ) -> Result<Action, Fault<H::Error>> {
        match step {
            CallStep::Complete(BuiltinStep::Return(value)) => self.advance(next, Ok(value)),
            CallStep::Complete(BuiltinStep::Throw(reason)) => self.advance(next, Err(reason)),
            CallStep::Complete(BuiltinStep::Error(kind)) => Ok(error(kind)),
            CallStep::Call { .. } | CallStep::Forward { .. } => {
                Ok(Action::Yield(step.map_resume(|()| Resume(next))))
            }
        }
    }

    fn step(&mut self, consumer: Consumer) -> Result<Action, Fault<H::Error>> {
        let progress = consumer.record.step(self.host, self.budget, self.heap)?;
        Phase::Step(consumer).accept(progress)
    }

    fn close(
        &mut self,
        consumer: Consumer,
        reason: BuiltinStep,
    ) -> Result<Action, Fault<H::Error>> {
        let progress = consumer
            .record
            .close(self.host, self.budget, self.heap, reason)?;
        Phase::Close(consumer.config.capability).accept(progress)
    }

    fn advance(
        &mut self,
        next: Next,
        result: Result<Value, Value>,
    ) -> Result<Action, Fault<H::Error>> {
        match next {
            Next::Iterator(phase, resume) => {
                phase.accept(resume.resume(self.host, self.budget, self.heap, result)?)
            }
            Next::Finalized(capability) => match result {
                Ok(_) => Ok(Action::returned(capability.promise)),
                Err(reason) => Ok(Action::reject(capability, reason)),
            },
            Next::Returned(object) => match result {
                Ok(_) => Ok(Action::returned(object)),
                Err(reason) => Ok(Action::Yield(CallStep::Complete(BuiltinStep::Throw(
                    reason,
                )))),
            },
            Next::Resolve(capability, ctor, iterable, kind) => {
                let value = match result {
                    Ok(value) => value,
                    Err(reason) => return Ok(Action::reject(capability, reason)),
                };
                if let Value::Object(resolve) = value
                    && self.heap.kind(resolve)?.is_callable()
                {
                    Ok(Action::Open(
                        Configuration {
                            capability,
                            ctor,
                            resolve,
                            collector: kind.map(Collector::new),
                        },
                        iterable,
                    ))
                } else {
                    Ok(Action::Error(capability, ErrorKind::Type))
                }
            }
            Next::Element(consumer) => match result {
                Ok(value) => Ok(Action::Then(consumer, value)),
                Err(reason) => Ok(Action::Close(consumer, BuiltinStep::Throw(reason))),
            },
            Next::Then(consumer, receiver, pair) => {
                let value = match result {
                    Ok(value) => value,
                    Err(reason) => return Ok(Action::Close(consumer, BuiltinStep::Throw(reason))),
                };
                if let Value::Object(method) = value
                    && self.heap.kind(method)?.is_callable()
                {
                    let args =
                        Arguments::Two([Value::Object(pair.resolve), Value::Object(pair.reject)]);
                    Ok(Action::call(
                        method,
                        receiver,
                        args,
                        Next::Continue(consumer),
                    ))
                } else {
                    Ok(Action::Close(consumer, BuiltinStep::Error(ErrorKind::Type)))
                }
            }
            Next::Continue(consumer) => match result {
                Ok(_) => Ok(Action::Step(consumer)),
                Err(reason) => Ok(Action::Close(consumer, BuiltinStep::Throw(reason))),
            },
        }
    }
}

/// Continue a combinator after constructing its result capability or
/// returning from one of its guest operations.
pub async fn run<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    task: Task,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut c = Context { host, budget, heap };
    let mut action = pin!(c.start(task)).await?;
    loop {
        c.budget.charge_fuel(host, 1).await?;
        action = match action {
            Action::Yield(step) => return Ok(step),
            Action::Open(config, iterable) => {
                let progress = pin!(Record::open(host, c.budget, c.heap, iterable)).await?;
                Phase::Open(config).accept(progress)
            }
            Action::Step(consumer) => c.step(consumer),
            Action::Done(config) => {
                let cap = config.capability;
                if let Some(collector) = config.collector
                    && let Some(delivery) =
                        pin!(collector.finish(host, c.budget, c.heap, cap.callbacks)).await?
                {
                    Ok(Action::call(
                        delivery.callee,
                        Value::Undefined,
                        Arguments::One(Value::Object(delivery.argument)),
                        Next::Finalized(cap),
                    ))
                } else {
                    Ok(Action::returned(cap.promise))
                }
            }
            Action::Then(mut consumer, receiver) => {
                let mut pair = consumer.config.capability.callbacks;
                if let Some(collector) = &mut consumer.config.collector {
                    pair = pin!(collector.register(host, c.budget, c.heap, pair)).await?;
                }
                let step = pin!(jillclimb_proxy_trap::read_named_v(
                    host,
                    c.budget,
                    c.heap,
                    receiver,
                    &b"then".map(u16::from)
                ))
                .await?;
                c.read(step, Next::Then(consumer, receiver, pair), |kind| {
                    Action::Close(consumer, BuiltinStep::Error(kind))
                })
            }
            Action::Close(consumer, reason) => c.close(consumer, reason),
            Action::Error(capability, kind) => {
                let error = pin!(guest_error(host, c.budget, c.heap, kind)).await?;
                Ok(Action::reject(capability, error))
            }
        }?;
    }
}
