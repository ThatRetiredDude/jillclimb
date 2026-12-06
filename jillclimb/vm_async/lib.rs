//! Async function activation, intrinsic promise resolution and resumption.
#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use activation_site::{Site, site};
use bytecode::{Register, Target};
use call::{Arguments, CallStep};
use cursor::{AsyncBody, Cursor};
use frames::Stack;
use heap::{AsyncGenerator, Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use jobs::{JobHost, Jobs, Reactions, Resumption, Settlement};
use policy::Fault;
use programs::{ProgramHost, Programs};
use suspension::{SuspensionHost, Suspensions};
use value::{ObjectId, Value};
use vm_call::{Activation, AfterAsync, Async, Flow, Resume};
use vm_flow::write;

pub struct Functions<'a, H>
where
    H: HeapHost + JobHost + ProgramHost + SuspensionHost<Activation>,
{
    pub host: &'a H,
    pub heap: &'a mut Heap<H>,
    pub jobs: &'a mut Jobs<H>,
    pub programs: &'a Programs<H>,
    pub suspensions: &'a mut Suspensions<H, Activation>,
}

impl<H> Functions<'_, H>
where
    H: HeapHost + JobHost + ProgramHost + SuspensionHost<Activation>,
{
    pub async fn run(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        action: Async,
    ) -> Result<Flow, Fault<H::Error>> {
        match action {
            Async::Generator(step) => {
                let mut generators = vm_async_generator::Generators {
                    host: self.host,
                    heap: self.heap,
                    jobs: self.jobs,
                    programs: self.programs,
                    suspensions: self.suspensions,
                };
                pin!(generators.run(stack, step)).await
            }
            Async::Start => pin!(self.start(stack)).await,
            Async::Value(value) => {
                let step = CallStep::Call {
                    callee: self.heap.intrinsic(Intrinsic::PromiseResolve)?,
                    receiver: Value::Object(self.heap.intrinsic(Intrinsic::Promise)?),
                    args: Arguments::One(value),
                    resume: Resume::Async(AfterAsync::Await),
                };
                pin!(vm_call::suspend(
                    self.host,
                    stack,
                    self.heap.realm(),
                    None,
                    step
                ))
                .await
            }
            Async::Park(source) => pin!(self.park(stack, source)).await,
            Async::Resume(handler, sent) => pin!(self.resume(stack, handler, sent)).await,
            Async::Finish(result) => {
                let Activation::Guest(cursor) = stack.pop()? else {
                    return Err(Fault::InvalidState);
                };
                let body = cursor.async_body.ok_or(Fault::InvalidState)?;
                let step = AfterAsync::Return(body.promise).settle(body.callbacks, result);
                pin!(vm_call::suspend(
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
    ) -> Result<Flow, Fault<H::Error>> {
        let cap = pin!(promise_objects::Capability::intrinsic(
            self.host,
            stack.budget(),
            self.heap
        ))
        .await?;
        let view = stack.top()?;
        let Activation::Guest(cursor) = view.context else {
            return Err(Fault::InvalidState);
        };
        if cursor.async_body.is_some() || cursor.generator.is_some() || cursor.construct.is_some() {
            return Err(Fault::InvalidState);
        }
        view.budget.check(self.host)?;
        cursor.async_body = Some(AsyncBody {
            promise: Some(cap.promise),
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
        let mut functions = promise_objects::Functions::new(host, view.budget, &mut batch)?;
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
        let reactions = Reactions {
            fulfilled: Some(owner),
            rejected: Some(reject),
            capability: None,
        };
        promise_objects::attach(host, view.budget, batch, self.jobs, source, reactions)?;
        pin!(self.suspensions.suspend(host, stack, owner)).await?;
        Ok(Flow::Complete(dst, Ok(result)))
    }

    async fn resume(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        handler: ObjectId,
        sent: Value,
    ) -> Result<Flow, Fault<H::Error>> {
        let ObjectKind::Await { peer, rejected, .. } = self.heap.kind(handler)? else {
            return Err(Fault::InvalidState);
        };
        let (owner, reject) = if rejected {
            (peer, handler)
        } else {
            (handler, peer)
        };
        let ObjectKind::Await {
            source,
            peer: other,
            rejected: false,
            linked: true,
            output,
        } = self.heap.kind(owner)?
        else {
            return Err(Fault::InvalidState);
        };
        if reject != other
            || self.heap.kind(reject)?
                != (ObjectKind::Await {
                    source,
                    peer: owner,
                    rejected: true,
                    linked: true,
                    output: None,
                })
        {
            return Err(Fault::InvalidState);
        }
        let ObjectKind::Promise(promise) = self.heap.kind(source)? else {
            return Err(Fault::InvalidState);
        };
        let matches = match promise.result() {
            Some(Settlement::Fulfilled(value)) => !rejected && sent.same_value(value),
            Some(Settlement::Rejected(value)) => rejected && sent.same_value(value),
            None => false,
        };
        if !matches {
            return Err(Fault::InvalidState);
        }
        pin!(self.suspensions.resume(self.host, stack, owner)).await?;
        let view = stack.top()?;
        if view.context.callbacks() != output {
            return Err(Fault::InvalidState);
        }
        for id in [handler, peer] {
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
        if let Site::Await {
            generator: true,
            dst,
        } = instruction
        {
            Ok((dst, None))
        } else if let Site::Yield {
            asynchronous: true,
            dst,
            returned,
            ..
        } = instruction
            && matches!(request.completion, Resumption::Return(_))
        {
            Ok((dst, Some(returned)))
        } else {
            Err(Fault::InvalidState)
        }
    }
}
