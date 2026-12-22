//! Promise methods and reaction jobs. Guest calls return to the VM, which
//! stores the continuation on its explicit stack even for native callbacks.
#![no_std]

use core::pin::pin;

use jillclimb_bootstrap::guest_error;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{Intrinsic, PromiseMethod, WellKnownSymbol};
use jillclimb_jobs::{
    Callback, Callbacks, Capture, Dispatch, Function, ImportDelivery, IssueTarget, JobContext,
    JobHost, Jobs, Promise, PromiseJob, Reaction, Reactions, RealmTarget, Resolver, Settlement,
};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_promise_elements::Kind as Collection;
use jillclimb_promise_objects::{
    Capability, Functions, attach, job_funded, new_capability, new_promise, with_resolvers,
};
use jillclimb_value::{ObjectId, PropertyKey, Value};

pub use jillclimb_call::Arguments;

/// Steps carry no borrows into guest storage.
pub type Step = CallStep<Resume>;

/// Only guest completions can be passed to a suspended builtin.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    owner: jillclimb_promise_iterate::Origin,
    next: Next,
}

impl Resume {
    /// An element has no remaining work once it calls the native
    /// resolving function. A job may transfer its reserved slot.
    pub const fn settles_element(&self) -> bool {
        matches!(self.next, Next::SettleElement)
    }

    pub const fn is_handler(&self) -> bool {
        matches!(self.next, Next::Handler(_))
    }

    /// A running reaction retains its issuing heap and any downstream
    /// resolving functions until the guest returns or throws.
    pub fn gc_handler(&mut self, gc: &mut jillclimb_gc::Gc<'_>) -> jillclimb_gc::Result {
        let Next::Handler(callbacks) = &mut self.next else {
            return Err(Fault::Unsupported);
        };
        self.owner.gc(gc)?;
        if let Some(pair) = callbacks {
            pair.gc(gc)?;
        }
        Ok(())
    }

    /// Await reactions have no user-supplied result capability.
    pub fn is_internal_handler<H>(&self, heap: &Heap<H>) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.owner.enter(heap)?;
        Ok(matches!(self.next, Next::Handler(None)))
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Forward,
    SettleElement,
    Try(ObjectId),
    Iterate(jillclimb_promise_iterate::Resume),
    Capability {
        executor: ObjectId,
        purpose: Purpose,
    },
    Settled(Delivery),
    Finally {
        ctor: ObjectId,
        original: Settlement,
    },
    Executor {
        pair: Resolver,
        returns: Delivery,
    },
    Handler(Option<Callbacks>),
    CheckIdentity {
        ctor: ObjectId,
        promise: ObjectId,
        original: Option<Settlement>,
    },
    Prototype {
        lookup: jillclimb_constructor_prototype::Lookup,
        executor: ObjectId,
    },
    Constructor(Chain),
    Species(Chain),
    Then {
        pair: Resolver,
        target: ObjectId,
        returns: Delivery,
    },
    InvokeThen {
        receiver: Value,
        first: Value,
        second: Option<Value>,
    },
}

#[derive(Clone, Copy, Debug)]
enum Delivery {
    Undefined,
    Promise(ObjectId, Option<Settlement>),
}

impl Delivery {
    const fn finish(self) -> Action {
        match self {
            Self::Undefined => Action::returned(Value::Undefined),
            Self::Promise(p, None) => Action::returned(Value::Object(p)),
            Self::Promise(promise, Some(original)) => {
                Action::Create(Create::Thunk { promise, original })
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Chain {
    Then(Then),
    Finally { source: ObjectId, handler: Value },
}

#[derive(Clone, Copy, Debug)]
struct Then {
    source: ObjectId,
    fulfilled: Option<ObjectId>,
    rejected: Option<ObjectId>,
}

#[derive(Clone, Copy, Debug)]
enum Purpose {
    Then(Then),
    WithResolvers,
    Iterate {
        ctor: ObjectId,
        iterable: Value,
        kind: Option<Collection>,
    },
    Settle(Settlement, Option<Settlement>),
}

#[derive(Clone, Copy)]
enum Create {
    Construct {
        prototype: ObjectId,
        executor: ObjectId,
    },
    Intrinsic(Purpose),
    Custom(ObjectId, Purpose),
    Captured(Capability, Purpose),
    Finally {
        source: ObjectId,
        ctor: ObjectId,
        callback: ObjectId,
    },
    Thunk {
        promise: ObjectId,
        original: Settlement,
    },
}

impl Create {
    /// Upper bounds for heap slots and UTF-16 units needed by this batch.
    const fn storage(self) -> (usize, usize) {
        match self {
            Self::Construct { .. }
            | Self::Intrinsic(Purpose::Then(_) | Purpose::Iterate { .. }) => (10, 10),
            Self::Intrinsic(Purpose::Settle(..)) => (1, 0),
            Self::Intrinsic(Purpose::WithResolvers) => (17, 30),
            Self::Custom(..) | Self::Thunk { .. } => (6, 10),
            Self::Finally { .. } => (9, 10),
            Self::Captured(_, Purpose::WithResolvers) => (7, 20),
            Self::Captured(_, Purpose::Then(_) | Purpose::Settle(..) | Purpose::Iterate { .. }) => {
                (0, 0)
            }
        }
    }

    // Finish allocating functions before polling reaction attachment. Only
    // the selected continuation and the unpublished batch survive that wait.
    fn initialize<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Batch<'_, H>,
    ) -> Result<Initialized, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let action = match self {
            Self::Intrinsic(Purpose::Settle(result, original)) => {
                let prototype = heap.intrinsic(Intrinsic::PromisePrototype)?;
                let pair = new_promise(host, budget, heap, prototype)?;
                return Ok(Initialized::Settle(pair, result, original));
            }
            Self::Intrinsic(purpose) => {
                let cap = new_capability(host, budget, heap)?;
                return Ok(Initialized::Complete(cap, purpose));
            }
            Self::Captured(cap, purpose) => return Ok(Initialized::Complete(cap, purpose)),
            Self::Finally {
                source,
                ctor,
                callback,
            } => {
                let [fulfilled, rejected] =
                    Functions::new(host, budget, heap)?.finally(ctor, callback)?;
                Action::then(
                    Value::Object(source),
                    Value::Object(fulfilled),
                    Some(Value::Object(rejected)),
                )
            }
            Self::Thunk { promise, original } => {
                let thunk = Functions::new(host, budget, heap)?.thunk(original)?;
                Action::then(Value::Object(promise), Value::Object(thunk), None)
            }
            Self::Custom(ctor, purpose) => {
                let executor = Functions::new(host, budget, heap)?.executor()?;
                Action::Yield(CallStep::Forward {
                    callee: ctor,
                    receiver: Value::Undefined,
                    new_target: Some(ctor),
                    args: jillclimb_call::Source::Values(Arguments::One(Value::Object(executor))),
                    resume: Next::Capability { executor, purpose },
                })
            }
            Self::Construct {
                prototype,
                executor,
            } => {
                let pair = new_promise(host, budget, heap, prototype)?;
                let callbacks = Functions::new(host, budget, heap)?.callbacks(pair)?;
                Action::call(
                    executor,
                    Value::Undefined,
                    arguments(callbacks),
                    Next::Executor {
                        pair,
                        returns: Delivery::Promise(pair.promise(), None),
                    },
                )
            }
        };
        Ok(Initialized::Commit(action))
    }
}

enum Initialized {
    Settle(Resolver, Settlement, Option<Settlement>),
    Complete(Capability, Purpose),
    Commit(Action),
}

enum Action {
    Yield(CallStep<Next>),
    Get(Value, Key, Next),
    Prototype {
        target: ObjectId,
        executor: ObjectId,
    },
    Create(Create),
    Iterate(jillclimb_promise_iterate::Task),
    Element(PendingGetter<ObjectId>, Value),
    Adopt(Resolver, ObjectId, ObjectId, Delivery),
    Settle(Promise, Resolver, Settlement, Delivery),
    Error(Next, ErrorKind),
}

impl Action {
    const TYPE_ERROR: Self = Self::Yield(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

    const fn returned(value: Value) -> Self {
        Self::Yield(CallStep::Complete(BuiltinStep::Return(value)))
    }

    const fn thrown(reason: Value) -> Self {
        Self::Yield(CallStep::Complete(BuiltinStep::Throw(reason)))
    }

    const fn then(receiver: Value, first: Value, second: Option<Value>) -> Self {
        Self::Get(
            receiver,
            Key::Then,
            Next::InvokeThen {
                receiver,
                first,
                second,
            },
        )
    }

    const fn call(callee: ObjectId, receiver: Value, args: Arguments, next: Next) -> Self {
        Self::Yield(CallStep::Call {
            callee,
            receiver,
            args,
            resume: next,
        })
    }
}

#[derive(Clone, Copy)]
enum Key {
    Then,
    Constructor,
    Species,
}

struct Context<'a, H: HeapHost + JobHost, C> {
    owner: jillclimb_promise_iterate::Origin,
    is_constructor: C,
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    jobs: &'a mut Jobs<H>,
}

impl<H, C> Context<'_, H, C>
where
    H: HeapHost + JobHost<RequestOwner = jillclimb_heap::RequestOwner>,
    C: Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
{
    fn start(&mut self, method: PromiseMethod, call: Call<'_>) -> Result<Action, Fault<H::Error>> {
        if let Some(target) = call.new_target {
            if method != PromiseMethod::Constructor {
                return Ok(Action::TYPE_ERROR);
            }
            let Some(executor) = self.callable(call.arg(0))? else {
                return Ok(Action::TYPE_ERROR);
            };
            return Ok(Action::Prototype { target, executor });
        }
        let first = call.arg(0);
        let catch = || Action::then(call.receiver, Value::Undefined, Some(first));
        let Value::Object(receiver) = call.receiver else {
            if method == PromiseMethod::Species {
                return Ok(Action::returned(call.receiver));
            }
            if method == PromiseMethod::Catch {
                return Ok(catch());
            }
            return Ok(Action::TYPE_ERROR);
        };
        let iterate = |kind| Purpose::Iterate {
            ctor: receiver,
            iterable: first,
            kind,
        };
        match method {
            PromiseMethod::Constructor => Ok(Action::TYPE_ERROR),
            PromiseMethod::Species => Ok(Action::returned(call.receiver)),
            PromiseMethod::Resolve => self.promise_resolve(receiver, first, None),
            PromiseMethod::Try => {
                let next = Next::Try(receiver);
                let Some(callee) = self.callable(first)? else {
                    return Ok(Action::Error(next, ErrorKind::Type));
                };
                Ok(Action::Yield(CallStep::Forward {
                    callee,
                    receiver: Value::Undefined,
                    new_target: None,
                    args: jillclimb_call::Source::Skip(1),
                    resume: next,
                }))
            }
            PromiseMethod::Reject => {
                self.capability(receiver, Purpose::Settle(Settlement::Rejected(first), None))
            }
            PromiseMethod::WithResolvers => self.capability(receiver, Purpose::WithResolvers),
            PromiseMethod::Then => {
                if !matches!(self.heap.kind(receiver)?, ObjectKind::Promise(_)) {
                    return Ok(Action::TYPE_ERROR);
                }
                let then = Then {
                    source: receiver,
                    fulfilled: self.callable(first)?,
                    rejected: self.callable(call.arg(1))?,
                };
                Ok(Action::Get(
                    Value::Object(receiver),
                    Key::Constructor,
                    Next::Constructor(Chain::Then(then)),
                ))
            }
            PromiseMethod::Catch => Ok(catch()),
            PromiseMethod::Finally => Ok(Action::Get(
                Value::Object(receiver),
                Key::Constructor,
                Next::Constructor(Chain::Finally {
                    source: receiver,
                    handler: first,
                }),
            )),
            PromiseMethod::Race => self.capability(receiver, iterate(None)),
            PromiseMethod::All => self.capability(receiver, iterate(Some(Collection::All))),
            PromiseMethod::AllSettled => {
                self.capability(receiver, iterate(Some(Collection::AllSettled)))
            }
            PromiseMethod::Any => self.capability(receiver, iterate(Some(Collection::Any))),
        }
    }

    fn callable(&self, value: Value) -> Result<Option<ObjectId>, Fault<H::Error>> {
        if let Value::Object(id) = value
            && self.heap.kind(id)?.is_callable()
        {
            return Ok(Some(id));
        }
        Ok(None)
    }

    fn promise(&self, id: ObjectId) -> Result<Promise, Fault<H::Error>> {
        let ObjectKind::Promise(promise) = self.heap.kind(id)? else {
            return Err(Fault::InvalidState);
        };
        Ok(promise)
    }

    fn promise_resolve(
        &mut self,
        ctor: ObjectId,
        value: Value,
        original: Option<Settlement>,
    ) -> Result<Action, Fault<H::Error>> {
        if let Value::Object(promise) = value
            && matches!(self.heap.kind(promise)?, ObjectKind::Promise(_))
        {
            return Ok(Action::Get(
                Value::Object(promise),
                Key::Constructor,
                Next::CheckIdentity {
                    ctor,
                    promise,
                    original,
                },
            ));
        }
        self.capability(
            ctor,
            Purpose::Settle(Settlement::Fulfilled(value), original),
        )
    }

    fn chain(&mut self, ctor: ObjectId, chain: Chain) -> Result<Action, Fault<H::Error>> {
        match chain {
            Chain::Then(then) => self.capability(ctor, Purpose::Then(then)),
            Chain::Finally { source, handler } => {
                if !(self.is_constructor)(self.budget, self.heap, ctor)? {
                    return Ok(Action::TYPE_ERROR);
                }
                let Some(callback) = self.callable(handler)? else {
                    return Ok(Action::then(Value::Object(source), handler, Some(handler)));
                };
                Ok(Action::Create(Create::Finally {
                    source,
                    ctor,
                    callback,
                }))
            }
        }
    }

    fn capability(&mut self, ctor: ObjectId, purpose: Purpose) -> Result<Action, Fault<H::Error>> {
        if ctor == self.heap.intrinsic(Intrinsic::Promise)? {
            return Ok(Action::Create(Create::Intrinsic(purpose)));
        }
        if !(self.is_constructor)(self.budget, self.heap, ctor)? {
            return Ok(Action::TYPE_ERROR);
        }
        Ok(Action::Create(Create::Custom(ctor, purpose)))
    }

    /// Consume the shared resolving cell before invoking a then getter.
    fn resolve(
        &self,
        pair: Resolver,
        outcome: Settlement,
        returns: Delivery,
    ) -> Result<Action, Fault<H::Error>> {
        let mut promise = self.promise(pair.promise())?;
        if !promise.claim(pair) {
            return Ok(returns.finish());
        }
        if let Settlement::Fulfilled(Value::Object(target)) = outcome {
            if target == pair.promise() {
                return Ok(Action::Error(
                    Next::Executor { pair, returns },
                    ErrorKind::Type,
                ));
            }
            return Ok(Action::Get(
                Value::Object(target),
                Key::Then,
                Next::Then {
                    pair,
                    target,
                    returns,
                },
            ));
        }
        Ok(Action::Settle(promise, pair, outcome, returns))
    }

    /// Reload reactions attached by a getter. With a data property the
    /// claim remains local until storage succeeds. Jobs also checks that
    /// the pair is current and claimed before every transition.
    fn resolving(&self, pair: Resolver) -> Result<Promise, Fault<H::Error>> {
        let mut promise = self.promise(pair.promise())?;
        promise.claim(pair);
        Ok(promise)
    }

    async fn read(
        &mut self,
        receiver: Value,
        key: Key,
        next: Next,
    ) -> Result<Action, Fault<H::Error>> {
        let name: &[u16] = match key {
            Key::Then => &b"then".map(u16::from),
            Key::Constructor => &b"constructor".map(u16::from),
            Key::Species => {
                let Value::Object(id) = receiver else {
                    return Err(Fault::InvalidState);
                };
                let species = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::Species)?);
                let step = jillclimb_proxy_trap::read_key(
                    self.host,
                    self.budget,
                    self.heap,
                    id,
                    species,
                    receiver,
                )?;
                return self.property(step, next);
            }
        };
        let step = pin!(jillclimb_proxy_trap::read_named_v(
            self.host,
            self.budget,
            self.heap,
            receiver,
            name
        ))
        .await?;
        self.property(step, next)
    }

    fn property(&mut self, step: CallStep<()>, next: Next) -> Result<Action, Fault<H::Error>> {
        match step {
            CallStep::Complete(BuiltinStep::Return(value)) => self.advance(next, Ok(value)),
            CallStep::Complete(BuiltinStep::Throw(reason)) => self.advance(next, Err(reason)),
            CallStep::Complete(BuiltinStep::Error(kind)) => {
                if matches!(next, Next::Then { .. }) {
                    return Ok(Action::Error(next, kind));
                }
                Ok(Action::Yield(CallStep::Complete(BuiltinStep::Error(kind))))
            }
            CallStep::Call { .. } | CallStep::Forward { .. } => {
                // A getter or proxy trap may re-enter either resolver.
                // Publish the claim before transferring control to the VM.
                if let Next::Then { pair, .. } = next {
                    self.heap.claim_promise(self.host, self.budget, pair)?;
                }
                Ok(Action::Yield(step.map_resume(|()| next)))
            }
        }
    }

    /// Called only for guest completions. A storage, policy or cancellation
    /// failure propagates to the embedder without becoming a rejection.
    fn advance(
        &mut self,
        next: Next,
        result: Result<Value, Value>,
    ) -> Result<Action, Fault<H::Error>> {
        let value = match result {
            Ok(value) => value,
            Err(reason) => {
                return match next {
                    Next::Executor { pair, returns } => {
                        self.resolve(pair, Settlement::Rejected(reason), returns)
                    }
                    Next::Handler(capability) => forward(capability, Settlement::Rejected(reason)),
                    Next::Iterate(resume) => Ok(Action::Iterate(
                        jillclimb_promise_iterate::Task::Resume(resume, Err(reason)),
                    )),
                    Next::Try(ctor) => {
                        self.capability(ctor, Purpose::Settle(Settlement::Rejected(reason), None))
                    }
                    Next::Then { pair, returns, .. } => Ok(Action::Settle(
                        self.resolving(pair)?,
                        pair,
                        Settlement::Rejected(reason),
                        returns,
                    )),
                    Next::Forward
                    | Next::SettleElement
                    | Next::Capability { .. }
                    | Next::Settled(_)
                    | Next::Finally { .. }
                    | Next::CheckIdentity { .. }
                    | Next::Prototype { .. }
                    | Next::Constructor(_)
                    | Next::Species(_)
                    | Next::InvokeThen { .. } => Ok(Action::thrown(reason)),
                };
            }
        };
        match next {
            Next::Forward | Next::SettleElement => Ok(Action::returned(value)),
            Next::Iterate(resume) => Ok(Action::Iterate(jillclimb_promise_iterate::Task::Resume(
                resume,
                Ok(value),
            ))),
            Next::Try(ctor) => self.promise_resolve(ctor, value, None),
            Next::Finally { ctor, original } => self.promise_resolve(ctor, value, Some(original)),
            Next::Capability { executor, purpose } => {
                let Value::Object(promise) = value else {
                    return Err(Fault::InvalidState);
                };
                let ObjectKind::PromiseFunction(Function::Executor { capture, .. }) =
                    self.heap.kind(executor)?
                else {
                    return Err(Fault::InvalidState);
                };
                let Capture::Ready(callbacks) = capture else {
                    return Ok(Action::TYPE_ERROR);
                };
                Ok(Action::Create(Create::Captured(
                    Capability { promise, callbacks },
                    purpose,
                )))
            }
            Next::Executor { returns, .. } | Next::Settled(returns) => Ok(returns.finish()),
            Next::Handler(capability) => forward(capability, Settlement::Fulfilled(value)),
            Next::Then {
                pair,
                target,
                returns,
            } => {
                if let Some(then) = self.callable(value)? {
                    return Ok(Action::Adopt(pair, target, then, returns));
                }
                Ok(Action::Settle(
                    self.resolving(pair)?,
                    pair,
                    Settlement::Fulfilled(Value::Object(target)),
                    returns,
                ))
            }
            Next::CheckIdentity {
                ctor,
                promise,
                original,
            } => {
                if value == Value::Object(ctor) {
                    return Ok(Delivery::Promise(promise, original).finish());
                }
                self.capability(
                    ctor,
                    Purpose::Settle(Settlement::Fulfilled(Value::Object(promise)), original),
                )
            }
            Next::Prototype { lookup, executor } => {
                let Some(prototype) = lookup.finish(self.host, self.budget, self.heap, value)?
                else {
                    return Ok(Action::TYPE_ERROR);
                };
                Ok(Action::Create(Create::Construct {
                    prototype,
                    executor,
                }))
            }
            Next::Constructor(then) => {
                if let Value::Object(ctor) = value {
                    return Ok(Action::Get(
                        Value::Object(ctor),
                        Key::Species,
                        Next::Species(then),
                    ));
                }
                if value != Value::Undefined {
                    return Ok(Action::TYPE_ERROR);
                }
                self.chain(self.heap.intrinsic(Intrinsic::Promise)?, then)
            }
            Next::Species(then) => {
                let ctor = if let Value::Object(ctor) = value {
                    ctor
                } else if matches!(value, Value::Null | Value::Undefined) {
                    self.heap.intrinsic(Intrinsic::Promise)?
                } else {
                    return Ok(Action::TYPE_ERROR);
                };
                self.chain(ctor, then)
            }
            Next::InvokeThen {
                receiver,
                first,
                second,
            } => {
                let Some(then) = self.callable(value)? else {
                    return Ok(Action::TYPE_ERROR);
                };
                let args = if let Some(second) = second {
                    Arguments::Two([first, second])
                } else {
                    Arguments::One(first)
                };
                Ok(Action::call(then, receiver, args, Next::Forward))
            }
        }
    }

    async fn run(&mut self, mut action: Action) -> Result<Step, Fault<H::Error>> {
        loop {
            self.budget.charge_fuel(self.host, 1).await?;
            action = match action {
                Action::Yield(step) => {
                    return Ok(step.map_resume(|next| Resume {
                        owner: self.owner,
                        next,
                    }));
                }
                Action::Get(receiver, key, next) => pin!(self.read(receiver, key, next)).await,
                Action::Prototype { target, executor } => {
                    self.budget.check(self.host)?;
                    match pin!(jillclimb_constructor_prototype::begin(
                        self.host,
                        self.budget,
                        self.heap,
                        target,
                        Intrinsic::PromisePrototype,
                    ))
                    .await?
                    {
                        jillclimb_constructor_prototype::Step::Ready(prototype) => {
                            Ok(Action::Create(Create::Construct {
                                prototype,
                                executor,
                            }))
                        }
                        jillclimb_constructor_prototype::Step::Invoke(step) => Ok(Action::Yield(
                            step.map_resume(|lookup| Next::Prototype { lookup, executor }),
                        )),
                    }
                }
                Action::Element(callee, value) => {
                    let delivery = pin!(jillclimb_promise_aggregate::settle(
                        self.host,
                        self.budget,
                        self.heap,
                        callee,
                        value
                    ))
                    .await?;
                    if let Some(delivery) = delivery {
                        let next = if native_settlement(&self.heap.kind(delivery.callee)?) {
                            Next::SettleElement
                        } else {
                            Next::Forward
                        };
                        Ok(Action::call(
                            delivery.callee,
                            Value::Undefined,
                            Arguments::One(Value::Object(delivery.argument)),
                            next,
                        ))
                    } else {
                        Ok(Action::returned(Value::Undefined))
                    }
                }
                Action::Iterate(task) => {
                    let step = pin!(jillclimb_promise_iterate::run(
                        self.host,
                        self.budget,
                        self.heap,
                        task
                    ))
                    .await?;
                    return Ok(step.map_resume(|r| Resume {
                        owner: self.owner,
                        next: Next::Iterate(r),
                    }));
                }
                Action::Create(work) => pin!(self.create(work)).await,
                Action::Settle(promise, pair, result, returns) => {
                    pin!(jillclimb_promise_objects::settle(
                        self.host,
                        self.budget,
                        self.heap,
                        self.jobs,
                        promise,
                        pair,
                        result
                    ))
                    .await?;
                    Ok(returns.finish())
                }
                Action::Adopt(pair, target, then, returns) => {
                    self.budget.check_charge(self.host, Resource::Jobs, 1)?;
                    pin!(self.jobs.reserve(self.host, self.budget)).await?;
                    let realm = pin!(job_funded(
                        self.host,
                        self.budget,
                        self.heap,
                        RealmTarget::Handler {
                            source: pair.promise(),
                            function: then
                        },
                    ))
                    .await?;
                    let callback = Callback {
                        function: then,
                        realm,
                    };
                    self.heap.adopt_promise(
                        self.host,
                        self.budget,
                        self.jobs,
                        pair,
                        target,
                        callback,
                    )?;
                    Ok(returns.finish())
                }
                Action::Error(next, kind) => {
                    let error = pin!(guest_error(self.host, self.budget, self.heap, kind)).await?;
                    self.advance(next, Err(error))
                }
            }?;
        }
    }

    async fn create(&mut self, work: Create) -> Result<Action, Fault<H::Error>> {
        if let Create::Intrinsic(Purpose::Then(_)) | Create::Captured(_, Purpose::Then(_)) = work {
            pin!(self.jobs.reserve(self.host, self.budget)).await?;
        }
        let (slots, units) = work.storage();
        if slots != 0 {
            pin!(self.heap.reserve(self.host, self.budget, slots, units)).await?;
        }
        let mut batch = self.heap.batch();
        match work.initialize(self.host, self.budget, &mut batch)? {
            Initialized::Settle(pair, result, original) => {
                batch.commit();
                self.resolve(pair, result, Delivery::Promise(pair.promise(), original))
            }
            Initialized::Complete(cap, purpose) => {
                pin!(Self::complete(
                    self.host,
                    self.budget,
                    self.jobs,
                    batch,
                    cap,
                    purpose
                ))
                .await
            }
            Initialized::Commit(action) => {
                self.budget.check(self.host)?;
                batch.commit();
                Ok(action)
            }
        }
    }

    /// A native capability and an already captured pair have the same
    /// continuation. Keep an unpublished batch live through attachment.
    async fn complete(
        host: &H,
        budget: &mut Budget,
        jobs: &mut Jobs<H>,
        mut batch: Batch<'_, H>,
        cap: Capability,
        purpose: Purpose,
    ) -> Result<Action, Fault<H::Error>> {
        match purpose {
            Purpose::Settle(result, original) => Ok(settlement_call(
                cap.callbacks,
                result,
                Next::Settled(Delivery::Promise(cap.promise, original)),
            )),
            Purpose::Iterate {
                ctor,
                iterable,
                kind,
            } => {
                budget.check(host)?;
                batch.commit();
                Ok(Action::Iterate(jillclimb_promise_iterate::Task::Start {
                    ctor,
                    iterable,
                    kind,
                    capability: cap,
                }))
            }
            Purpose::Then(then) => {
                let reactions = Reactions::Then {
                    fulfilled: then.fulfilled,
                    rejected: then.rejected,
                    capability: cap.callbacks,
                };
                pin!(attach(host, budget, batch, jobs, then.source, reactions)).await?;
                Ok(Action::returned(Value::Object(cap.promise)))
            }
            Purpose::WithResolvers => {
                let record = with_resolvers(host, budget, &mut batch, cap)?;
                budget.check(host)?;
                batch.commit();
                Ok(Action::returned(Value::Object(record)))
            }
        }
    }
}

/// The activation and the callback must use the same ready job, even
/// when growing the guest stack suspends between selection and dispatch.
pub struct NextJob<'a, H: JobHost> {
    queue: &'a mut Jobs<H>,
    job: PromiseJob,
}

impl<'a, H> NextJob<'a, H>
where
    H: HeapHost + JobHost<RequestOwner = jillclimb_heap::RequestOwner>,
{
    pub fn select(queue: &'a mut Jobs<H>) -> Result<Option<Self>, Fault<H::Error>> {
        let Some(head) = queue.select()? else {
            return Ok(None);
        };
        let job = head
            .into_promise()
            .map_err(|_| Fault::MissingCapability(jillclimb_policy::Capability::ModuleLoader))?;
        Ok(Some(Self { queue, job }))
    }

    /// `NewPromiseReactionJob` returns the completion of the capability
    /// callback. Only the outer scheduler can deliver an arbitrary abrupt
    /// completion to the embedder. Never skip a deferred head.
    pub fn at_checkpoint(
        queue: &'a mut Jobs<H>,
        heap: &Heap<H>,
    ) -> Result<Option<Self>, Fault<H::Error>> {
        let queued = match Self::select(queue) {
            Err(Fault::MissingCapability(jillclimb_policy::Capability::ModuleLoader)) => {
                return Ok(None);
            }
            result => result?.ok_or(Fault::InvalidState)?,
        };
        match &queued.job {
            PromiseJob::Issue(_) => {}
            PromiseJob::Reaction(job) => match job.reactions() {
                Reactions::Dispose(_) | Reactions::Await { .. } => {}
                Reactions::Then { capability, .. } => {
                    if !native_settlement(&heap.kind(capability.resolve)?)
                        || !native_settlement(&heap.kind(capability.reject)?)
                    {
                        return Ok(None);
                    }
                }
            },
        }
        Ok(Some(queued))
    }

    pub const fn context(&self) -> JobContext {
        self.job.context()
    }

    /// These engine reactions resume existing work without pushing a callee.
    pub const fn is_continuation(&self) -> bool {
        matches!(&self.job, PromiseJob::Reaction(job) if matches!(
            job.reactions(), jillclimb_jobs::Reactions::Await { .. } | jillclimb_jobs::Reactions::Dispose(_)
        ))
    }

    /// Failed allocation of a resolving pair leaves the original job in the FIFO.
    pub async fn start(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Step, Fault<H::Error>> {
        budget.check(host)?;
        heap.check_jobs(self.queue, budget)?;
        if self.context().realm != heap.realm() {
            return Err(Fault::InvalidState);
        }
        // Capture the callback owner before a writable dequeue.
        let owner = jillclimb_promise_iterate::Origin::capture(heap)?;
        let (callee, receiver, args, next) = match self.job {
            PromiseJob::Issue(prepared) => {
                let resolver = prepared.resolver();
                match prepared.target() {
                    IssueTarget::Thenable(thenable, then) => {
                        let ObjectKind::Promise(mut promise) = heap.kind(resolver.promise())?
                        else {
                            return Err(Fault::InvalidState);
                        };
                        if !promise.start_thenable(resolver) {
                            return Err(Fault::InvalidState);
                        }
                        let pair = pin!(issue(host, budget, heap, self.queue, prepared)).await?;
                        (
                            then.function,
                            Value::Object(thenable),
                            arguments(pair),
                            Next::Executor {
                                pair: resolver,
                                returns: Delivery::Undefined,
                            },
                        )
                    }
                    IssueTarget::Import(delivery) => {
                        let outcome = import_delivery(heap, resolver, delivery)?;
                        let pair = pin!(issue(host, budget, heap, self.queue, prepared)).await?;
                        let (callee, arg) = pair.selected(outcome);
                        (callee, Value::Undefined, Arguments::One(arg), Next::Forward)
                    }
                }
            }
            PromiseJob::Reaction(job) => {
                let ObjectKind::Promise(source) = heap.kind(job.promise())? else {
                    return Err(Fault::InvalidState);
                };
                let outcome = source.result().ok_or(Fault::InvalidState)?;
                let (callee, arg, next) = match job.reactions().selected(outcome) {
                    Reaction::Handler {
                        function,
                        argument,
                        capability,
                    } => (function, argument, Next::Handler(capability)),
                    Reaction::Forward { function, argument } => (function, argument, Next::Forward),
                    Reaction::Dispose(_) => {
                        let (result, pair, value) =
                            heap.dispatch_disposal(host, budget, self.queue, job)?;
                        pin!(jillclimb_promise_objects::settle(
                            host, budget, heap, self.queue, result, pair, value
                        ))
                        .await?;
                        // This job finishes before the VM can observe its frame.
                        // Use the captured source even at a reentrant checkpoint.
                        if self.queue.needs_source() {
                            pin!(self.queue.publish(host, budget, job.context().source)).await?;
                        }
                        return Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)));
                    }
                };
                heap.dispatch_job(host, budget, self.queue, Dispatch::Reaction(job))?;
                (callee, Value::Undefined, Arguments::One(arg), next)
            }
        };
        Ok(CallStep::Call {
            callee,
            receiver,
            args,
            resume: Resume { owner, next },
        })
    }
}

/// Perform a native Promise method or constructor operation.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    jobs: &mut Jobs<H>,
    method: PromiseMethod,
    call: Call<'_>,
    is_constructor: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + JobHost<RequestOwner = jillclimb_heap::RequestOwner>,
{
    heap.check_jobs(jobs, budget)?;
    budget.check(host)?;
    let mut context = Context {
        owner: jillclimb_promise_iterate::Origin::capture(heap)?,
        is_constructor,
        host,
        budget,
        heap,
        jobs,
    };
    let action = context.start(method, call)?;
    pin!(context.run(action)).await
}

/// Select the published callback on the issuing heap. A copied function
/// record can name an identical resolving round in an unrelated heap.
pub async fn invoke<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    jobs: &mut Jobs<H>,
    callee: PendingGetter<ObjectId>,
    call: Call<'_>,
    is_constructor: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + JobHost<RequestOwner = jillclimb_heap::RequestOwner>,
{
    heap.check_jobs(jobs, budget)?;
    let id = callee.enter(heap)?;
    let ObjectKind::PromiseFunction(function) = heap.kind(id)? else {
        return Err(Fault::InvalidState);
    };
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() {
        return Ok(Step::Complete(BuiltinStep::Error(ErrorKind::Type)));
    }
    let mut context = Context {
        owner: jillclimb_promise_iterate::Origin::capture(heap)?,
        is_constructor,
        host,
        budget,
        heap,
        jobs,
    };
    let action = match function {
        Function::Resolve(pair) => context.resolve(
            pair,
            Settlement::Fulfilled(call.arg(0)),
            Delivery::Undefined,
        )?,
        Function::Reject(pair) => {
            context.resolve(pair, Settlement::Rejected(call.arg(0)), Delivery::Undefined)?
        }
        Function::Finally {
            ctor,
            callback,
            rejected,
        } => {
            let original = if rejected {
                Settlement::Rejected(call.arg(0))
            } else {
                Settlement::Fulfilled(call.arg(0))
            };
            Action::call(
                callback,
                Value::Undefined,
                Arguments::None,
                Next::Finally { ctor, original },
            )
        }
        Function::Element(_) | Function::RejectElement(_) => Action::Element(callee, call.arg(0)),
        Function::Thunk(Settlement::Fulfilled(value)) => Action::returned(value),
        Function::Thunk(Settlement::Rejected(reason)) => Action::thrown(reason),
        Function::Executor { id, .. } => {
            if context
                .heap
                .capture_executor(host, context.budget, id, call.arg(0), call.arg(1))?
            {
                Action::returned(Value::Undefined)
            } else {
                Action::TYPE_ERROR
            }
        }
    };
    pin!(context.run(action)).await
}

/// Continue after a guest call, including a throwing accessor.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    jobs: &mut Jobs<H>,
    resume: Resume,
    result: Result<Value, Value>,
    is_constructor: impl Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + JobHost<RequestOwner = jillclimb_heap::RequestOwner>,
{
    heap.check_jobs(jobs, budget)?;
    resume.owner.enter(heap)?;
    budget.charge_fuel(host, 1).await?;
    let mut context = Context {
        owner: resume.owner,
        is_constructor,
        host,
        budget,
        heap,
        jobs,
    };
    let action = context.advance(resume.next, result)?;
    pin!(context.run(action)).await
}

/// Both paths issue the same resolving functions. A successful evaluation
/// looks up the namespace's live `then` when this job runs.
fn import_delivery<H>(
    heap: &Heap<H>,
    expected: Resolver,
    delivery: ImportDelivery,
) -> Result<Settlement, Fault<H::Error>>
where
    H: HeapHost,
{
    let id = expected.promise();
    let (resolver, result) = match delivery {
        ImportDelivery::Loaded(result) => {
            let ObjectKind::Promise(mut promise) = heap.kind(id)? else {
                return Err(Fault::InvalidState);
            };
            let resolver = promise.start_imported().ok_or(Fault::InvalidState)?;
            (resolver, result)
        }
        ImportDelivery::Reaction(reaction) => {
            let ObjectKind::Promise(mut promise) = heap.kind(reaction.promise)? else {
                return Err(Fault::InvalidState);
            };
            let ObjectKind::Promise(source) = heap.kind(reaction.evaluation)? else {
                return Err(Fault::InvalidState);
            };
            reaction
                .start(&mut promise, &source)
                .ok_or(Fault::InvalidState)?
        }
    };
    if resolver != expected {
        return Err(Fault::InvalidState);
    }
    let outcome = match result {
        Ok(namespace) => {
            if !matches!(heap.kind(namespace)?, ObjectKind::ModuleNamespace { .. }) {
                return Err(Fault::InvalidState);
            }
            Settlement::Fulfilled(Value::Object(namespace))
        }
        Err(reason) => {
            heap.check_value(reason)?;
            Settlement::Rejected(reason)
        }
    };
    Ok(outcome)
}

/// Publish both callbacks and release the resolving pair with the dequeue.
/// No guest code can observe a partially issued pair.
async fn issue<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    jobs: &mut Jobs<H>,
    prepared: jillclimb_jobs::Issue,
) -> Result<Callbacks, Fault<H::Error>>
where
    H: HeapHost + JobHost<RequestOwner = jillclimb_heap::RequestOwner>,
{
    pin!(heap.reserve(host, budget, 9, 10)).await?;
    jillclimb_promise_objects::issue_callbacks(host, budget, heap.batch(), jobs, prepared)
}

const fn forward<E>(
    capability: Option<Callbacks>,
    outcome: Settlement,
) -> Result<Action, Fault<E>> {
    let Some(pair) = capability else {
        return match outcome {
            Settlement::Fulfilled(_) => Ok(Action::returned(Value::Undefined)),
            Settlement::Rejected(_) => Err(Fault::InvalidState),
        };
    };
    Ok(settlement_call(pair, outcome, Next::Forward))
}

/// These callbacks return undefined on every guest completion, including
/// a throwing then getter. A spent resolver can be represented by the
/// same constant return. Neither callback needs to own the other's target.
const fn native_settlement(kind: &ObjectKind) -> bool {
    matches!(
        kind,
        ObjectKind::PromiseFunction(
            Function::Resolve(_)
                | Function::Reject(_)
                | Function::Thunk(Settlement::Fulfilled(Value::Undefined))
        )
    )
}

const fn settlement_call(pair: Callbacks, outcome: Settlement, next: Next) -> Action {
    let (callee, arg) = pair.selected(outcome);
    Action::call(callee, Value::Undefined, Arguments::One(arg), next)
}

const fn arguments(pair: Callbacks) -> Arguments {
    Arguments::Two([Value::Object(pair.resolve), Value::Object(pair.reject)])
}
