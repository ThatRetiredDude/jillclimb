//! Observable outcome of executing one instruction.
#![no_std]
#![forbid(unsafe_code)]

use core::convert::Infallible;

use jillclimb_bytecode::{Cursor, Register, Target};
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_functions::Invocation;
use jillclimb_policy::Fault;
use jillclimb_value::{StringId, Value};

pub use jillclimb_vm_call::{Input, Resume, SuperCall};

/// Immediate instruction selection cannot suspend. It uses `Infallible`
/// for the suspension payload to bound the native stack independently of
/// the size of guest callback continuations.
pub enum Step<S = CallStep<Resume>> {
    Next,
    Write(Register, Value),
    SaveReference(Cursor, StringId, Option<u32>),
    Jump(Target),
    Call(Invocation, Input),
    Suspend(Option<Register>, S),
    Throw(Value),
    Error(ErrorKind),
    Return(Value),
}

impl Step {
    /// Save an instruction's destination across an observable guest
    /// callback. A completed operation needs no continuation frame.
    pub const fn operation(dst: Option<Register>, step: CallStep<Resume>) -> Self {
        match step {
            CallStep::Complete(result) => Self::builtin(dst, result),
            CallStep::Call { .. } | CallStep::Forward { .. } => Self::Suspend(dst, step),
        }
    }

    pub const fn builtin(dst: Option<Register>, result: BuiltinStep) -> Self {
        match result {
            BuiltinStep::Return(value) => match dst {
                Some(dst) => Self::Write(dst, value),
                None => Self::Next,
            },
            BuiltinStep::Throw(value) => Self::Throw(value),
            BuiltinStep::Error(kind) => Self::Error(kind),
        }
    }
}

impl From<Step<Infallible>> for Step {
    fn from(step: Step<Infallible>) -> Self {
        match step {
            Step::Next => Self::Next,
            Step::Write(dst, value) => Self::Write(dst, value),
            Step::SaveReference(dst, name, target) => Self::SaveReference(dst, name, target),
            Step::Jump(target) => Self::Jump(target),
            Step::Call(target, args) => Self::Call(target, args),
            Step::Suspend(_, never) => match never {},
            Step::Throw(reason) => Self::Throw(reason),
            Step::Error(kind) => Self::Error(kind),
            Step::Return(value) => Self::Return(value),
        }
    }
}

pub fn read<E>(registers: &[Value], src: Register) -> Result<Value, Fault<E>> {
    let index = usize::try_from(src.0).map_err(|_| Fault::Overflow)?;
    registers.get(index).copied().ok_or(Fault::InvalidState)
}

pub fn write<E>(registers: &mut [Value], dst: Register, value: Value) -> Result<(), Fault<E>> {
    let index = usize::try_from(dst.0).map_err(|_| Fault::Overflow)?;
    *registers.get_mut(index).ok_or(Fault::InvalidState)? = value;
    Ok(())
}
