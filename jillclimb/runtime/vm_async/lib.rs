//! Async function activation, intrinsic promise resolution and resumption.
#![no_std]

use core::pin::pin;

use jillclimb_activation_site::{Site, site};
use jillclimb_await_pair::Handlers;
use jillclimb_bytecode::{Register, Target};
use jillclimb_cursor::{AsyncBody, Cursor};
use jillclimb_frames::{Stack, StackHost};
use jillclimb_heap::{AsyncGenerator, Heap, HeapHost, ObjectKind};
use jillclimb_jobs::{JobHost, Jobs, Reactions, Resumption, Settlement};
use jillclimb_policy::{Fault, Host};
use jillclimb_programs::{ProgramHost, Programs};
use jillclimb_suspension::{SuspensionAccess, Suspensions};
use jillclimb_value::{ObjectId, Value};
use jillclimb_vm_call::{Activation, AfterAsync, Async, AwaitPoint, Flow};
use jillclimb_vm_flow::write;

pub struct Functions<'a, H>
where
    H: HeapHost + JobHost + ProgramHost + SuspensionAccess<Activation>,
{
    pub host: &'a H,
    pub heap: &'a mut Heap<H>,
    pub jobs: &'a mut Jobs<H>,
    pub programs: &'a Programs<H>,
    pub suspensions: &'a mut Suspensions<H, Activation>,
}

impl<H> Functions<'_, H>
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
        action: Async,
    ) -> Result<Flow, Fault<H::Error>> {
        match action {
            Async::Generator(step) => {
                let mut generators = jillclimb_vm_async_generator::Generators {
                    host: self.host,
                    heap: self.heap,
                    jobs: self.jobs,
                    programs: self.programs,
                    suspensions: self.suspensions,
                };
                pin!(generators.run(stack, step)).await
            }
            Async::Start(top) => pin!(self.start(stack, top)).await,
            Async::Value(value) => {
                let step = AwaitPoint::Park.resolve(self.heap, value)?;
                pin!(jillclimb_vm_call::suspend(
                    self.host,
                    stack,
                    self.heap.realm(),
                    None,
                    step
                ))
                .await
            }
            Async::Park(source) => pin!(self.park(stack, source)).await,
            Async::FinishDisposal {
                output,
                destination,
                resolution,
            } => {
                match resolution {
                    Ok(source) => {
                        pin!(jillclimb_promise_objects::await_disposal(
                            self.host,
                            stack.budget(),
                            self.heap,
                            self.jobs,
                            source,
                            output
                        ))
                        .await?;
                    }
                    Err(error) => jillclimb_promise_objects::finish_disposal(
                        self.host,
                        stack.budget(),
                        self.heap,
                        output,
                        Err(error),
                    )?,
                }
                stack.pop()?;
                Ok(Flow::Complete(
                    destination,
                    Ok(Value::Object(output.promise())),
                ))
            }
            Async::Resume(handler, sent) => pin!(self.resume(stack, handler, sent)).await,
            Async::Finish(result) => {
                let Activation::Guest(cursor) = stack.pop()? else {
                    return Err(Fault::InvalidState);
                };
                let body = cursor.async_body.ok_or(Fault::InvalidState)?;
                // A module discards its normal completion, including any
                // object in the return register of imported bytecode.
                let result = if cursor.function.is_none() && result.is_ok() {
                    Ok(Value::Undefined)
                } else {
                    result
                };
                let step = AfterAsync::Return(body.promise).settle(body.callbacks, result);
                pin!(jillclimb_vm_call::suspend(
                    self.host,
                    stack,
                    self.heap.realm(),
                    cursor.destination,
                    step
                ))
                .await
            }
        }
    }

    // The capability exists before the first parameter initializer.
    // Uncaught parameter errors reject this same promise.
    async fn start(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        top: Option<ObjectId>,
    ) -> Result<Flow, Fault<H::Error>> {
        let cap = pin!(jillclimb_promise_objects::Capability::intrinsic(
            self.host,
            stack.budget(),
            self.heap
        ))
        .await?;
        // ExecuteAsyncModule settles the top-level capability in a
        // separate reaction, even when no await expression is reached.
        let module = matches!(
            stack.top()?.context,
            Activation::Guest(cursor) if cursor.function.is_none()
        );
        let promise = if module {
            let budget = stack.budget();
            let top = match top {
                Some(promise) => {
                    pin!(jillclimb_promise_objects::Capability::module(
                        self.host, budget, self.heap, promise
                    ))
                    .await?
                }
                None => {
                    pin!(jillclimb_promise_objects::Capability::intrinsic(
                        self.host, budget, self.heap
                    ))
                    .await?
                }
            };
            pin!(self.jobs.reserve(self.host, budget)).await?;
            pin!(jillclimb_promise_objects::attach(
                self.host,
                budget,
                self.heap.batch(),
                self.jobs,
                cap.promise,
                Reactions::Then {
                    fulfilled: None,
                    rejected: None,
                    capability: top.callbacks,
                },
            ))
            .await?;
            top.promise
        } else {
            cap.promise
        };
        let view = stack.top()?;
        let Activation::Guest(cursor) = view.context else {
            return Err(Fault::InvalidState);
        };
        if cursor.async_body.is_some() || cursor.generator.is_some() || cursor.construct.is_some() {
            return Err(Fault::InvalidState);
        }
        view.budget.check(self.host)?;
        cursor.async_body = Some(AsyncBody {
            promise: Some(promise),
            callbacks: cap.callbacks,
        });
        Ok(Flow::Run)
    }

    /// Even fulfilled promises resume from a job. Each await uses a
    /// fresh identity, so an earlier reaction cannot resume a later await.
    async fn park(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        source: ObjectId,
    ) -> Result<Flow, Fault<H::Error>> {
        let host = self.host;
        let budget = stack.budget();
        pin!(self.jobs.reserve(host, budget)).await?;
        // Two anonymous functions and their length and name properties.
        pin!(self.heap.reserve(host, budget, 9, 10)).await?;
        let view = stack.top()?;
        let (dst, result) = match view.context {
            Activation::Native(native) => native.park_output()?,
            Activation::Guest(cursor) if cursor.generator.is_some() => {
                self.destination(*cursor, view.registers.len())?;
                (None, Value::Undefined)
            }
            Activation::Guest(cursor) => {
                let body = cursor.async_body.as_mut().ok_or(Fault::InvalidState)?;
                let value = body.promise.take().map_or(Value::Undefined, Value::Object);
                (cursor.destination.take(), value)
            }
        };
        let output = view.context.callbacks();
        let mut batch = self.heap.batch();
        let mut functions =
            jillclimb_promise_objects::Functions::new(host, view.budget, &mut batch)?;
        // Link the two slots inside the batch before either can run.
        let owner = functions.reaction(ObjectKind::Await {
            source,
            peer: source,
            rejected: false,
            linked: true,
            output,
        })?;
        let reject = functions.reaction(ObjectKind::Await {
            source,
            peer: owner,
            rejected: true,
            linked: true,
            output: None,
        })?;
        batch.set_kind(
            owner,
            ObjectKind::Await {
                source,
                peer: reject,
                rejected: false,
                linked: true,
                output,
            },
        )?;
        let reactions = Reactions::Await {
            fulfilled: owner,
            rejected: reject,
        };
        pin!(jillclimb_promise_objects::attach(
            host,
            view.budget,
            batch,
            self.jobs,
            source,
            reactions
        ))
        .await?;
        pin!(self.suspensions.suspend(host, stack, owner)).await?;
        Ok(Flow::Complete(dst, Ok(result)))
    }

    async fn resume(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        handler: ObjectId,
        sent: Value,
    ) -> Result<Flow, Fault<H::Error>> {
        let Handlers {
            realm,
            source,
            owner,
            reject,
            output,
        } = Handlers::active(self.heap, handler)?;
        let rejected = handler == reject;
        let ObjectKind::Promise(promise) = self.heap.kind(source)? else {
            return Err(Fault::InvalidState);
        };
        let matches = match promise.result() {
            Some(Settlement::Fulfilled(value)) => !rejected && sent.same_value(value),
            Some(Settlement::Rejected(value)) => rejected && sent.same_value(value),
            None => false,
        };
        if !matches || realm != self.heap.realm() {
            return Err(Fault::InvalidState);
        }
        pin!(self.suspensions.resume(self.host, stack, owner)).await?;
        let view = stack.top()?;
        if view.context.callbacks() != output {
            return Err(Fault::InvalidState);
        }
        for id in [owner, reject] {
            self.heap
                .transition(self.host, view.budget, id, |_| Ok(ObjectKind::Ordinary))?;
        }
        let Activation::Guest(cursor) = view.context else {
            let result = if rejected { Err(sent) } else { Ok(sent) };
            return Ok(Flow::Complete(None, result));
        };
        let (dst, returned) = self.destination(*cursor, view.registers.len())?;
        if rejected {
            // An injected rejection unwinds at the pending await.
            return Ok(Flow::Complete(None, Err(sent)));
        }
        write(view.registers, dst, sent)?;
        if let Some(target) = returned {
            cursor.pc = target;
        } else {
            cursor.advance()?;
        }
        Ok(Flow::Run)
    }

    /// A return at an async yield awaits the sent value, unwinding
    /// at the yield on rejection or entering its return path on success.
    fn destination(
        &self,
        cursor: Cursor,
        registers: usize,
    ) -> Result<(Register, Option<Target>), Fault<H::Error>> {
        if cursor.destination.is_some() {
            return Err(Fault::InvalidState);
        }
        let instruction = site(self.heap, self.programs, cursor, registers)?;
        if let Some(body) = cursor.async_body {
            if cursor.generator.is_none()
                && body.promise.is_none()
                && let Site::Await {
                    generator: false,
                    dst,
                } = instruction
            {
                return Ok((dst, None));
            }
            return Err(Fault::InvalidState);
        }
        let owner = cursor.generator.ok_or(Fault::InvalidState)?;
        let ObjectKind::AsyncGenerator(AsyncGenerator::Executing(queue)) = self.heap.kind(owner)?
        else {
            return Err(Fault::InvalidState);
        };
        let request = self
            .jobs
            .first_request(owner, queue)?
            .ok_or(Fault::InvalidState)?;
        instruction
            .generator_await(matches!(request.completion, Resumption::Return(_)))
            .ok_or(Fault::InvalidState)
    }
}
