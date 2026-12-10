//! Async generator requests, yield resumptions and post-body queue draining.
#![no_std]

use core::pin::pin;

use jillclimb_activation_site::{Site, site};
use jillclimb_call::ErrorKind;
use jillclimb_frames::{Arguments, Stack, StackHost};
use jillclimb_heap::{AsyncGenerator, Heap, HeapHost, ObjectKind};
use jillclimb_jobs::{Callbacks, JobHost, Jobs, Request, Requests, Resumption};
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
        + JobHost
        + ProgramHost
        + StackHost<Activation, StackError = <H as Host>::Error>
        + SuspensionAccess<Activation>,
{
    pub async fn run(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        action: Pull,
    ) -> Result<Flow, Fault<H::Error>> {
        let (owner, result, done, mut queue) = match action {
            Pull::Call(request) => return pin!(self.call(stack, request)).await,
            Pull::More(owner) => return pin!(self.more(stack, owner)).await,
            Pull::Yield(owner, value) => {
                let AsyncGenerator::Executing(queue) = self.state(owner)? else {
                    return Err(Fault::InvalidState);
                };
                (owner, Ok(value), false, queue)
            }
            Pull::Finish(owner, result) => {
                // AsyncGeneratorStart removes the body context before
                // completing the front request and draining the rest.
                let Activation::Native(caller) = stack.top()?.context else {
                    return Err(Fault::InvalidState);
                };
                self.heap.enter_realm(caller.realm())?;
                let AsyncGenerator::Executing(queue) = self.state(owner)? else {
                    return Err(Fault::InvalidState);
                };
                (owner, result, true, queue)
            }
            Pull::Returned(owner, result) => {
                let AsyncGenerator::Draining(queue) = self.state(owner)? else {
                    return Err(Fault::InvalidState);
                };
                (owner, result, true, queue)
            }
        };
        // A resolving function can run a guest getter. Unlink first and
        // keep the executing/draining state visible until that call returns.
        let mut callbacks = None;
        self.heap
            .transition(self.host, stack.budget(), owner, |budget| {
                let request = self
                    .jobs
                    .pop_request(self.host, budget, owner, &mut queue)?;
                callbacks = Some(request.callbacks);
                Ok(ObjectKind::AsyncGenerator(if done {
                    AsyncGenerator::Draining(queue)
                } else {
                    AsyncGenerator::Executing(queue)
                }))
            })?;
        let callbacks = callbacks.ok_or(Fault::InvalidState)?;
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
        if state == AsyncGenerator::SuspendedStart
            && !matches!(request.completion, Resumption::Next(_))
        {
            self.heap
                .transition(host, stack.budget(), owner, |budget| {
                    self.suspensions
                        .discard(host, budget, owner)
                        .map_err(Fault::widen)?;
                    Ok(ObjectKind::AsyncGenerator(AsyncGenerator::Completed))
                })?;
            state = AsyncGenerator::Completed;
        }
        if state == AsyncGenerator::Completed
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
        let mut queue = match state {
            AsyncGenerator::Executing(q) | AsyncGenerator::Draining(q) => q,
            AsyncGenerator::SuspendedStart
            | AsyncGenerator::SuspendedYield
            | AsyncGenerator::Completed => Requests::EMPTY,
        };
        pin!(self.jobs.reserve(host, stack.budget())).await?;
        self.heap
            .transition(host, stack.budget(), owner, |budget| {
                self.jobs
                    .push_request(host, budget, owner, &mut queue, request)?;
                let updated = if matches!(
                    state,
                    AsyncGenerator::Draining(_) | AsyncGenerator::Completed
                ) {
                    AsyncGenerator::Draining(queue)
                } else {
                    AsyncGenerator::Executing(queue)
                };
                Ok(ObjectKind::AsyncGenerator(updated))
            })?;
        match state {
            AsyncGenerator::Executing(_) | AsyncGenerator::Draining(_) => {
                Ok(Flow::Complete(None, Ok(Value::Undefined)))
            }
            AsyncGenerator::Completed => Ok(Flow::Async(Async::Generator(Pull::More(owner)))),
            AsyncGenerator::SuspendedStart | AsyncGenerator::SuspendedYield => {
                pin!(self.suspensions.resume(host, stack, owner)).await?;
                self.inject(
                    stack,
                    owner,
                    request.completion,
                    state == AsyncGenerator::SuspendedStart,
                )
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
        match self.state(owner)? {
            AsyncGenerator::Executing(queue) => {
                if let Some(request) = self.jobs.first_request(owner, queue)? {
                    return self.inject(stack, owner, request.completion, false);
                }
                self.heap.transition(host, stack.budget(), owner, |_| {
                    Ok(ObjectKind::AsyncGenerator(AsyncGenerator::SuspendedYield))
                })?;
                pin!(self.suspensions.suspend(host, stack, owner)).await?;
            }
            AsyncGenerator::Draining(queue) => {
                if let Some(request) = self.jobs.first_request(owner, queue)? {
                    if let Resumption::Return(value) = request.completion {
                        let native =
                            Activation::Native(Native::awaiting_return(self.heap.realm(), owner));
                        pin!(stack.push(host, native, 0, Arguments::Values(&[]))).await?;
                        return Ok(Flow::Async(Async::Value(value)));
                    }
                    let result = completed(request.completion).ok_or(Fault::InvalidState)?;
                    return Ok(Flow::Async(Async::Generator(Pull::Returned(owner, result))));
                }
                self.heap.transition(host, stack.budget(), owner, |_| {
                    Ok(ObjectKind::AsyncGenerator(AsyncGenerator::Completed))
                })?;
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
        completion: Resumption,
        start: bool,
    ) -> Result<Flow, Fault<H::Error>> {
        let view = stack.top()?;
        let Activation::Guest(cursor) = view.context else {
            return Err(Fault::InvalidState);
        };
        if cursor.generator != Some(owner)
            || cursor.async_body.is_some()
            || cursor.destination.is_some()
        {
            return Err(Fault::InvalidState);
        }
        let instruction = site(self.heap, self.programs, *cursor, view.registers.len())?;
        if start {
            if !matches!(instruction, Site::Start { asynchronous: true })
                || !matches!(completion, Resumption::Next(_))
            {
                return Err(Fault::InvalidState);
            }
        } else {
            let Site::Yield {
                dst,
                asynchronous: true,
                ..
            } = instruction
            else {
                return Err(Fault::InvalidState);
            };
            match completion {
                Resumption::Next(value) => write(view.registers, dst, value)?,
                Resumption::Throw(reason) => return Ok(Flow::Complete(None, Err(reason))),
                Resumption::Return(value) => {
                    // AsyncGeneratorUnwrapYieldResumption awaits inside
                    // the generator even if a foreign method resumed it.
                    self.heap.enter_realm(self.heap.realm_of(owner)?)?;
                    return Ok(Flow::Async(Async::Value(value)));
                }
            }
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

const fn completed(request: Resumption) -> Option<Result<Value, Value>> {
    match request {
        Resumption::Next(_) => Some(Ok(Value::Undefined)),
        Resumption::Throw(reason) => Some(Err(reason)),
        Resumption::Return(_) => None,
    }
}
