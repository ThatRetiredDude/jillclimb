//! Stage forwarded arguments on the metered frame stack. Guest calls and
//! exceptions always go back through the VM's dispatch loop.
#![no_std]

use core::pin::pin;

use jillclimb_array_length::Step;
use jillclimb_call::{BuiltinStep, CallStep, Source};
use jillclimb_frames::{Stack, StackHost};
use jillclimb_function_builtin::BoundCall;
use jillclimb_functions::Invocation;
use jillclimb_heap::{ArgumentList, Heap, HeapHost, PendingGetter};
use jillclimb_policy::{Fault, Host};
use jillclimb_value::{ObjectId, Value};

/// An argument getter must return to the same target and list. Neither
/// can be supplied again once an observable lookup has run.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

impl Resume {
    /// A completed argument window has only the guest's result left to pass on.
    pub fn forwarded<H>(heap: &mut Heap<H>) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(Self(Next::Forwarded(heap.suspend_getter(())?)))
    }

    pub const fn forwards(&self) -> bool {
        matches!(self.0, Next::Forwarded(_))
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Length(Invocation, ObjectId, jillclimb_array_length::Resume),
    Element(Invocation, jillclimb_forward::Resume),
    Forwarded(PendingGetter<()>),
}

/// Resolve the complete bound target chain into one guest argument window.
pub async fn bound<H, C>(
    host: &H,
    heap: &mut Heap<H>,
    stack: &mut Stack<'_, H, C>,
    target: Invocation,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + StackHost<C, StackError = <H as Host>::Error>,
    C: Copy,
{
    let view = stack.top()?;
    heap.check_payer(view.budget)?;
    let plan = BoundCall::new(
        host,
        view.budget,
        heap,
        target.callee,
        target.new_target,
        view.arguments.values().len(),
    )?;
    pin!(stack.prepare(host, plan.count())).await?;
    let view = stack.top()?;
    plan.fill(view.budget, view.registers, view.arguments.values())?;
    Ok(CallStep::Forward {
        callee: plan.callee(),
        receiver: plan.receiver(),
        new_target: plan.new_target(),
        args: Source::Registers {
            first: 0,
            count: plan.count(),
        },
        resume: Resume::forwarded(heap)?,
    })
}

/// Start `CreateListFromArrayLike` after the VM has checked both targets.
pub async fn begin<H, C>(
    host: &H,
    heap: &mut Heap<H>,
    stack: &mut Stack<'_, H, C>,
    target: Invocation,
    object: ObjectId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + StackHost<C, StackError = <H as Host>::Error>,
    C: Copy,
{
    let step = pin!(jillclimb_array_length::begin(
        host,
        stack.budget(),
        heap,
        object
    ))
    .await?;
    pin!(length(host, heap, stack, target, object, step)).await
}

pub async fn resume<H, C>(
    host: &H,
    heap: &mut Heap<H>,
    stack: &mut Stack<'_, H, C>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + StackHost<C, StackError = <H as Host>::Error>,
    C: Copy,
{
    match resume.0 {
        Next::Length(target, object, next) => {
            let step = pin!(jillclimb_array_length::resume(
                host,
                stack.budget(),
                heap,
                next,
                result
            ))
            .await?;
            pin!(length(host, heap, stack, target, object, step)).await
        }
        Next::Element(target, next) => {
            let view = stack.top()?;
            let step = pin!(jillclimb_forward::resume(
                host,
                view.budget,
                heap,
                view.registers,
                next,
                result
            ))
            .await?;
            collected(heap, target, step, view.registers)
        }
        Next::Forwarded(owner) => {
            owner.enter(heap)?;
            heap.check_payer(stack.budget())?;
            Ok(CallStep::Complete(match result {
                Ok(value) => {
                    heap.check_value(value)?;
                    BuiltinStep::Return(value)
                }
                Err(reason) => {
                    heap.check_value(reason)?;
                    BuiltinStep::Throw(reason)
                }
            }))
        }
    }
}

async fn length<H, C>(
    host: &H,
    heap: &mut Heap<H>,
    stack: &mut Stack<'_, H, C>,
    target: Invocation,
    object: ObjectId,
    step: Step,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + StackHost<C, StackError = <H as Host>::Error>,
    C: Copy,
{
    match step {
        Step::Invoke(step) => {
            Ok(step.map_resume(|next| Resume(Next::Length(target, object, next))))
        }
        Step::Length(n) => {
            pin!(stack.prepare(host, n.get())).await?;
            let view = stack.top()?;
            let step = pin!(jillclimb_forward::fill(
                host,
                view.budget,
                heap,
                object,
                view.registers
            ))
            .await?;
            collected(heap, target, step, view.registers)
        }
    }
}

/// Only a checked copy into the current frame supplies the forwarded range.
pub fn list<H, C>(
    host: &H,
    heap: &mut Heap<H>,
    stack: &mut Stack<'_, H, C>,
    target: Invocation,
    list: ArgumentList,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + StackHost<C, StackError = <H as Host>::Error>,
    C: Copy,
{
    let view = stack.top()?;
    heap.check_payer(view.budget)?;
    heap.copy_arguments(host, view.budget, list, view.registers)?;
    staged(heap, target, view.registers)
}

fn collected<H>(
    heap: &mut Heap<H>,
    target: Invocation,
    step: CallStep<jillclimb_forward::Resume>,
    registers: &[Value],
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let CallStep::Complete(BuiltinStep::Return(_)) = step {
        staged(heap, target, registers)
    } else {
        Ok(step.map_resume(|next| Resume(Next::Element(target, next))))
    }
}

fn staged<H>(
    heap: &mut Heap<H>,
    target: Invocation,
    registers: &[Value],
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    Ok(CallStep::Forward {
        callee: target.callee,
        receiver: target.receiver,
        new_target: target.new_target,
        args: Source::Registers {
            first: 0,
            count: registers.len(),
        },
        resume: Resume::forwarded(heap)?,
    })
}
