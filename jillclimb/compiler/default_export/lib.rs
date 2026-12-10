//! The linked binding and bytecode tail of a default-export synthetic module.
#![no_std]

use core::convert::Infallible;

use jillclimb_patches::RecordWrites;
use jillclimb_policy::{Budget, Cancellation, Fault, Resource, Stop};
use jillclimb_records::{
    Constant, ConstantId, Declaration, Instruction, ModuleEntry, Register, Text,
};

/// Link a mutable cell, initially undefined. Publish its value only
/// after the module has constructed it in the evaluating realm.
pub struct DefaultExport {
    local: ConstantId,
}

impl DefaultExport {
    pub const UNITS: u32 = 8;
    pub const CONSTANTS: u32 = 3;
    pub const INSTRUCTIONS: u32 = 3;
    pub const ENTRIES: u32 = 2;

    pub fn declare(
        signal: &impl Cancellation,
        budget: &mut Budget,
        builder: &mut impl RecordWrites,
    ) -> Result<Self, Fault<Infallible>> {
        for unit in "$default".encode_utf16() {
            budget
                .spend(signal, Resource::CompileWork, 1)
                .map_err(Stop::fault)?;
            builder.write_unit(unit)?;
        }
        // Charge the three constants, two entries and three tail instructions.
        budget
            .spend(signal, Resource::CompileWork, 8)
            .map_err(Stop::fault)?;
        let local = builder.write_constant(Constant::String(Text { start: 0, len: 1 }))?;
        let exported = builder.write_constant(Constant::String(Text { start: 1, len: 7 }))?;
        builder.write_module_entry(ModuleEntry::Binding {
            name: local,
            kind: Declaration::Var,
        })?;
        builder.write_module_entry(ModuleEntry::Export { local, exported })?;
        Ok(Self { local })
    }

    pub fn finish(
        self,
        builder: &mut impl RecordWrites,
        value: Register,
    ) -> Result<(), Fault<Infallible>> {
        let done = builder.write_constant(Constant::Undefined)?;
        builder.write_instruction(Instruction::StoreName {
            name: self.local,
            src: value,
            strict: true,
        })?;
        builder.write_instruction(Instruction::LoadConstant {
            dst: value,
            constant: done,
        })?;
        builder.write_instruction(Instruction::Return { src: value })?;
        Ok(())
    }
}

/// Fill the exact identity reservation. Never read spare provider bytes.
pub fn identity<'b>(
    chars: impl Iterator<Item = char>,
    signal: &impl Cancellation,
    budget: &mut Budget,
    length: usize,
    buffer: &'b mut [u8],
) -> Result<&'b str, Fault<Infallible>> {
    if buffer.len() != length {
        return Err(Fault::Capacity);
    }
    let mut rest = &mut *buffer;
    for ch in chars {
        budget
            .spend(signal, Resource::CompileWork, 1)
            .map_err(Stop::fault)?;
        let (next, tail) = rest
            .split_at_mut_checked(ch.len_utf8())
            .ok_or(Fault::Capacity)?;
        ch.encode_utf8(next);
        rest = tail;
    }
    if !rest.is_empty() {
        return Err(Fault::Capacity);
    }
    str::from_utf8(buffer).map_err(|_| Fault::Capacity)
}
