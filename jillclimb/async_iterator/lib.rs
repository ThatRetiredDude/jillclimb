//! Async-from-sync iterators and async iterator disposal (ECMA-262 §27.1).
//! All guest calls, including accessors, return to the VM's frame stack.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{AsyncIteratorMethod, Builtin, Intrinsic};
use iterator_record::Progress;
use jobs::{Function, JobHost, Jobs, Reactions, Settlement};
use policy::{Budget, Fault, Resource};
use promise_objects::{Capability, Functions};
use value::{ObjectId, Value};

type Step = CallStep<Resume>;

/// Select by immutable internal identity. The identity method on
/// `%AsyncIteratorPrototype%` uses the ordinary built-in dispatcher.
pub enum Operation {
    Next,
    Return,
    Throw,
    Dispose,
    Unwrap(bool),
    Reject(ObjectId),
}

impl Operation {
    pub const fn select(kind: ObjectKind) -> Option<Self> {
        if let ObjectKind::Builtin(Builtin::AsyncIterator(method)) = kind {
            match method {
                AsyncIteratorMethod::AsyncIterator => None,
                AsyncIteratorMethod::Next => Some(Self::Next),
                AsyncIteratorMethod::Return => Some(Self::Return),
                AsyncIteratorMethod::Throw => Some(Self::Throw),
                AsyncIteratorMethod::AsyncDispose => Some(Self::Dispose),
            }
        } else if let ObjectKind::IteratorUnwrap(done) = kind {
            Some(Self::Unwrap(done))
        } else if let ObjectKind::IteratorReject(object) = kind {
            Some(Self::Reject(object))
        } else {
            None
        }
    }

    pub async fn invoke<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let invalid = Step::Complete(BuiltinStep::Error(ErrorKind::Type));
        if call.new_target.is_some() {
            return Ok(invalid);
        }
        let mut cx = Context { host, budget, heap };
        if let Self::Unwrap(done) = self {
            let result = pin!(cx.iterator_result(call.arg(0), done)).await?;
            return Ok(Step::Complete(BuiltinStep::Return(result)));
        }
        if let Self::Reject(object) = self {
            let progress = iterator_record::close(
                host,
                cx.budget,
                cx.heap,
                object,
                BuiltinStep::Throw(call.arg(0)),
            )?;
            return pin!(cx.closed(None, progress)).await;
        }
        if let Self::Dispose = self {
            let cap = pin!(cx.capability()).await?;
            let receiver = call.receiver;
            let Some(get) = pin!(access::named_v(
                host,
                cx.budget,
                cx.heap,
                receiver,
                &b"return".map(u16::from)
            ))
            .await?
            else {
                return pin!(cx.type_error(cap)).await;
            };
            return pin!(cx.lookup(cap, Method::Dispose(receiver), None, get)).await;
        }
        let Value::Object(wrapper) = call.receiver else {
            return Ok(invalid);
        };
        let ObjectKind::AsyncFromSync { iterator, next } = cx.heap.kind(wrapper)? else {
            return Ok(invalid);
        };
        let cap = pin!(cx.capability()).await?;
        let arg = call.args.first().copied();
        if let Self::Next = self {
            if let Some(callee) = next
                && cx.heap.kind(callee)?.is_callable()
            {
                return Ok(request(
                    callee,
                    Value::Object(iterator),
                    arg,
                    cap,
                    Stage::Result(Some(iterator)),
                ));
            }
            return pin!(cx.type_error(cap)).await;
        }
        let (method, get) = if let Self::Return = self {
            (
                Method::Return(iterator),
                access::named(
                    host,
                    cx.budget,
                    cx.heap,
                    iterator,
                    &b"return".map(u16::from),
                )?,
            )
        } else {
            (
                Method::Throw(iterator),
                access::named(host, cx.budget, cx.heap, iterator, &b"throw".map(u16::from))?,
            )
        };
        pin!(cx.lookup(cap, method, arg, get)).await
    }
}

/// Captured continuations contain guest handles only.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

impl Resume {
    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        jobs: &mut Jobs<H>,
        result: Result<Value, Value>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + JobHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let mut cx = Context { host, budget, heap };
        let (cap, stage) = match self.0 {
            Next::Settled(promise) => {
                result.map_err(|_| Fault::InvalidState)?;
                return Ok(Step::Complete(BuiltinStep::Return(Value::Object(promise))));
            }
            Next::Close(cap, next) => {
                let progress = next.resume(host, cx.budget, cx.heap, result)?;
                return pin!(cx.closed(cap, progress)).await;
            }
            Next::Call(cap, stage) => (cap, stage),
        };
        let value = match result {
            Ok(value) => value,
            Err(error) => {
                if let Stage::Wrapped(Reaction::Yield(Some(object))) = stage {
                    // PromiseResolve can throw synchronously while getting
                    // the constructor of a branded promise.
                    let progress = iterator_record::close(
                        host,
                        cx.budget,
                        cx.heap,
                        object,
                        BuiltinStep::Throw(error),
                    )?;
                    return pin!(cx.closed(Some(cap), progress)).await;
                }
                return Ok(settle(cap, Err(error)));
            }
        };
        match stage {
            Stage::Method(method, arg) => {
                pin!(cx.lookup(cap, method, arg, Get::Value(value))).await
            }
            Stage::Result(close) => {
                let Value::Object(result) = value else {
                    return pin!(cx.type_error(cap)).await;
                };
                match access::named(host, cx.budget, cx.heap, result, &b"done".map(u16::from))? {
                    Get::Getter(id) => {
                        Ok(request(id, value, None, cap, Stage::Done(result, close)))
                    }
                    Get::Value(done) => cx.done(cap, result, close, done),
                }
            }
            Stage::Done(object, close) => cx.done(cap, object, close, value),
            Stage::Value(reaction) => cx.resolve(cap, value, reaction),
            Stage::Wrapped(reaction) => {
                let Value::Object(source) = value else {
                    return Err(Fault::InvalidState);
                };
                pin!(reaction.attach(host, cx.budget, cx.heap, jobs, source, cap)).await?;
                Ok(Step::Complete(BuiltinStep::Return(Value::Object(
                    cap.promise,
                ))))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Call(Capability, Stage),
    Close(Option<Capability>, iterator_record::Resume),
    Settled(ObjectId),
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Method(Method, Option<Value>),
    Result(Option<ObjectId>),
    Done(ObjectId, Option<ObjectId>),
    Value(Reaction),
    Wrapped(Reaction),
}

#[derive(Clone, Copy, Debug)]
enum Method {
    Return(ObjectId),
    Throw(ObjectId),
    Dispose(Value),
}

#[derive(Clone, Copy, Debug)]
enum Reaction {
    Done,
    Yield(Option<ObjectId>),
    Dispose,
}

impl Reaction {
    async fn attach<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        jobs: &mut Jobs<H>,
        source: ObjectId,
        cap: Capability,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost + JobHost,
    {
        let fulfilled = match self {
            Self::Done => ObjectKind::IteratorUnwrap(true),
            Self::Yield(_) => ObjectKind::IteratorUnwrap(false),
            Self::Dispose => ObjectKind::PromiseFunction(Function::Thunk(Settlement::Fulfilled(
                Value::Undefined,
            ))),
        };
        let slots = if matches!(self, Self::Yield(Some(_))) {
            9
        } else {
            6
        };
        pin!(jobs.reserve(host, budget)).await?;
        pin!(heap.reserve(host, budget, slots, 10)).await?;
        let mut batch = heap.batch();
        let mut functions = Functions::new(host, budget, &mut batch)?;
        let fulfilled = Some(functions.reaction(fulfilled)?);
        let rejected = if let Self::Yield(Some(object)) = self {
            Some(functions.reaction(ObjectKind::IteratorReject(object))?)
        } else {
            None
        };
        let reactions = Reactions {
            fulfilled,
            rejected,
            capability: Some(cap.callbacks),
        };
        promise_objects::attach(host, budget, batch, jobs, source, reactions)
    }
}

struct Context<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
}

impl<H: HeapHost> Context<'_, H> {
    async fn capability(&mut self) -> Result<Capability, Fault<H::Error>> {
        pin!(self.heap.reserve(self.host, self.budget, 10, 10)).await?;
        let mut batch = self.heap.batch();
        let cap = promise_objects::new_capability(self.host, self.budget, &mut batch)?;
        self.budget.check(self.host)?;
        batch.commit();
        Ok(cap)
    }

    async fn type_error(&mut self, cap: Capability) -> Result<Step, Fault<H::Error>> {
        let error = pin!(bootstrap::guest_error(
            self.host,
            self.budget,
            self.heap,
            ErrorKind::Type
        ))
        .await?;
        Ok(settle(cap, Err(error)))
    }

    async fn iterator_result(
        &mut self,
        value: Value,
        done: bool,
    ) -> Result<Value, Fault<H::Error>> {
        pin!(self.heap.reserve(
            self.host,
            self.budget,
            iterator_result::SLOTS,
            iterator_result::UNITS
        ))
        .await?;
        let id = iterator_result::create(self.host, self.budget, self.heap, value, done)?;
        Ok(Value::Object(id))
    }

    async fn lookup(
        &mut self,
        cap: Capability,
        method: Method,
        arg: Option<Value>,
        get: Get,
    ) -> Result<Step, Fault<H::Error>> {
        let (receiver, stage) = match method {
            Method::Return(id) => (Value::Object(id), Stage::Result(None)),
            Method::Throw(id) => (Value::Object(id), Stage::Result(Some(id))),
            Method::Dispose(receiver) => (receiver, Stage::Value(Reaction::Dispose)),
        };
        let value = match get {
            Get::Getter(id) => {
                return Ok(request(id, receiver, None, cap, Stage::Method(method, arg)));
            }
            Get::Value(value) => value,
        };
        if matches!(value, Value::Null | Value::Undefined) {
            return match method {
                Method::Return(_) => {
                    let result =
                        pin!(self.iterator_result(arg.unwrap_or(Value::Undefined), true)).await?;
                    Ok(settle(cap, Ok(result)))
                }
                Method::Throw(object) => {
                    let progress = iterator_record::close(
                        self.host,
                        self.budget,
                        self.heap,
                        object,
                        BuiltinStep::Return(Value::Undefined),
                    )?;
                    pin!(self.closed(Some(cap), progress)).await
                }
                Method::Dispose(_) => Ok(settle(cap, Ok(Value::Undefined))),
            };
        }
        if let Value::Object(id) = value
            && self.heap.kind(id)?.is_callable()
        {
            return Ok(request(id, receiver, arg, cap, stage));
        }
        pin!(self.type_error(cap)).await
    }

    fn done(
        &mut self,
        cap: Capability,
        result: ObjectId,
        close: Option<ObjectId>,
        done: Value,
    ) -> Result<Step, Fault<H::Error>> {
        let reaction = if coerce::to_boolean(self.heap, done)? {
            Reaction::Done
        } else {
            Reaction::Yield(close)
        };
        // The adapter retrieves value even when done is true.
        match access::named(
            self.host,
            self.budget,
            self.heap,
            result,
            &b"value".map(u16::from),
        )? {
            Get::Getter(id) => Ok(request(
                id,
                Value::Object(result),
                None,
                cap,
                Stage::Value(reaction),
            )),
            Get::Value(value) => self.resolve(cap, value, reaction),
        }
    }

    fn resolve(
        &self,
        cap: Capability,
        value: Value,
        reaction: Reaction,
    ) -> Result<Step, Fault<H::Error>> {
        let resolve = self.heap.intrinsic(Intrinsic::PromiseResolve)?;
        let promise = self.heap.intrinsic(Intrinsic::Promise)?;
        Ok(request(
            resolve,
            Value::Object(promise),
            Some(value),
            cap,
            Stage::Wrapped(reaction),
        ))
    }

    async fn closed(
        &mut self,
        cap: Option<Capability>,
        progress: Progress,
    ) -> Result<Step, Fault<H::Error>> {
        let Progress::Step(step) = progress else {
            return Err(Fault::InvalidState);
        };
        if let (Some(cap), CallStep::Complete(outcome)) = (cap, step) {
            // A missing throw method closes normally first. Even a
            // successful close then rejects with a fresh TypeError.
            if let BuiltinStep::Throw(reason) = outcome {
                return Ok(settle(cap, Err(reason)));
            }
            return pin!(self.type_error(cap)).await;
        }
        Ok(step.map_resume(|next| Resume(Next::Close(cap, next))))
    }
}

/// Wrap a synchronous iterator after its next property was retrieved.
pub async fn wrap<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    iterator: ObjectId,
    next: Value,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    heap.kind(iterator)?;
    let next = if let Value::Object(id) = next {
        heap.kind(id)?;
        Some(id)
    } else {
        None
    };
    let prototype = heap.intrinsic(Intrinsic::AsyncFromSyncIteratorPrototype)?;
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    heap.create_object(
        host,
        budget,
        ObjectKind::AsyncFromSync { iterator, next },
        Some(prototype),
    )
}

fn request(
    callee: ObjectId,
    receiver: Value,
    arg: Option<Value>,
    cap: Capability,
    stage: Stage,
) -> Step {
    Step::Call {
        callee,
        receiver,
        args: arg.map_or(Arguments::None, Arguments::One),
        resume: Resume(Next::Call(cap, stage)),
    }
}

const fn settle(cap: Capability, result: Result<Value, Value>) -> Step {
    let (callee, value) = match result {
        Ok(value) => (cap.callbacks.resolve, value),
        Err(value) => (cap.callbacks.reject, value),
    };
    Step::Call {
        callee,
        receiver: Value::Undefined,
        args: Arguments::One(value),
        resume: Resume(Next::Settled(cap.promise)),
    }
}
