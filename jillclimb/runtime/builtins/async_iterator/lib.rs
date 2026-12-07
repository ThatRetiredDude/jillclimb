//! Async-from-sync iterators and async iterator disposal (ECMA-262 §27.1).
//! All guest calls, including accessors, return to the VM's frame stack.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{AsyncIteratorMethod, Builtin, Intrinsic, IteratorField};
use jillclimb_iterator_record::Progress;
use jillclimb_jobs::{Function, JobHost, Jobs, Reactions, Settlement};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_promise_objects::{Capability, Functions};
use jillclimb_value::{ObjectId, Value};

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
            let progress = jillclimb_iterator_record::close(
                host,
                cx.budget,
                cx.heap,
                object,
                BuiltinStep::Throw(call.arg(0)),
            )?;
            return pin!(cx.closed(None, progress)).await;
        }
        if let Self::Dispose = self {
            let cap = pin!(Capability::intrinsic(host, cx.budget, cx.heap)).await?;
            let receiver = call.receiver;
            let step = pin!(jillclimb_proxy_trap::read_named_v(
                host,
                cx.budget,
                cx.heap,
                receiver,
                IteratorField::Return.units()
            ))
            .await?;
            return pin!(cx.read(cap, Read::Method(Method::Dispose(receiver), None), step)).await;
        }
        let Value::Object(wrapper) = call.receiver else {
            return Ok(invalid);
        };
        let ObjectKind::AsyncFromSync { iterator, next } = cx.heap.kind(wrapper)? else {
            return Ok(invalid);
        };
        let cap = pin!(Capability::intrinsic(host, cx.budget, cx.heap)).await?;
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
            return pin!(cx.error(cap, ErrorKind::Type)).await;
        }
        let (method, name) = if let Self::Return = self {
            (Method::Return(iterator), IteratorField::Return)
        } else {
            (Method::Throw(iterator), IteratorField::Throw)
        };
        let step = jillclimb_iterator_record::field(host, cx.budget, cx.heap, iterator, name)?;
        pin!(cx.read(cap, Read::Method(method, arg), step)).await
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
                    let progress = jillclimb_iterator_record::close(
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
            Stage::Read(field) => {
                pin!(cx.read(cap, field, CallStep::Complete(BuiltinStep::Return(value)))).await
            }
            Stage::Result(close) => {
                let Value::Object(result) = value else {
                    return pin!(cx.error(cap, ErrorKind::Type)).await;
                };
                let step = jillclimb_iterator_record::field(
                    host,
                    cx.budget,
                    cx.heap,
                    result,
                    IteratorField::Done,
                )?;
                pin!(cx.read(cap, Read::Done(result, close), step)).await
            }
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
    Close(Option<Capability>, jillclimb_iterator_record::Resume),
    Settled(ObjectId),
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Read(Read),
    Result(Option<ObjectId>),
    Wrapped(Reaction),
}

#[derive(Clone, Copy, Debug)]
enum Read {
    Method(Method, Option<Value>),
    Done(ObjectId, Option<ObjectId>),
    Value(Reaction),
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
        jillclimb_promise_objects::attach(host, budget, batch, jobs, source, reactions)
    }
}

struct Context<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
}

impl<H: HeapHost> Context<'_, H> {
    async fn error(&mut self, cap: Capability, kind: ErrorKind) -> Result<Step, Fault<H::Error>> {
        let error = pin!(jillclimb_bootstrap::guest_error(
            self.host,
            self.budget,
            self.heap,
            kind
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
            jillclimb_iterator_result::SLOTS,
            jillclimb_iterator_result::UNITS
        ))
        .await?;
        let id = jillclimb_iterator_result::create(self.host, self.budget, self.heap, value, done)?;
        Ok(Value::Object(id))
    }

    async fn method(
        &mut self,
        cap: Capability,
        method: Method,
        arg: Option<Value>,
        value: Value,
    ) -> Result<Step, Fault<H::Error>> {
        let (receiver, stage) = match method {
            Method::Return(id) => (Value::Object(id), Stage::Result(None)),
            Method::Throw(id) => (Value::Object(id), Stage::Result(Some(id))),
            Method::Dispose(receiver) => (receiver, Stage::Read(Read::Value(Reaction::Dispose))),
        };
        if matches!(value, Value::Null | Value::Undefined) {
            return match method {
                Method::Return(_) => {
                    let result =
                        pin!(self.iterator_result(arg.unwrap_or(Value::Undefined), true)).await?;
                    Ok(settle(cap, Ok(result)))
                }
                Method::Throw(object) => {
                    let progress = jillclimb_iterator_record::close(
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
        pin!(self.error(cap, ErrorKind::Type)).await
    }

    async fn read(
        &mut self,
        cap: Capability,
        mut field: Read,
        mut step: CallStep<()>,
    ) -> Result<Step, Fault<H::Error>> {
        loop {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            let value = match step {
                CallStep::Complete(BuiltinStep::Return(value)) => value,
                CallStep::Complete(BuiltinStep::Throw(reason)) => {
                    return Ok(settle(cap, Err(reason)));
                }
                CallStep::Complete(BuiltinStep::Error(kind)) => {
                    return pin!(self.error(cap, kind)).await;
                }
                CallStep::Call { .. } | CallStep::Forward { .. } => {
                    return Ok(step.map_resume(|()| Resume(Next::Call(cap, Stage::Read(field)))));
                }
            };
            match field {
                Read::Method(method, arg) => {
                    return pin!(self.method(cap, method, arg, value)).await;
                }
                Read::Value(reaction) => return self.resolve(cap, value, reaction),
                Read::Done(result, close) => {
                    let reaction = if jillclimb_coerce::to_boolean(self.heap, value)? {
                        Reaction::Done
                    } else {
                        Reaction::Yield(close)
                    };
                    // Read value even when done is true. A getter failure
                    // rejects the capability without closing the source.
                    step = jillclimb_iterator_record::field(
                        self.host,
                        self.budget,
                        self.heap,
                        result,
                        IteratorField::Value,
                    )?;
                    field = Read::Value(reaction);
                }
            }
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
            let kind = match outcome {
                BuiltinStep::Throw(reason) => return Ok(settle(cap, Err(reason))),
                BuiltinStep::Error(kind) => kind,
                BuiltinStep::Return(_) => ErrorKind::Type,
            };
            return pin!(self.error(cap, kind)).await;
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
