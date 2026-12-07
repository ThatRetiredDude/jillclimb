//! Stage forwarded arguments on the metered frame stack. Guest calls and
//! exceptions always go back through the VM's dispatch loop.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_array_length::Step;
use jillclimb_bytecode::FunctionId;
use jillclimb_call::{BuiltinStep, CallStep, Source};
use jillclimb_frames::{FrameHost, Stack};
use jillclimb_function_builtin::BoundCall;
use jillclimb_functions::Invocation;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_value::{ObjectId, Value};

/// A guest getter or numeric conversion can suspend list collection.
#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Length(ObjectId, jillclimb_array_length::Resume),
    Element(jillclimb_forward::Resume),
    Forwarded,
}

/// Determine `[[Construct]]` without looking up observable properties.
pub fn is_constructor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    programs: &Programs<H>,
    id: ObjectId,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost + ProgramHost,
{
    is_constructor_with(heap, programs, id, || {
        budget.charge(host, Resource::Fuel, 1)
    })
}

/// Snapshot validation charges the same traversal to its own work limit.
pub fn is_constructor_with<H, E>(
    heap: &Heap<H>,
    programs: &Programs<H>,
    mut id: ObjectId,
    mut charge: impl FnMut() -> Result<(), E>,
) -> Result<bool, E>
where
    H: HeapHost + ProgramHost,
    E: From<Fault<H::Error>>,
{
    loop {
        charge()?;
        let kind = heap.kind(id)?;
        if let ObjectKind::BoundFunction { target, .. } = kind {
            if target.index() >= id.index() {
                return Err(Fault::InvalidState.into());
            }
            id = target;
        } else if let ObjectKind::Proxy { kind, .. } = kind {
            return Ok(kind == jillclimb_heap::ProxyKind::Constructor);
        } else if let ObjectKind::Function {
            program, function, ..
        } = kind
        {
            let meta = programs.function(CodeId(program), FunctionId(function))?;
            return Ok(meta.kind.is_constructor());
        } else {
            return Ok(matches!(kind, ObjectKind::Builtin(builtin) if builtin.is_constructor()));
        }
    }
}

/// Resolve the complete bound target chain into one guest argument window.
pub async fn bound<H, C>(
    host: &H,
    heap: &Heap<H>,
    stack: &mut Stack<'_, H, C>,
    target: Invocation,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + FrameHost<C>,
    C: Copy,
{
    let view = stack.top()?;
    let plan = BoundCall::new(
        host,
        view.budget,
        heap,
        target.callee,
        target.new_target,
        view.arguments.len(),
    )?;
    pin!(stack.prepare(host, plan.count)).await?;
    let view = stack.top()?;
    plan.fill(host, view.budget, heap, view.registers, view.arguments)?;
    Ok(CallStep::Forward {
        callee: plan.callee,
        receiver: plan.receiver,
        new_target: plan.new_target,
        args: Source::Registers {
            first: 0,
            count: plan.count,
        },
        resume: Resume::Forwarded,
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
    H: HeapHost + FrameHost<C>,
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
    target: Invocation,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + FrameHost<C>,
    C: Copy,
{
    match resume {
        Resume::Length(object, next) => {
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
        Resume::Element(next) => {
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
            Ok(collected(target, step, view.registers.len()))
        }
        Resume::Forwarded => Ok(CallStep::Complete(match result {
            Ok(value) => BuiltinStep::Return(value),
            Err(reason) => BuiltinStep::Throw(reason),
        })),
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
    H: HeapHost + FrameHost<C>,
    C: Copy,
{
    match step {
        Step::Invoke(step) => Ok(step.map_resume(|next| Resume::Length(object, next))),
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
            Ok(collected(target, step, view.registers.len()))
        }
    }
}

fn collected(
    target: Invocation,
    step: CallStep<jillclimb_forward::Resume>,
    count: usize,
) -> CallStep<Resume> {
    if let CallStep::Complete(BuiltinStep::Return(_)) = step {
        staged(target, count)
    } else {
        step.map_resume(Resume::Element)
    }
}

/// Forward an argument list staged in the current native frame.
pub const fn staged(target: Invocation, count: usize) -> CallStep<Resume> {
    CallStep::Forward {
        callee: target.callee,
        receiver: target.receiver,
        new_target: target.new_target,
        args: Source::Registers { first: 0, count },
        resume: Resume::Forwarded,
    }
}
