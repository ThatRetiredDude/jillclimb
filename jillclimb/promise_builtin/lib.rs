//! Promise methods and reaction jobs. Guest calls return to the VM, which
//! stores the continuation on its explicit stack even for native callbacks.
#![no_std]
#![forbid(unsafe_code)]

use bootstrap::guest_error;
use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, PromiseMethod, WellKnownSymbol};
use jobs::{Callbacks, Function, Job, JobHost, Jobs, Promise, Reactions, Resolver, Settlement};
use policy::{Budget, Fault, Resource};
use property::{Descriptor, Kind};
use to_object::to_object;
use value::{ObjectId, PropertyKey, Value};

pub use call::Arguments;

/// Steps carry no borrows into guest storage.
pub type Step = call::CallStep<Resume>;

/// Only guest completions can be passed to a suspended builtin.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Forward,
    Try(ObjectId),
    Executor {
        pair: Resolver,
        returns: Value,
    },
    Handler(Option<Callbacks>),
    CheckIdentity {
        ctor: ObjectId,
        promise: ObjectId,
    },
    Prototype {
        executor: ObjectId,
    },
    Constructor(Then),
    Species(Then),
    Then {
        pair: Resolver,
        target: ObjectId,
        returns: Value,
    },
    InvokeThen {
        receiver: Value,
        handler: Value,
    },
}

#[derive(Clone, Copy, Debug)]
struct Then {
    source: ObjectId,
    fulfilled: Option<ObjectId>,
    rejected: Option<ObjectId>,
}

enum Purpose {
    Construct(ObjectId),
    Then(Then),
    WithResolvers,
    Settle(Settlement),
}

enum Action {
    Yield(Step),
    Get(ObjectId, Key, Next),
    InvokeThen(Value, Value),
    Create(ObjectId, Purpose),
    Adopt(Resolver, ObjectId, ObjectId, Value),
    RejectTypeError(Next),
}

impl Action {
    const TYPE_ERROR: Self = Self::Yield(Step::Complete(BuiltinStep::Error(ErrorKind::Type)));

    const fn returned(value: Value) -> Self {
        Self::Yield(Step::Complete(BuiltinStep::Return(value)))
    }

    const fn thrown(reason: Value) -> Self {
        Self::Yield(Step::Complete(BuiltinStep::Throw(reason)))
    }

    const fn call(callee: ObjectId, receiver: Value, args: Arguments, next: Next) -> Self {
        Self::Yield(Step::Call {
            callee,
            receiver,
            args,
            resume: Resume(next),
        })
    }
}

#[derive(Clone, Copy)]
enum Key {
    Then,
    Constructor,
    Species,
    Prototype,
}

struct Context<'a, H: HeapHost + JobHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    jobs: &'a mut Jobs<H>,
}

impl<H: HeapHost + JobHost> Context<'_, H> {
    fn start(&self, method: PromiseMethod, call: Call<'_>) -> Result<Action, Fault<H::Error>> {
        if let Some(target) = call.new_target {
            if method != PromiseMethod::Constructor {
                return Ok(Action::TYPE_ERROR);
            }
            let Some(executor) = self.callable(call.arg(0))? else {
                return Ok(Action::TYPE_ERROR);
            };
            return Ok(Action::Get(
                target,
                Key::Prototype,
                Next::Prototype { executor },
            ));
        }
        let first = call.arg(0);
        let catch = || Action::InvokeThen(call.receiver, first);
        let Value::Object(receiver) = call.receiver else {
            if method == PromiseMethod::Species {
                return Ok(Action::returned(call.receiver));
            }
            if method == PromiseMethod::Catch {
                return Ok(catch());
            }
            return Ok(Action::TYPE_ERROR);
        };
        match method {
            PromiseMethod::Constructor => Ok(Action::TYPE_ERROR),
            PromiseMethod::Species => Ok(Action::returned(call.receiver)),
            PromiseMethod::Resolve => self.promise_resolve(receiver, first),
            PromiseMethod::Try => {
                let next = Next::Try(receiver);
                let Some(callee) = self.callable(first)? else {
                    return Ok(Action::RejectTypeError(next));
                };
                Ok(Action::Yield(Step::Forward {
                    callee,
                    receiver: Value::Undefined,
                    new_target: None,
                    args: call::Source::Skip(1),
                    resume: Resume(next),
                }))
            }
            PromiseMethod::Reject => {
                self.capability(receiver, Purpose::Settle(Settlement::Rejected(first)))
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
                    receiver,
                    Key::Constructor,
                    Next::Constructor(then),
                ))
            }
            PromiseMethod::Catch => Ok(catch()),
            // TODO(anp) add continuations for combinators and finally.
            PromiseMethod::All
            | PromiseMethod::AllSettled
            | PromiseMethod::Any
            | PromiseMethod::Race
            | PromiseMethod::Finally => Err(Fault::Unsupported),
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

    fn promise_resolve(&self, ctor: ObjectId, value: Value) -> Result<Action, Fault<H::Error>> {
        if let Value::Object(promise) = value
            && matches!(self.heap.kind(promise)?, ObjectKind::Promise(_))
        {
            return Ok(Action::Get(
                promise,
                Key::Constructor,
                Next::CheckIdentity { ctor, promise },
            ));
        }
        self.capability(ctor, Purpose::Settle(Settlement::Fulfilled(value)))
    }

    fn capability(&self, ctor: ObjectId, purpose: Purpose) -> Result<Action, Fault<H::Error>> {
        if ctor == self.heap.intrinsic(Intrinsic::Promise)? {
            return Ok(Action::Create(
                self.heap.intrinsic(Intrinsic::PromisePrototype)?,
                purpose,
            ));
        }
        let kind = self.heap.kind(ctor)?;
        if !kind.is_callable()
            || matches!(kind, ObjectKind::PromiseFunction(_))
            || matches!(kind, ObjectKind::Builtin(method) if !method.is_constructor())
        {
            return Ok(Action::TYPE_ERROR);
        }
        // TODO(anp) construct custom species on the VM stack.
        Err(Fault::Unsupported)
    }

    /// Consume the shared resolving cell before invoking a then getter.
    fn resolve(
        &mut self,
        pair: Resolver,
        outcome: Settlement,
        returns: Value,
    ) -> Result<Action, Fault<H::Error>> {
        let mut promise = self.promise(pair.promise())?;
        if !promise.claim(pair) {
            return Ok(Action::returned(returns));
        }
        if let Settlement::Fulfilled(Value::Object(target)) = outcome {
            if target == pair.promise() {
                return Ok(Action::RejectTypeError(Next::Executor { pair, returns }));
            }
            return Ok(Action::Get(
                target,
                Key::Then,
                Next::Then {
                    pair,
                    target,
                    returns,
                },
            ));
        }
        self.settle(promise, pair, outcome, returns)
    }

    /// Reload reactions attached by a getter. With a data property the
    /// claim remains local until storage succeeds. Jobs also checks that
    /// the pair is current and claimed before every transition.
    fn resolving(&self, pair: Resolver) -> Result<Promise, Fault<H::Error>> {
        let mut promise = self.promise(pair.promise())?;
        promise.claim(pair);
        Ok(promise)
    }

    fn settle(
        &mut self,
        mut promise: Promise,
        pair: Resolver,
        outcome: Settlement,
        returns: Value,
    ) -> Result<Action, Fault<H::Error>> {
        self.heap
            .transition(self.host, self.budget, pair.promise(), |budget| {
                self.jobs
                    .settle(self.host, budget, &mut promise, pair, outcome)?;
                Ok(ObjectKind::Promise(promise))
            })?;
        Ok(Action::returned(returns))
    }

    fn read(&mut self, object: ObjectId, key: Key, next: Next) -> Result<Action, Fault<H::Error>> {
        let key = match key {
            Key::Then => self.find(b"then")?,
            Key::Constructor => self.find(b"constructor")?,
            Key::Prototype => self.find(b"prototype")?,
            Key::Species => Some(PropertyKey::Symbol(
                self.heap.well_known(WellKnownSymbol::Species)?,
            )),
        };
        let descriptor = if let Some(key) = key {
            self.heap.lookup(self.host, self.budget, object, key)?
        } else {
            None
        };
        let value = match descriptor.map(|d| d.kind) {
            Some(Kind::Data { value, .. }) => value,
            Some(Kind::Accessor {
                get: Some(callee), ..
            }) => {
                if let Next::Then { pair, .. } = next {
                    let claimed = self.resolving(pair)?;
                    self.heap
                        .transition(self.host, self.budget, pair.promise(), |_| {
                            Ok(ObjectKind::Promise(claimed))
                        })?;
                }
                let receiver = if let Next::InvokeThen { receiver, .. } = next {
                    receiver
                } else {
                    Value::Object(object)
                };
                return Ok(Action::call(callee, receiver, Arguments::None, next));
            }
            None | Some(Kind::Accessor { get: None, .. }) => Value::Undefined,
        };
        self.advance(next, Ok(value))
    }

    fn find<const N: usize>(
        &mut self,
        ascii: &[u8; N],
    ) -> Result<Option<PropertyKey>, Fault<H::Error>> {
        Ok(self
            .heap
            .find(self.host, self.budget, &ascii.map(u16::from))?
            .map(PropertyKey::String))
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
                    Next::Try(ctor) => {
                        self.capability(ctor, Purpose::Settle(Settlement::Rejected(reason)))
                    }
                    Next::Then { pair, returns, .. } => self.settle(
                        self.resolving(pair)?,
                        pair,
                        Settlement::Rejected(reason),
                        returns,
                    ),
                    Next::Forward
                    | Next::CheckIdentity { .. }
                    | Next::Prototype { .. }
                    | Next::Constructor(_)
                    | Next::Species(_)
                    | Next::InvokeThen { .. } => Ok(Action::thrown(reason)),
                };
            }
        };
        match next {
            Next::Forward => Ok(Action::returned(value)),
            Next::Try(ctor) => self.promise_resolve(ctor, value),
            Next::Executor { returns, .. } => Ok(Action::returned(returns)),
            Next::Handler(capability) => forward(capability, Settlement::Fulfilled(value)),
            Next::Then {
                pair,
                target,
                returns,
            } => {
                if let Some(then) = self.callable(value)? {
                    return Ok(Action::Adopt(pair, target, then, returns));
                }
                self.settle(
                    self.resolving(pair)?,
                    pair,
                    Settlement::Fulfilled(Value::Object(target)),
                    returns,
                )
            }
            Next::CheckIdentity { ctor, promise } => {
                let original = Value::Object(promise);
                if value == Value::Object(ctor) {
                    return Ok(Action::returned(original));
                }
                self.capability(ctor, Purpose::Settle(Settlement::Fulfilled(original)))
            }
            Next::Prototype { executor } => {
                let prototype = if let Value::Object(id) = value {
                    id
                } else {
                    self.heap.intrinsic(Intrinsic::PromisePrototype)?
                };
                Ok(Action::Create(prototype, Purpose::Construct(executor)))
            }
            Next::Constructor(then) => {
                if let Value::Object(ctor) = value {
                    return Ok(Action::Get(ctor, Key::Species, Next::Species(then)));
                }
                if value != Value::Undefined {
                    return Ok(Action::TYPE_ERROR);
                }
                self.capability(
                    self.heap.intrinsic(Intrinsic::Promise)?,
                    Purpose::Then(then),
                )
            }
            Next::Species(then) => {
                let ctor = if let Value::Object(ctor) = value {
                    ctor
                } else if matches!(value, Value::Null | Value::Undefined) {
                    self.heap.intrinsic(Intrinsic::Promise)?
                } else {
                    return Ok(Action::TYPE_ERROR);
                };
                self.capability(ctor, Purpose::Then(then))
            }
            Next::InvokeThen { receiver, handler } => {
                let Some(then) = self.callable(value)? else {
                    return Ok(Action::TYPE_ERROR);
                };
                Ok(Action::call(
                    then,
                    receiver,
                    Arguments::Two([Value::Undefined, handler]),
                    Next::Forward,
                ))
            }
        }
    }

    async fn run(&mut self, mut action: Action) -> Result<Step, Fault<H::Error>> {
        loop {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            action = match action {
                Action::Yield(step) => return Ok(step),
                Action::Get(object, key, next) => self.read(object, key, next),
                Action::InvokeThen(receiver, handler) => {
                    if let Some(target) =
                        to_object(self.host, self.budget, self.heap, receiver).await?
                    {
                        Ok(Action::Get(
                            target,
                            Key::Then,
                            Next::InvokeThen { receiver, handler },
                        ))
                    } else {
                        Ok(Action::TYPE_ERROR)
                    }
                }
                Action::Create(prototype, purpose) => self.create(prototype, purpose).await,
                Action::Adopt(pair, target, then, returns) => {
                    self.jobs.reserve(self.host, self.budget).await?;
                    let mut promise = self.resolving(pair)?;
                    self.heap
                        .transition(self.host, self.budget, pair.promise(), |budget| {
                            self.jobs
                                .adopt(self.host, budget, &mut promise, pair, target, then)?;
                            Ok(ObjectKind::Promise(promise))
                        })?;
                    Ok(Action::returned(returns))
                }
                Action::RejectTypeError(next) => {
                    let error =
                        guest_error(self.host, self.budget, self.heap, ErrorKind::Type).await?;
                    self.advance(next, Err(error))
                }
            }?;
        }
    }

    async fn create(
        &mut self,
        prototype: ObjectId,
        purpose: Purpose,
    ) -> Result<Action, Fault<H::Error>> {
        if let Purpose::Then(_) = purpose {
            self.jobs.reserve(self.host, self.budget).await?;
        }
        let (slots, units) = match purpose {
            Purpose::Settle(_) => (1, 0),
            // Promise + two functions, four properties and three interned names.
            Purpose::Then(_) | Purpose::Construct(_) => (10, 10),
            // Include the result object, its three properties and their names.
            Purpose::WithResolvers => (17, 30),
        };
        self.heap
            .reserve(self.host, self.budget, slots, units)
            .await?;
        let mut batch = self.heap.batch();
        let object = batch.create_object(
            self.host,
            self.budget,
            ObjectKind::Ordinary,
            Some(prototype),
        )?;
        let (promise, pair) = Promise::new(object);
        batch.set_kind(object, ObjectKind::Promise(promise))?;
        let returns = Value::Object(object);
        match purpose {
            Purpose::Settle(result) => {
                self.budget.check(self.host)?;
                batch.commit();
                self.resolve(pair, result, returns)
            }
            Purpose::Construct(executor) => {
                let callbacks = callbacks(self.host, self.budget, &mut batch, pair)?;
                self.budget.check(self.host)?;
                batch.commit();
                Ok(Action::call(
                    executor,
                    Value::Undefined,
                    arguments(callbacks),
                    Next::Executor { pair, returns },
                ))
            }
            Purpose::Then(then) => {
                let callbacks = callbacks(self.host, self.budget, &mut batch, pair)?;
                let ObjectKind::Promise(mut source) = batch.kind(then.source)? else {
                    return Err(Fault::InvalidState);
                };
                let reactions = Reactions {
                    fulfilled: then.fulfilled,
                    rejected: then.rejected,
                    capability: Some(callbacks),
                };
                batch.commit_transition(self.host, self.budget, then.source, |budget| {
                    self.jobs.then(self.host, budget, &mut source, reactions)?;
                    Ok(ObjectKind::Promise(source))
                })?;
                Ok(Action::returned(returns))
            }
            Purpose::WithResolvers => {
                let callbacks = callbacks(self.host, self.budget, &mut batch, pair)?;
                let prototype = batch.intrinsic(Intrinsic::ObjectPrototype)?;
                let record = batch.create_object(
                    self.host,
                    self.budget,
                    ObjectKind::Ordinary,
                    Some(prototype),
                )?;
                for (name, value) in [
                    ("promise", object),
                    ("resolve", callbacks.resolve),
                    ("reject", callbacks.reject),
                ] {
                    let key = batch.intern_str(self.host, self.budget, name)?;
                    if !batch.define(
                        self.host,
                        self.budget,
                        record,
                        PropertyKey::String(key),
                        Descriptor::data(Value::Object(value)).into(),
                    )? {
                        return Err(Fault::InvalidState);
                    }
                }
                self.budget.check(self.host)?;
                batch.commit();
                Ok(Action::returned(Value::Object(record)))
            }
        }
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
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + JobHost,
{
    budget.check(host)?;
    let mut context = Context {
        host,
        budget,
        heap,
        jobs,
    };
    let action = context.start(method, call)?;
    context.run(action).await
}

/// Invoke one of the anonymous resolving functions.
pub async fn invoke<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    jobs: &mut Jobs<H>,
    function: Function,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + JobHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(Step::Complete(BuiltinStep::Error(ErrorKind::Type)));
    }
    let (pair, outcome) = match function {
        Function::Resolve(pair) => (pair, Settlement::Fulfilled(call.arg(0))),
        Function::Reject(pair) => (pair, Settlement::Rejected(call.arg(0))),
    };
    let mut context = Context {
        host,
        budget,
        heap,
        jobs,
    };
    let action = context.resolve(pair, outcome, Value::Undefined)?;
    context.run(action).await
}

/// Continue after a guest call, including a throwing accessor.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    jobs: &mut Jobs<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + JobHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let mut context = Context {
        host,
        budget,
        heap,
        jobs,
    };
    let action = context.advance(resume.0, result)?;
    context.run(action).await
}

/// Prepare the next guest call. Failed allocation of a thenable's pair
/// leaves the original job in the FIFO.
pub async fn next_job<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    jobs: &mut Jobs<H>,
) -> Result<Option<Step>, Fault<H::Error>>
where
    H: HeapHost + JobHost,
{
    budget.check(host)?;
    let Some(job) = jobs.peek()? else {
        return Ok(None);
    };
    let action = match job {
        Job::Thenable {
            resolver,
            thenable,
            then,
        } => {
            let ObjectKind::Promise(mut promise) = heap.kind(resolver.promise())? else {
                return Err(Fault::InvalidState);
            };
            if !promise.start_thenable(resolver) {
                return Err(Fault::InvalidState);
            }
            heap.reserve(host, budget, 9, 10).await?;
            let mut batch = heap.batch();
            let pair = callbacks(host, budget, &mut batch, resolver)?;
            batch.commit_transition(host, budget, resolver.promise(), |budget| {
                jobs.pop(host, budget)?;
                Ok(ObjectKind::Promise(promise))
            })?;
            Action::call(
                then,
                Value::Object(thenable),
                arguments(pair),
                Next::Executor {
                    pair: resolver,
                    returns: Value::Undefined,
                },
            )
        }
        Job::Reaction { promise, reactions } => {
            let ObjectKind::Promise(source) = heap.kind(promise)? else {
                return Err(Fault::InvalidState);
            };
            let outcome = source.result().ok_or(Fault::InvalidState)?;
            let (handler, arg) = match outcome {
                Settlement::Fulfilled(value) => (reactions.fulfilled, value),
                Settlement::Rejected(value) => (reactions.rejected, value),
            };
            let action = if let Some(callee) = handler {
                Action::call(
                    callee,
                    Value::Undefined,
                    Arguments::One(arg),
                    Next::Handler(reactions.capability),
                )
            } else {
                forward(reactions.capability, outcome)?
            };
            jobs.pop(host, budget)?;
            action
        }
    };
    let Action::Yield(step) = action else {
        return Err(Fault::InvalidState);
    };
    Ok(Some(step))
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
    let (callee, arg) = match outcome {
        Settlement::Fulfilled(value) => (pair.resolve, value),
        Settlement::Rejected(value) => (pair.reject, value),
    };
    Ok(Action::call(
        callee,
        Value::Undefined,
        Arguments::One(arg),
        Next::Forward,
    ))
}

const fn arguments(pair: Callbacks) -> Arguments {
    Arguments::Two([Value::Object(pair.resolve), Value::Object(pair.reject)])
}

/// Create fresh, non-constructible resolving functions with anonymous
/// names, arity one, and the original Function prototype.
fn callbacks<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    pair: Resolver,
) -> Result<Callbacks, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(Intrinsic::FunctionPrototype)?;
    let length = heap.intern_str(host, budget, "length")?;
    let name = heap.intern_str(host, budget, "name")?;
    let empty = heap.intern_str(host, budget, "")?;
    let mut function = |kind| {
        let id = heap.create_object(
            host,
            budget,
            ObjectKind::PromiseFunction(kind),
            Some(prototype),
        )?;
        for (key, value) in [(length, Value::Number(1.0)), (name, Value::String(empty))] {
            let descriptor = Descriptor {
                configurable: true,
                enumerable: false,
                kind: Kind::Data {
                    value,
                    writable: false,
                },
            };
            if !heap.define(
                host,
                budget,
                id,
                PropertyKey::String(key),
                descriptor.into(),
            )? {
                return Err(Fault::InvalidState);
            }
        }
        Ok(id)
    };
    Ok(Callbacks {
        resolve: function(Function::Resolve(pair))?,
        reject: function(Function::Reject(pair))?,
    })
}
