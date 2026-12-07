//! Verify literal operands in compact bytecode without copying their UTF-16.
#![no_std]

use core::convert::Infallible;
use core::pin::pin;

use jillclimb_errors::BytecodeError;
use jillclimb_policy::{Budget, Fault, Host, Resource, Stop};
use jillclimb_records::{Constant, ConstantId, Encoding, INSTRUCTION_BYTES, Instruction};
use jillclimb_regexp::{Error, parse_encoded};
use jillclimb_regexp_host::{PatternExtent, PatternHost, PatternSlot};
use jillclimb_sections::Image;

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
    let Ok(units) = usize::try_from(maximum) else {
        return Err(Fault::Overflow);
    };
    let extent = match PatternExtent::for_units(units) {
        Ok(extent) => extent,
        Err(error) => return Err(error.widen()),
    };
    let count = extent.slots();
    let Some(code) = bytes.get(image.instructions()) else {
        return Err(Fault::Capacity);
    };
    let (code, []) = code.as_chunks::<INSTRUCTION_BYTES>() else {
        return Err(Fault::Bytecode(BytecodeError::Encoding));
    };
    for work in [code.len(), count] {
        if let Err(stop) = budget.spend(host, Resource::VerifyWork, work) {
            return Err(stop.fault());
        }
    }
    let (mut storage, mut scratch) =
        pin!(budget.storage(host, count, move || host.regexp_pattern(count))).await?;
    let result = match extent.view(storage.as_mut()) {
        Ok(slots) => literals(host, &mut scratch, image, bytes, code, slots),
        Err(error) => Err(error),
    };
    drop(storage);
    if let Err(stop) = scratch.poll(host) {
        return Err(stop.fault());
    }
    result.map_err(Fault::widen)
}

fn literals<H>(
    host: &H,
    budget: &mut Budget,
    image: &Image,
    bytes: &[u8],
    code: &[[u8; INSTRUCTION_BYTES]],
    slots: &mut [PatternSlot],
) -> Result<(), Fault<Infallible>>
where
    H: Host,
{
    for raw in code {
        budget.poll(host).map_err(Stop::fault)?;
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
            budget
                .spend(host, Resource::VerifyWork, units)
                .map_err(Stop::fault)?;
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
            budget.spend(host, Resource::VerifyWork, 1)
        });
        if let Err(error) = result {
            return Err(match error {
                Error::Syntax | Error::InvalidBackreference => {
                    Fault::Bytecode(BytecodeError::Pattern)
                }
                Error::InvalidState => Fault::InvalidState,
                Error::Work(stop) => stop.fault(),
                Error::Capacity => Fault::Capacity,
                Error::Overflow => Fault::Overflow,
                Error::Unsupported => Fault::Unsupported,
            });
        }
    }
    Ok(())
}
