//! Generator activation, suspension and synchronous requests on the guest stack.
#![no_std]

use core::pin::pin;

use jillclimb_activation_site::{Site, SyncResume, YieldSource, site};
use jillclimb_bytecode::Register;
use jillclimb_call::ErrorKind;
use jillclimb_cursor::Cursor;
use jillclimb_error_object::Diagnostic;
use jillclimb_frames::{Stack, StackHost};
use jillclimb_functions::Invocation;
use jillclimb_heap::{AsyncGenerator, GeneratorState, Heap, HeapHost, ObjectKind};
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
                    Ok(Validation::Incompatible) => return Ok(Flow::Error(ErrorKind::Type)),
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
                let owner = cursor.generator.ok_or(Fault::InvalidState)?;
                let kind = self.heap.kind(owner)?;
                if matches!(
                    kind,
                    ObjectKind::AsyncGenerator(AsyncGenerator::Executing(_))
                ) {
                    return Ok(Flow::Async(Async::Generator(Pull::Finish(
                        owner, completion,
                    ))));
                }
                if kind != ObjectKind::Generator(GeneratorState::Executing) {
                    return Err(Fault::InvalidState);
                }
                self.heap
                    .transition(self.host, stack.budget(), owner, |_| {
                        Ok(ObjectKind::Generator(GeneratorState::Completed))
                    })?;
                // GeneratorStart removes the executing context before
                // creating the completed result. The resuming method may
                // belong to a different realm from its caller and receiver.
                self.heap
                    .enter_realm(cursor.resumer.ok_or(Fault::InvalidState)?)?;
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
                Ok(Flow::Complete(cursor.destination, result))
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
        let (owner, result) = match instruction {
            Site::Start { asynchronous } => {
                if cursor.generator.is_some() || cursor.async_body.is_some() {
                    return Err(Fault::InvalidState);
                }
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
                cursor.generator = Some(owner);
                (owner, Value::Object(owner))
            }
            Site::Yield {
                asynchronous: false,
                src,
                ..
            } => {
                let owner = self.executing(cursor)?;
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
                    .transition(self.host, stack.budget(), owner, |_| {
                        Ok(ObjectKind::Generator(GeneratorState::SuspendedYield))
                    })?;
                (owner, result)
            }
            Site::Yield {
                asynchronous: true,
                src: YieldSource::Value(src),
                ..
            } => {
                let owner = cursor.generator.ok_or(Fault::InvalidState)?;
                let value = read(view.registers, src)?;
                return Ok(Flow::Async(Async::Generator(Pull::Yield(owner, value))));
            }
            Site::Yield {
                asynchronous: true,
                src: YieldSource::IteratorResult(_),
                ..
            }
            | Site::Await { .. } => return Err(Fault::InvalidState),
        };
        // Keep the PC at the suspension instruction. A later throw must
        // find its handler there. The old caller's register has no meaning
        // after suspension, even when the two callers share the same code.
        let destination = cursor.destination.take();
        cursor.resumer = None;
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
        if state == GeneratorState::SuspendedStart && !matches!(request, Resumption::Next(_)) {
            self.heap
                .transition(self.host, stack.budget(), owner, |budget| {
                    self.suspensions
                        .discard(self.host, budget, owner)
                        .map_err(Fault::widen)?;
                    Ok(ObjectKind::Generator(GeneratorState::Completed))
                })?;
            state = GeneratorState::Completed;
        }
        if state == GeneratorState::Completed {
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
        }
        pin!(self.suspensions.resume(self.host, stack, owner)).await?;
        let view = stack.top()?;
        let Activation::Guest(cursor) = view.context else {
            return Err(Fault::InvalidState);
        };
        if cursor.generator != Some(owner)
            || cursor.destination.is_some()
            || cursor.resumer.is_some()
        {
            return Err(Fault::InvalidState);
        }
        let here = site(self.heap, self.programs, *cursor, view.registers.len())?;
        let Some(continuation) = here.sync_resume(state) else {
            return Err(Fault::InvalidState);
        };
        cursor.destination = target.destination;
        cursor.resumer = Some(self.heap.realm());
        self.heap.transition(self.host, view.budget, owner, |_| {
            Ok(ObjectKind::Generator(GeneratorState::Executing))
        })?;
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

    fn executing(&self, cursor: Cursor) -> Result<ObjectId, Fault<H::Error>> {
        let owner = cursor.generator.ok_or(Fault::InvalidState)?;
        if cursor.resumer.is_none()
            || self.heap.kind(owner)? != ObjectKind::Generator(GeneratorState::Executing)
        {
            return Err(Fault::InvalidState);
        }
        Ok(owner)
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
            "Generator brand 'Iterator Helper' does not match generator brand '<empty>'"
        } else if let ObjectKind::Generator(state) = kind {
            match state {
                GeneratorState::Executing => "Generator is already executing",
                GeneratorState::SuspendedStart
                | GeneratorState::SuspendedYield
                | GeneratorState::Completed => {
                    return Ok(Validation::Ready(Receiver {
                        owner,
                        state,
                        destination: target.destination,
                    }));
                }
            }
        } else {
            return Ok(Validation::Incompatible);
        };
        let error = pin!(Diagnostic::Type(message).create(self.host, budget, self.heap)).await?;
        Ok(Validation::Rejected(error))
    }
}

struct Receiver {
    owner: ObjectId,
    state: GeneratorState,
    destination: Option<Register>,
}

enum Validation {
    Ready(Receiver),
    Incompatible,
    Rejected(ObjectId),
}
