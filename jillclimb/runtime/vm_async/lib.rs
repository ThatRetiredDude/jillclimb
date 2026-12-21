//! Async function activation, intrinsic promise resolution and resumption.
#![no_std]

use core::pin::pin;

use jillclimb_activation_site::{Site, site};
use jillclimb_bytecode::{Register, Target};
use jillclimb_cursor::{AsyncBody, AsyncCaller, Cursor, FrameReturn};
use jillclimb_environment::EvaluationTarget;
use jillclimb_frames::{Stack, StackHost};
use jillclimb_heap::{AsyncGenerator, AwaitHandlers, Heap, HeapHost, ObjectKind};
use jillclimb_jobs::{JobHost, Jobs, Reactions, Resumption};
use jillclimb_policy::{Fault, Host};
use jillclimb_programs::{ProgramHost, Programs};
use jillclimb_suspension::{SuspensionAccess, Suspensions};
use jillclimb_value::{ObjectId, Value};
use jillclimb_vm_call::{Activation, AfterAsync, Async, AwaitPoint, AwaitReaction, Flow};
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
        + JobHost<RequestOwner = jillclimb_heap::RequestOwner>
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
            Async::Resume(reaction) => pin!(self.resume(stack, reaction)).await,
            Async::Finish(result) => {
                let Activation::Guest(cursor) = stack.pop()? else {
                    return Err(Fault::InvalidState);
                };
                let FrameReturn::Async(body) = cursor.returns else {
                    return Err(Fault::InvalidState);
                };
                // A module discards its normal completion, including any
                // object in the return register of imported bytecode.
                let result = if cursor.function.is_none() && result.is_ok() {
                    Ok(Value::Undefined)
                } else {
                    result
                };
                let step = AfterAsync::Return(body.caller.map(|caller| caller.promise))
                    .settle(self.heap.await_callbacks(body.callbacks)?, result);
                pin!(jillclimb_vm_call::suspend(
                    self.host,
                    stack,
                    self.heap.realm(),
                    body.caller.and_then(|caller| caller.destination),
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
        top: Option<EvaluationTarget>,
    ) -> Result<Flow, Fault<H::Error>> {
        let view = stack.top()?;
        let Activation::Guest(cursor) = view.context else {
            return Err(Fault::InvalidState);
        };
        match (&top, cursor.function) {
            (None, Some(_)) => {}
            (Some(start), None) => start.check(
                view.budget,
                self.heap.current_results(view.budget)?,
                cursor.base,
                cursor.code.ok_or(Fault::InvalidState)?,
            )?,
            _ => return Err(Fault::InvalidState),
        }
        let frame = (cursor.base, cursor.code, cursor.function);
        self.heap.suspend_getter(())?;
        let cap = pin!(jillclimb_promise_objects::Capability::intrinsic(
            self.host,
            stack.budget(),
            self.heap
        ))
        .await?;
        // ExecuteAsyncModule settles the top-level capability in a
        // separate reaction, even when no await expression is reached.
        let promise = if let Some(start) = top {
            let budget = stack.budget();
            let top = pin!(jillclimb_promise_objects::Capability::module(
                self.host, budget, self.heap, start
            ))
            .await?;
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
        if (cursor.base, cursor.code, cursor.function) != frame {
            return Err(Fault::InvalidState);
        }
        let FrameReturn::Ordinary(destination) = cursor.returns else {
            return Err(Fault::InvalidState);
        };
        view.budget.check(self.host)?;
        cursor.returns = FrameReturn::Async(AsyncBody {
            caller: Some(AsyncCaller {
                promise,
                destination,
            }),
            callbacks: self.heap.await_output(cap.callbacks)?,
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
        // Refuse a foreign continuation before taking the caller.
        let output = view.context.await_output();
        if let Some(pair) = output {
            self.heap.await_callbacks(pair)?;
        }
        let (dst, result) = match view.context {
            Activation::Native(native) => native.park_output(self.heap)?,
            Activation::Guest(cursor)
                if matches!(cursor.returns, FrameReturn::AsyncGenerator(_)) =>
            {
                self.destination(*cursor, view.registers.len())?;
                (None, Value::Undefined)
            }
            Activation::Guest(cursor) => {
                let FrameReturn::Async(body) = &mut cursor.returns else {
                    return Err(Fault::InvalidState);
                };
                match body.caller.take() {
                    Some(caller) => (caller.destination, Value::Object(caller.promise)),
                    None => (None, Value::Undefined),
                }
            }
        };
        let mut batch = self.heap.batch();
        let functions = jillclimb_promise_objects::Functions::new(host, view.budget, &mut batch)?;
        let (owner, reactions) = functions.await_pair(source, output)?;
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
        reaction: AwaitReaction,
    ) -> Result<Flow, Fault<H::Error>> {
        let (handler, sent) = reaction.into_parts().enter(self.heap)?;
        let handlers = AwaitHandlers::resume(self.host, stack.budget(), self.heap, handler, sent)?;
        pin!(self.suspensions.resume(self.host, stack, handlers.owner())).await?;
        let view = stack.top()?;
        let rejected = handlers.complete(view.budget, view.context.await_output())?;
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
        let instruction = site(self.heap, self.programs, cursor, registers)?;
        let owner = match (cursor.returns, instruction) {
            (
                FrameReturn::Async(AsyncBody { caller: None, .. }),
                Site::Await {
                    generator: false,
                    dst,
                },
            ) => return Ok((dst, None)),
            (FrameReturn::AsyncGenerator(owner), _) => owner,
            _ => return Err(Fault::InvalidState),
        };
        let ObjectKind::AsyncGenerator(AsyncGenerator::Executing(queue)) = self.heap.kind(owner)?
        else {
            return Err(Fault::InvalidState);
        };
        let request = queue.first(self.jobs, owner)?.ok_or(Fault::InvalidState)?;
        instruction
            .generator_await(matches!(request.completion, Resumption::Return(_)))
            .ok_or(Fault::InvalidState)
    }
}
