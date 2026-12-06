//! Async function activation, intrinsic promise resolution and resumption.
#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use bytecode::{Instruction, Register};
use call::{Arguments, CallStep};
use cursor::{AsyncBody, Cursor};
use frames::Stack;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use jobs::{JobHost, Jobs, Reactions};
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
            Async::Start => pin!(self.start(stack)).await,
            Async::Value(value) => {
                let step = CallStep::Call {
                    callee: self.heap.intrinsic(Intrinsic::PromiseResolve)?,
                    receiver: Value::Object(self.heap.intrinsic(Intrinsic::Promise)?),
                    args: Arguments::One(value),
                    resume: Resume::Async(AfterAsync::Await),
                };
                pin!(vm_call::suspend(self.host, stack, None, step)).await
            }
            Async::Park(source) => pin!(self.park(stack, source)).await,
            Async::Resume(handler, sent) => pin!(self.resume(stack, handler, sent)).await,
            Async::Finish(result) => {
                let Activation::Guest(cursor) = stack.pop()? else {
                    return Err(Fault::InvalidState);
                };
                let body = cursor.async_body.ok_or(Fault::InvalidState)?;
                let (callee, argument) = match result {
                    Ok(value) => (body.callbacks.resolve, value),
                    Err(reason) => (body.callbacks.reject, reason),
                };
                let step = CallStep::Call {
                    callee,
                    receiver: Value::Undefined,
                    args: Arguments::One(argument),
                    resume: Resume::Async(AfterAsync::Return(body.promise)),
                };
                pin!(vm_call::suspend(self.host, stack, cursor.destination, step)).await
            }
        }
    }

    // The capability exists before the first parameter initializer.
    // Uncaught parameter errors reject this same promise.
    async fn start(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
    ) -> Result<Flow, Fault<H::Error>> {
        pin!(self.heap.reserve(self.host, stack.budget(), 10, 10)).await?;
        let view = stack.top()?;
        let Activation::Guest(cursor) = view.context else {
            return Err(Fault::InvalidState);
        };
        if cursor.async_body.is_some() || cursor.generator.is_some() || cursor.construct.is_some() {
            return Err(Fault::InvalidState);
        }
        let mut batch = self.heap.batch();
        let cap = promise_objects::new_capability(self.host, view.budget, &mut batch)?;
        view.budget.check(self.host)?;
        batch.commit();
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
            Activation::Guest(cursor) => {
                let body = cursor.async_body.as_mut().ok_or(Fault::InvalidState)?;
                let value = body.promise.take().map_or(Value::Undefined, Value::Object);
                (cursor.destination.take(), value)
            }
        };
        let mut batch = self.heap.batch();
        let mut functions = promise_objects::Functions::new(host, view.budget, &mut batch)?;
        // Link the two slots inside the batch before either can run.
        let owner = functions.reaction(ObjectKind::Await {
            peer: source,
            rejected: false,
        })?;
        let reject = functions.reaction(ObjectKind::Await {
            peer: owner,
            rejected: true,
        })?;
        batch.set_kind(
            owner,
            ObjectKind::Await {
                peer: reject,
                rejected: false,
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
        let ObjectKind::Await { peer, rejected } = self.heap.kind(handler)? else {
            return Err(Fault::InvalidState);
        };
        if self.heap.kind(peer)?
            != (ObjectKind::Await {
                peer: handler,
                rejected: !rejected,
            })
        {
            return Err(Fault::InvalidState);
        }
        let owner = if rejected { peer } else { handler };
        pin!(self.suspensions.resume(self.host, stack, owner)).await?;
        let view = stack.top()?;
        for id in [handler, peer] {
            self.heap
                .transition(self.host, view.budget, id, |_| Ok(ObjectKind::Ordinary))?;
        }
        let Activation::Guest(cursor) = view.context else {
            let result = if rejected { Err(sent) } else { Ok(sent) };
            return Ok(Flow::Complete(None, result));
        };
        let body = cursor.async_body.ok_or(Fault::InvalidState)?;
        if body.promise.is_some() || cursor.destination.is_some() {
            return Err(Fault::InvalidState);
        }
        let dst = self.destination(cursor)?;
        if rejected {
            // An injected rejection unwinds at the pending await.
            return Ok(Flow::Complete(None, Err(sent)));
        }
        write(view.registers, dst, sent)?;
        cursor.advance()?;
        Ok(Flow::Run)
    }

    fn destination(&self, cursor: &Cursor) -> Result<Register, Fault<H::Error>> {
        let code = cursor.code.ok_or(Fault::InvalidState)?;
        let program = self.programs.get(code).ok_or(Fault::InvalidState)?;
        if let Some(Instruction::Await { dst, .. }) = program.instruction(cursor.pc) {
            Ok(dst)
        } else {
            Err(Fault::InvalidState)
        }
    }
}
