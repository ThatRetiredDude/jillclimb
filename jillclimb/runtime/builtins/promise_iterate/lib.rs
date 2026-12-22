//! Synchronous iterator consumption for Promise combinators. Guest effects
//! suspend the consumer on the VM stack. Terminal faults bypass closing and
//! rejection, including when a user-defined iterator is already open.
#![no_std]

use core::pin::pin;

use jillclimb_bootstrap::guest_error;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_iterator_record::{Acquisition, Progress, Record};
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
pub struct Resume(Origin, Next);

/// Promise helpers and capabilities refer to one heap layout and use
/// the intrinsic constructors of the realm that suspended the call.
#[derive(Clone, Copy, Debug)]
pub struct Origin(jillclimb_heap::PendingGetter<jillclimb_value::RealmId>);

impl Origin {
    pub fn capture<H>(heap: &mut Heap<H>) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.suspend_getter(heap.realm()).map(Self)
    }

    pub fn gc(&mut self, gc: &mut jillclimb_gc::Gc<'_>) -> jillclimb_gc::Result {
        self.0.gc(gc)
    }

    pub fn enter<H>(self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if self.0.enter(heap)? != heap.realm() {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Close(Capability, jillclimb_iterator_record::Closing),
    Resolve(Capability, ObjectId, Value, Option<Kind>),
    Open(Configuration, jillclimb_iterator_record::Opening),
    Iterator(Consumer, jillclimb_iterator_record::Resume),
    Element(Consumer),
    Then(Consumer, Value, Callbacks),
    Continue(Consumer),
    Finalized(Capability),
    Returned(ObjectId),
}

#[derive(Clone, Copy, Debug)]
struct Configuration {
    promise: ObjectId,
    ctor: ObjectId,
    resolve: ObjectId,
    combinator: Combinator,
}

impl Configuration {
    const fn capability(self) -> Capability {
        let callbacks = match self.combinator {
            Combinator::Race(pair) => pair,
            Combinator::Ordered(collector) => collector.callbacks(),
        };
        Capability {
            promise: self.promise,
            callbacks,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Combinator {
    Race(Callbacks),
    Ordered(Collector),
}

#[derive(Clone, Copy, Debug)]
struct Consumer {
    config: Configuration,
    record: Record,
}

impl Configuration {
    fn acquired<E>(self, first: Acquisition) -> Result<Action, Fault<E>> {
        match first {
            Acquisition::Opened(record) => Ok(Action::Step(Consumer {
                config: self,
                record,
            })),
            Acquisition::Step(step) => {
                Action::pending(self.capability(), step.map_resume(|r| Next::Open(self, r)))
            }
        }
    }
}

impl Consumer {
    /// A throwing `IteratorStepValue` is already done. Only an abrupt
    /// completion from consuming a value requires `IteratorClose`.
    fn accept<E>(self, progress: Progress) -> Result<Action, Fault<E>> {
        match progress {
            Progress::Done => Ok(Action::Done(self.config)),
            Progress::Value(value) => Ok(Action::call(
                self.config.resolve,
                Value::Object(self.config.ctor),
                Arguments::One(value),
                Next::Element(self),
            )),
            Progress::Step(step) => Action::pending(
                self.config.capability(),
                step.map_resume(|r| Next::Iterator(self, r)),
            ),
        }
    }
}

enum Action {
    Yield(CallStep<Next>),
    Open(Configuration, Value),
    Step(Consumer),
    Then(Consumer, Value),
    Done(Configuration),
    Close(Consumer, BuiltinStep),
    Error(Capability, ErrorKind),
}

impl Action {
    fn closing<E>(
        capability: Capability,
        step: CallStep<jillclimb_iterator_record::Closing>,
    ) -> Result<Self, Fault<E>> {
        Self::pending(capability, step.map_resume(|r| Next::Close(capability, r)))
    }
    const fn pending<E>(capability: Capability, step: CallStep<Next>) -> Result<Self, Fault<E>> {
        match step {
            CallStep::Complete(BuiltinStep::Error(kind)) => Ok(Self::Error(capability, kind)),
            CallStep::Complete(BuiltinStep::Throw(reason)) => Ok(Self::reject(capability, reason)),
            CallStep::Complete(BuiltinStep::Return(_)) => Err(Fault::InvalidState),
            CallStep::Call { .. } | CallStep::Forward { .. } => Ok(Self::Yield(step)),
        }
    }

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
            resume: next,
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
            Task::Resume(next, result) => self.advance(next.1, result),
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
                Ok(Action::Yield(step.map_resume(|()| next)))
            }
        }
    }

    fn step(&mut self, consumer: Consumer) -> Result<Action, Fault<H::Error>> {
        let progress = consumer.record.step(self.host, self.budget, self.heap)?;
        consumer.accept(Progress::Step(progress))
    }

    fn close(
        &mut self,
        consumer: Consumer,
        reason: BuiltinStep,
    ) -> Result<Action, Fault<H::Error>> {
        let progress = consumer
            .record
            .close(self.host, self.budget, self.heap, reason)?;
        Action::closing(consumer.config.capability(), progress)
    }

    fn advance(
        &mut self,
        next: Next,
        result: Result<Value, Value>,
    ) -> Result<Action, Fault<H::Error>> {
        match next {
            Next::Close(capability, next) => {
                let step = next.resume(self.host, self.budget, self.heap, result)?;
                Action::closing(capability, step)
            }
            Next::Open(config, next) => {
                config.acquired(next.resume(self.host, self.budget, self.heap, result)?)
            }
            Next::Iterator(consumer, resume) => {
                consumer.accept(resume.resume(self.host, self.budget, self.heap, result)?)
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
                            promise: capability.promise,
                            ctor,
                            resolve,
                            combinator: match kind {
                                Some(kind) => Combinator::Ordered(Collector::new(
                                    self.heap,
                                    kind,
                                    capability.callbacks,
                                )?),
                                None => Combinator::Race(capability.callbacks),
                            },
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
    let origin = match task {
        Task::Start { .. } => Origin::capture(heap)?,
        Task::Resume(Resume(origin, _), _) => {
            origin.enter(heap)?;
            origin
        }
    };
    let mut c = Context { host, budget, heap };
    let mut action = pin!(c.start(task)).await?;
    loop {
        c.budget.charge_fuel(host, 1).await?;
        action = match action {
            Action::Yield(step) => return Ok(step.map_resume(|next| Resume(origin, next))),
            Action::Open(config, iterable) => {
                let progress = pin!(Record::open(host, c.budget, c.heap, iterable)).await?;
                config.acquired(progress)
            }
            Action::Step(consumer) => c.step(consumer),
            Action::Done(config) => {
                let cap = config.capability();
                if let Combinator::Ordered(collector) = config.combinator
                    && let Some(delivery) = pin!(collector.finish(host, c.budget, c.heap)).await?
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
                let pair = match &mut consumer.config.combinator {
                    Combinator::Race(pair) => *pair,
                    Combinator::Ordered(collector) => {
                        pin!(collector.register(host, c.budget, c.heap)).await?
                    }
                };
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
