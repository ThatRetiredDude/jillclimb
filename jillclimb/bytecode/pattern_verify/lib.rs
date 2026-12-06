//! Verify literal operands in compact bytecode without copying their UTF-16.
#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use errors::BytecodeError;
use policy::{Budget, Fault, Host, Resource};
use records::{Constant, ConstantId, Encoding, INSTRUCTION_BYTES, Instruction};
use regexp::{Error, capacity, parse_encoded};
use regexp_host::{PatternHost, PatternSlot};
use sections::Image;

/// The structural pass found at least one literal. Reserve once even if
/// several functions or unreachable instructions share the same operands.
pub async fn check<H>(
    host: &H,
    budget: &mut Budget,
    image: &Image,
    bytes: &[u8],
    maximum: u32,
) -> Result<(), Fault<H::Error>>
where
    H: PatternHost,
{
    let units = usize::try_from(maximum).map_err(|_| Fault::Overflow)?;
    let count = capacity(units).ok_or(Fault::Overflow)?;
    let code = bytes.get(image.instructions()).ok_or(Fault::Capacity)?;
    let (code, []) = code.as_chunks::<INSTRUCTION_BYTES>() else {
        return Err(Fault::Bytecode(BytecodeError::Encoding));
    };
    budget.charge(host, Resource::VerifyWork, code.len())?;
    budget.charge(host, Resource::VerifyWork, count)?;
    let (mut storage, mut scratch) =
        pin!(budget.storage(host, count, || host.regexp_pattern(count))).await?;
    let slots = storage.as_mut();
    let result = if slots.len() == count {
        literals(host, &mut scratch, image, bytes, code, slots)
    } else {
        Err(Fault::Capacity)
    };
    drop(storage);
    scratch.check(host)?;
    result
}

fn literals<H>(
    host: &H,
    budget: &mut Budget,
    image: &Image,
    bytes: &[u8],
    code: &[[u8; INSTRUCTION_BYTES]],
    slots: &mut [PatternSlot],
) -> Result<(), Fault<H::Error>>
where
    H: Host,
{
    for raw in code {
        budget.check(host)?;
        let instruction =
            Instruction::decode(raw).ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
        let Instruction::RegExp { pattern, flags, .. } = instruction else {
            continue;
        };
        let mut read = |id: ConstantId| {
            let range = image
                .constant(id)
                .ok_or(Fault::Bytecode(BytecodeError::Operand))?;
            let raw = bytes.get(range).ok_or(Fault::Capacity)?;
            let Some(Constant::String(text)) = Constant::decode(raw) else {
                return Err(Fault::Bytecode(BytecodeError::Operand));
            };
            // Overlapping pool ranges pay for every use.
            let units = usize::try_from(text.len).map_err(|_| Fault::Overflow)?;
            budget.charge(host, Resource::VerifyWork, units)?;
            bytes
                .get(
                    image
                        .text(text)
                        .ok_or(Fault::Bytecode(BytecodeError::Operand))?,
                )
                .ok_or(Fault::Capacity)
        };
        let pattern = read(pattern)?;
        let flags = read(flags)?;
        let result = parse_encoded(pattern, flags, slots, || {
            budget.charge(host, Resource::VerifyWork, 1)
        });
        if let Err(error) = result {
            return Err(match error {
                Error::Syntax => Fault::Bytecode(BytecodeError::Pattern),
                Error::InvalidState => Fault::InvalidState,
                Error::Work(fault) => fault,
                Error::Capacity => Fault::Capacity,
                Error::Overflow => Fault::Overflow,
                Error::Unsupported => Fault::Unsupported,
            });
        }
    }
    Ok(())
}
