//! Async generator requests, yield resumptions and post-body queue draining.
#![no_std]

use core::pin::pin;

use jillclimb_activation_site::{Site, site};
use jillclimb_call::ErrorKind;
use jillclimb_cursor::FrameReturn;
use jillclimb_frames::{Arguments, Stack, StackHost};
use jillclimb_heap::{AsyncGenerator, Heap, HeapHost, ObjectKind};
use jillclimb_jobs::{Callbacks, JobHost, Jobs, Request, Resumption};
use jillclimb_policy::{Fault, Host};
use jillclimb_programs::{ProgramHost, Programs};
use jillclimb_promise_objects::Capability;
use jillclimb_suspension::{SuspensionAccess, Suspensions};
use jillclimb_value::{ObjectId, Value};
use jillclimb_vm_call::{Activation, AfterAsync, Async, Flow, Native, Pull};
use jillclimb_vm_flow::write;

pub struct Generators<'a, H>
where
    H: HeapHost + JobHost + ProgramHost + SuspensionAccess<Activation>,
{
    pub host: &'a H,
    pub heap: &'a mut Heap<H>,
    pub jobs: &'a mut Jobs<H>,
    pub programs: &'a Programs<H>,
    pub suspensions: &'a mut Suspensions<H, Activation>,
}

impl<H> Generators<'_, H>
where
    H: HeapHost
        + JobHost<RequestOwner = jillclimb_heap::RequestOwner>
        + ProgramHost
        + StackHost<Activation, StackError = <H as Host>::Error>
        + SuspensionAccess<Activation>,
{
    pub async fn run(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        action: Pull,
    ) -> Result<Flow, Fault<H::Error>> {
        let (owner, result, done, state) = match action {
            Pull::Call(request) => return pin!(self.call(stack, request)).await,
            Pull::More(owner) => return pin!(self.more(stack, owner)).await,
            Pull::Yield(owner, value) => {
                let state @ AsyncGenerator::Executing(_) = self.state(owner)? else {
                    return Err(Fault::InvalidState);
                };
                (owner, Ok(value), false, state)
            }
            Pull::Finish(owner, result) => {
                // AsyncGeneratorStart removes the body context before
                // completing the front request and draining the rest.
                let Activation::Native(caller) = stack.top()?.context else {
                    return Err(Fault::InvalidState);
                };
                self.heap.enter_realm(caller.realm())?;
                let state @ AsyncGenerator::Executing(_) = self.state(owner)? else {
                    return Err(Fault::InvalidState);
                };
                (owner, result, true, state)
            }
            Pull::Returned(owner, result) => {
                let state @ AsyncGenerator::Draining(_) = self.state(owner)? else {
                    return Err(Fault::InvalidState);
                };
                (owner, result, true, state)
            }
        };
        // A resolving function can run a guest getter. Unlink first and
        // keep the executing/draining state visible until that call returns.
        let callbacks = self
            .heap
            .edit_async_generator(self.host, stack.budget(), owner, state)?
            .complete(self.jobs, done)?;
        pin!(self.settle(stack, callbacks, result, done, AfterAsync::More(owner))).await
    }

    fn state(&self, owner: ObjectId) -> Result<AsyncGenerator, Fault<H::Error>> {
        let ObjectKind::AsyncGenerator(state) = self.heap.kind(owner)? else {
            return Err(Fault::InvalidState);
        };
        Ok(state)
    }

    async fn call(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        completion: Resumption,
    ) -> Result<Flow, Fault<H::Error>> {
        let cap = pin!(Capability::intrinsic(self.host, stack.budget(), self.heap)).await?;
        let Activation::Native(native) = stack.top()?.context else {
            return Err(Fault::InvalidState);
        };
        let receiver = native.generator_receiver(cap.promise)?;
        if let Value::Object(owner) = receiver
            && let ObjectKind::AsyncGenerator(state) = self.heap.kind(owner)?
        {
            let request = Request {
                completion,
                callbacks: cap.callbacks,
            };
            return pin!(self.enqueue(stack, owner, state, request)).await;
        }
        let reason = pin!(jillclimb_bootstrap::guest_error(
            self.host,
            stack.budget(),
            self.heap,
            ErrorKind::Type
        ))
        .await?;
        pin!(self.settle(
            stack,
            cap.callbacks,
            Err(reason),
            true,
            AfterAsync::Return(None)
        ))
        .await
    }

    async fn enqueue(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        owner: ObjectId,
        mut state: AsyncGenerator,
        request: Request,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        let action = match state {
            AsyncGenerator::SuspendedStart => match request.completion {
                Resumption::Next(_) => Enqueue::Resume(Injection::Start),
                Resumption::Return(_) | Resumption::Throw(_) => {
                    self.suspensions.close(
                        self.heap
                            .edit_async_generator(host, stack.budget(), owner, state)?
                            .prepare_close()?,
                    )?;
                    state = AsyncGenerator::Completed;
                    Enqueue::Completed
                }
            },
            AsyncGenerator::SuspendedYield => Enqueue::Resume(Injection::Yield(request.completion)),
            AsyncGenerator::Completed => Enqueue::Completed,
            AsyncGenerator::Executing(_) | AsyncGenerator::Draining(_) => Enqueue::Active,
        };
        if matches!(action, Enqueue::Completed)
            && let Some(result) = completed(request.completion)
        {
            return pin!(self.settle(
                stack,
                request.callbacks,
                result,
                true,
                AfterAsync::Return(None)
            ))
            .await;
        }
        pin!(self.jobs.reserve(host, stack.budget())).await?;
        self.heap
            .edit_async_generator(host, stack.budget(), owner, state)?
            .enqueue(self.jobs, request)?;
        match action {
            Enqueue::Active => Ok(Flow::Complete(None, Ok(Value::Undefined))),
            Enqueue::Completed => Ok(Flow::Async(Async::Generator(Pull::More(owner)))),
            Enqueue::Resume(injection) => {
                pin!(self.suspensions.resume(host, stack, owner)).await?;
                self.inject(stack, owner, injection)
            }
        }
    }

    /// A yield can continue immediately if a request arrived before or
    /// during settlement. A completed body drains until a return must await.
    async fn more(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        owner: ObjectId,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        let state = self.state(owner)?;
        match state {
            AsyncGenerator::Executing(queue) => {
                if let Some(request) = queue.first(self.jobs, owner)? {
                    return self.inject(stack, owner, Injection::Yield(request.completion));
                }
                self.heap
                    .edit_async_generator(host, stack.budget(), owner, state)?
                    .rest()?;
                pin!(self.suspensions.suspend(host, stack, owner)).await?;
            }
            AsyncGenerator::Draining(queue) => {
                if let Some(request) = queue.first(self.jobs, owner)? {
                    if let Resumption::Return(value) = request.completion {
                        let native =
                            Activation::Native(Native::awaiting_return(self.heap.realm(), owner));
                        pin!(stack.push(host, native, 0, Arguments::Values(&[]))).await?;
                        return Ok(Flow::Async(Async::Value(value)));
                    }
                    let result = completed(request.completion).ok_or(Fault::InvalidState)?;
                    return Ok(Flow::Async(Async::Generator(Pull::Returned(owner, result))));
                }
                self.heap
                    .edit_async_generator(host, stack.budget(), owner, state)?
                    .rest()?;
            }
            AsyncGenerator::SuspendedStart
            | AsyncGenerator::SuspendedYield
            | AsyncGenerator::Completed => return Err(Fault::InvalidState),
        }
        Ok(Flow::Complete(None, Ok(Value::Undefined)))
    }

    /// Only an injected return awaits its argument. A throw unwinds at
    /// the pending yield, and the first next ignores its argument.
    fn inject(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        owner: ObjectId,
        injection: Injection,
    ) -> Result<Flow, Fault<H::Error>> {
        let view = stack.top()?;
        let Activation::Guest(cursor) = view.context else {
            return Err(Fault::InvalidState);
        };
        if !matches!(cursor.returns, FrameReturn::AsyncGenerator(id) if id == owner) {
            return Err(Fault::InvalidState);
        }
        let instruction = site(self.heap, self.programs, *cursor, view.registers.len())?;
        match (injection, instruction) {
            (Injection::Start, Site::Start { asynchronous: true }) => {}
            (Injection::Yield(completion), Site::AsyncYield { dst, .. }) => match completion {
                Resumption::Next(value) => write(view.registers, dst, value)?,
                Resumption::Throw(reason) => return Ok(Flow::Complete(None, Err(reason))),
                Resumption::Return(value) => {
                    // AsyncGeneratorUnwrapYieldResumption awaits inside
                    // the generator even if a foreign method resumed it.
                    self.heap.enter_realm(self.heap.realm_of(owner)?)?;
                    return Ok(Flow::Async(Async::Value(value)));
                }
            },
            _ => return Err(Fault::InvalidState),
        }
        cursor.advance()?;
        Ok(Flow::Run)
    }

    async fn settle(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        callbacks: Callbacks,
        result: Result<Value, Value>,
        done: bool,
        next: AfterAsync,
    ) -> Result<Flow, Fault<H::Error>> {
        let result = match result {
            Ok(value) => Ok(pin!(jillclimb_iterator_result::result(
                self.host,
                stack.budget(),
                self.heap,
                value,
                done
            ))
            .await?),
            Err(reason) => Err(reason),
        };
        let step = next.settle(callbacks, result);
        pin!(jillclimb_vm_call::suspend(
            self.host,
            stack,
            self.heap.realm(),
            None,
            step
        ))
        .await
    }
}

enum Enqueue {
    Resume(Injection),
    Active,
    Completed,
}

/// Only a yield receives a completion. An abrupt request on a fresh
/// generator closes it without ever entering the body.
enum Injection {
    Start,
    Yield(Resumption),
}

const fn completed(request: Resumption) -> Option<Result<Value, Value>> {
    match request {
        Resumption::Next(_) => Some(Ok(Value::Undefined)),
        Resumption::Throw(reason) => Some(Err(reason)),
        Resumption::Return(_) => None,
    }
}
