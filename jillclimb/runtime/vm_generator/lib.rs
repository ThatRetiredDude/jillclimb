//! Generator activation, suspension and synchronous requests on the guest stack.
#![no_std]

use core::pin::pin;

use jillclimb_activation_site::{Site, SuspendedAt, SyncReceiver, SyncResume, YieldSource, site};
use jillclimb_bytecode::Register;
use jillclimb_call::ErrorKind;
use jillclimb_cursor::{Cursor, FrameReturn, GeneratorCaller};
use jillclimb_error_object::Diagnostic;
use jillclimb_frames::{Stack, StackHost};
use jillclimb_functions::Invocation;
use jillclimb_heap::{AsyncGenerator, GeneratorState, GeneratorStep, Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_jobs::Resumption;
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_programs::{ProgramHost, Programs};
use jillclimb_suspension::{SuspensionAccess, Suspensions};
use jillclimb_to_object::get_prototype_from_constructor;
use jillclimb_value::{ObjectId, Value};
use jillclimb_vm_call::{Activation, Async, Flow, Generator, Pull};
use jillclimb_vm_flow::{read, write};

pub struct Generators<'a, H>
where
    H: HeapHost + ProgramHost + SuspensionAccess<Activation>,
{
    pub host: &'a H,
    pub heap: &'a mut Heap<H>,
    pub programs: &'a Programs<H>,
    pub suspensions: &'a mut Suspensions<H, Activation>,
}

impl<H> Generators<'_, H>
where
    H: HeapHost
        + ProgramHost
        + StackHost<Activation, StackError = <H as Host>::Error>
        + SuspensionAccess<Activation>,
{
    /// Only the outer dispatch loop drives guest code. An interruption
    /// during a transfer retires the realm like any other guest mutation.
    pub async fn run(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        action: Generator,
    ) -> Result<Flow, Fault<H::Error>> {
        match action {
            Generator::Park => pin!(self.park(stack)).await,
            Generator::Resume(target, request) => {
                let receiver = match pin!(self.validate(stack.budget(), target)).await {
                    Ok(Validation::Ready(receiver)) => receiver,
                    Ok(Validation::Incompatible) => return Ok(Flow::error(ErrorKind::Type)),
                    Ok(Validation::Rejected(error)) => {
                        return Ok(Flow::Complete(None, Err(Value::Object(error))));
                    }
                    Err(fault) => return Err(fault),
                };
                pin!(self.resume(stack, receiver, request)).await
            }
            Generator::Finish(completion) => {
                let Activation::Guest(cursor) = stack.pop()? else {
                    return Err(Fault::InvalidState);
                };
                if let FrameReturn::AsyncGenerator(owner) = cursor.returns {
                    return Ok(Flow::Async(Async::Generator(Pull::Finish(
                        owner, completion,
                    ))));
                }
                let GeneratorCaller {
                    owner,
                    resumer,
                    destination,
                } = self.executing(cursor)?;
                self.heap.step_generator(
                    self.host,
                    stack.budget(),
                    owner,
                    GeneratorStep::Finish,
                )?;
                // GeneratorStart removes the executing context before
                // creating the completed result. The resuming method may
                // belong to a different realm from its caller and receiver.
                self.heap.enter_realm(resumer)?;
                let result = match completion {
                    Ok(value) => Ok(pin!(jillclimb_iterator_result::result(
                        self.host,
                        stack.budget(),
                        self.heap,
                        value,
                        true
                    ))
                    .await?),
                    Err(reason) => Err(reason),
                };
                Ok(Flow::Complete(destination, result))
            }
        }
    }

    async fn park(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
    ) -> Result<Flow, Fault<H::Error>> {
        let view = stack.top()?;
        let Activation::Guest(mut cursor) = *view.context else {
            return Err(Fault::InvalidState);
        };
        let instruction = site(self.heap, self.programs, cursor, view.registers.len())?;
        let (owner, destination, result) = match instruction {
            Site::Start { asynchronous } => {
                let FrameReturn::Ordinary(destination) = cursor.returns else {
                    return Err(Fault::InvalidState);
                };
                let (root, kind) = if asynchronous {
                    (
                        Intrinsic::AsyncGeneratorPrototype,
                        ObjectKind::AsyncGenerator(AsyncGenerator::SuspendedStart),
                    )
                } else {
                    (
                        Intrinsic::GeneratorPrototype,
                        ObjectKind::Generator(GeneratorState::SuspendedStart),
                    )
                };
                let budget = stack.budget();
                let parent = get_prototype_from_constructor(
                    self.host,
                    budget,
                    self.heap,
                    cursor.callee.ok_or(Fault::InvalidState)?,
                    root,
                )?;
                pin!(self.heap.reserve(self.host, budget, 1, 0)).await?;
                let owner = self
                    .heap
                    .create_object(self.host, budget, kind, Some(parent))?;
                cursor.returns = if asynchronous {
                    FrameReturn::AsyncGenerator(owner)
                } else {
                    FrameReturn::SuspendedGenerator(owner)
                };
                (owner, destination, Value::Object(owner))
            }
            Site::Yield { src, .. } => {
                let GeneratorCaller {
                    owner, destination, ..
                } = self.executing(cursor)?;
                let result = match src {
                    YieldSource::Value(src) => {
                        let value = read(view.registers, src)?;
                        pin!(jillclimb_iterator_result::result(
                            self.host,
                            stack.budget(),
                            self.heap,
                            value,
                            false
                        ))
                        .await?
                    }
                    YieldSource::IteratorResult(src) => {
                        let result = read(view.registers, src)?;
                        if !matches!(result, Value::Object(_)) {
                            return Err(Fault::InvalidState);
                        }
                        self.heap.check_value(result)?;
                        result
                    }
                };
                self.heap
                    .step_generator(self.host, stack.budget(), owner, GeneratorStep::Yield)?;
                cursor.returns = FrameReturn::SuspendedGenerator(owner);
                (owner, destination, result)
            }
            Site::AsyncYield { src, .. } => {
                let FrameReturn::AsyncGenerator(owner) = cursor.returns else {
                    return Err(Fault::InvalidState);
                };
                let value = read(view.registers, src)?;
                return Ok(Flow::Async(Async::Generator(Pull::Yield(owner, value))));
            }
            Site::Await { .. } => return Err(Fault::InvalidState),
        };
        // Keep the PC at the suspension instruction. A later throw must
        // find its handler there. The old caller's register has no meaning
        // after suspension, even when the two callers share the same code.
        *stack.top()?.context = Activation::Guest(cursor);
        pin!(self.suspensions.suspend(self.host, stack, owner)).await?;
        Ok(Flow::Complete(destination, Ok(result)))
    }

    async fn resume(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        target: Receiver,
        request: Resumption,
    ) -> Result<Flow, Fault<H::Error>> {
        let owner = target.owner;
        let mut state = target.state;
        if state == SyncReceiver::Suspended(SuspendedAt::Start)
            && !matches!(request, Resumption::Next(_))
        {
            self.suspensions.close(self.heap.prepare_generator_close(
                self.host,
                stack.budget(),
                owner,
            )?)?;
            state = SyncReceiver::Completed;
        }
        let SyncReceiver::Suspended(at) = state else {
            let value = match request {
                Resumption::Next(_) => Value::Undefined,
                Resumption::Return(value) => value,
                Resumption::Throw(reason) => return Ok(Flow::Complete(None, Err(reason))),
            };
            let result = pin!(jillclimb_iterator_result::result(
                self.host,
                stack.budget(),
                self.heap,
                value,
                true
            ))
            .await?;
            return Ok(Flow::Complete(target.destination, Ok(result)));
        };
        pin!(self.suspensions.resume(self.host, stack, owner)).await?;
        let view = stack.top()?;
        let Activation::Guest(cursor) = view.context else {
            return Err(Fault::InvalidState);
        };
        if !matches!(cursor.returns, FrameReturn::SuspendedGenerator(id) if id == owner) {
            return Err(Fault::InvalidState);
        }
        let here = site(self.heap, self.programs, *cursor, view.registers.len())?;
        let Some(continuation) = here.sync_resume(at) else {
            return Err(Fault::InvalidState);
        };
        let step = match at {
            SuspendedAt::Start => GeneratorStep::Start,
            SuspendedAt::Yield => GeneratorStep::Resume,
        };
        self.heap
            .step_generator(self.host, view.budget, owner, step)?;
        cursor.returns = FrameReturn::Generator(GeneratorCaller {
            owner,
            destination: target.destination,
            resumer: self.heap.realm(),
        });
        // The remaining register and PC operations cannot call the host.
        let delivery = match continuation {
            SyncResume::Start => cursor.advance(),
            SyncResume::Yield { dst, returned } => {
                let sent = match request {
                    Resumption::Next(value) | Resumption::Return(value) => value,
                    Resumption::Throw(reason) => return Ok(Flow::Complete(None, Err(reason))),
                };
                match write(view.registers, dst, sent) {
                    Err(fault) => Err(fault),
                    Ok(()) if matches!(request, Resumption::Return(_)) => {
                        cursor.pc = returned;
                        Ok(())
                    }
                    Ok(()) => cursor.advance(),
                }
            }
        };
        match delivery {
            Ok(()) => Ok(Flow::Run),
            Err(fault) => Err(fault.widen()),
        }
    }

    fn executing(&self, cursor: Cursor) -> Result<GeneratorCaller, Fault<H::Error>> {
        let FrameReturn::Generator(caller) = cursor.returns else {
            return Err(Fault::InvalidState);
        };
        if self.heap.kind(caller.owner)? != ObjectKind::Generator(GeneratorState::Executing) {
            return Err(Fault::InvalidState);
        }
        Ok(caller)
    }

    /// `GeneratorValidate` checks the internal brand before execution state.
    /// Only rejection can suspend. No guest properties enter the diagnostic.
    async fn validate(
        &mut self,
        budget: &mut Budget,
        target: Invocation,
    ) -> Result<Validation, Fault<H::Error>> {
        let Value::Object(owner) = target.receiver else {
            return Ok(Validation::Incompatible);
        };
        let kind = self.heap.kind(owner)?;
        if target.new_target.is_some() {
            return Ok(Validation::Incompatible);
        }
        let message = if matches!(
            kind,
            ObjectKind::IteratorHelper(_) | ObjectKind::JointIterator(_)
        ) {
            "generator method cannot resume an iterator helper"
        } else if let ObjectKind::Generator(state) = kind {
            if let Some(state) = SyncReceiver::from_state(state) {
                return Ok(Validation::Ready(Receiver {
                    owner,
                    state,
                    destination: target.destination,
                }));
            }
            "cannot resume a running generator"
        } else {
            return Ok(Validation::Incompatible);
        };
        let error = pin!(Diagnostic::Type(message).create(self.host, budget, self.heap)).await?;
        Ok(Validation::Rejected(error))
    }
}

struct Receiver {
    owner: ObjectId,
    state: SyncReceiver,
    destination: Option<Register>,
}

enum Validation {
    Ready(Receiver),
    Incompatible,
    Rejected(ObjectId),
}
