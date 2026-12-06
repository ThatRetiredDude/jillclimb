//! Observable outcome of executing one instruction.
#![no_std]
#![forbid(unsafe_code)]

use bytecode::{Register, Target};
use call::{BuiltinStep, ErrorKind};
use functions::Invocation;
use policy::Fault;
use value::Value;

pub enum Step {
    Next,
    Write(Register, Value),
    Jump(Target),
    Call(Invocation, Input),
    Throw(Value),
    Error(ErrorKind),
    Return(Value),
}

impl Step {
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

/// A checked register window or inputs owned by a native continuation.
#[derive(Clone, Copy, Debug)]
pub enum Input {
    Registers { first: usize, count: usize },
    Native(call::Source),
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
