//! Structural bytecode failures. Diagnostics never include program data.
#![no_std]

use core::error::Error;
use core::fmt;

/// A rejected image cannot become executable, even under a permissive policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BytecodeError {
    Layout,
    Incomplete,
    ForeignPatch,
    StalePatch,
    Encoding,
    Constant,
    Function,
    Operand,
    ControlFlow,
    LegacyClassScope,
    Module,
    Pattern,
    WorkMismatch,
}

impl fmt::Display for BytecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Layout => "invalid bytecode layout",
            Self::Incomplete => "incomplete bytecode image",
            Self::ForeignPatch => "foreign bytecode patch",
            Self::StalePatch => "stale bytecode patch",
            Self::Encoding => "malformed bytecode encoding",
            Self::Constant => "invalid bytecode constant",
            Self::Function => "invalid bytecode function",
            Self::Operand => "invalid bytecode operand",
            Self::LegacyClassScope => "recompile the legacy generator with private class names",
            Self::ControlFlow => "invalid bytecode control flow",
            Self::Module => "invalid bytecode module declaration",
            Self::Pattern => "invalid bytecode regular expression",
            Self::WorkMismatch => "incorrect bytecode verification cost",
        })
    }
}

impl Error for BytecodeError {}
