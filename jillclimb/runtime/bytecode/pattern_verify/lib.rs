//! Verify literal operands in compact bytecode without copying their UTF-16.
#![no_std]

use core::convert::Infallible;
use core::pin::pin;

use jillclimb_errors::BytecodeError;
use jillclimb_policy::{Budget, Cancellation, Fault, Resource, Stop};
use jillclimb_records::{Constant, ConstantId, Encoding, INSTRUCTION_BYTES, Instruction};
use jillclimb_regexp::{Error, verify_encoded};
use jillclimb_regexp_host::{PatternAccess, PatternExtent, PatternSlot};
use jillclimb_sections::Image;

pub use jillclimb_regexp::LegacyWork;

/// Both passes use the exact same immutable image view across reservation.
struct Literals<'a> {
    image: &'a Image,
    bytes: &'a [u8],
    code: &'a [[u8; INSTRUCTION_BYTES]],
}

impl Literals<'_> {
    fn measure(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        maximum: u32,
    ) -> Result<PatternExtent, Fault<Infallible>> {
        // Verification work is persisted. Retain the full spelling charge
        // even when fewer scratch slots are needed to parse these operands.
        let units = usize::try_from(maximum).map_err(|_| Fault::Overflow)?;
        let work = PatternExtent::for_units(units)?;
        for count in [self.code.len(), work.slots()] {
            budget
                .spend(host, Resource::VerifyWork, count)
                .map_err(Stop::fault)?;
        }
        let mut extent = None;
        self.visit(host, budget, |budget, pattern, flags| {
            // Prepay the scan for each occurrence, even for overlapping ranges.
            for bytes in [pattern, flags] {
                budget
                    .spend(host, Resource::VerifyWork, bytes.as_chunks::<2>().0.len())
                    .map_err(Stop::fault)?;
            }
            let measured = PatternExtent::for_encoded(pattern, flags, || budget.poll(host))?;
            extent = extent.max(Some(measured));
            Ok(())
        })?;
        extent.ok_or(Fault::InvalidState)
    }

    fn parse(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        slots: &mut [PatternSlot],
        legacy_work: &mut Option<LegacyWork>,
    ) -> Result<(), Fault<Infallible>> {
        self.visit(host, budget, |budget, pattern, flags| {
            let result = verify_encoded(pattern, flags, slots, legacy_work, |charge| {
                budget.spend(host, Resource::VerifyWork, charge)
            });
            if let Err(error) = result {
                return Err(match error {
                    Error::Syntax(_) => Fault::Bytecode(BytecodeError::Pattern),
                    Error::InvalidState => Fault::InvalidState,
                    Error::Work(stop) => stop.fault(),
                    Error::Capacity => Fault::Capacity,
                    Error::Overflow => Fault::Overflow,
                    Error::Unsupported => Fault::Unsupported,
                });
            }
            Ok(())
        })
    }

    fn visit(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        mut visitor: impl FnMut(&mut Budget, &[u8], &[u8]) -> Result<(), Fault<Infallible>>,
    ) -> Result<(), Fault<Infallible>> {
        for raw in self.code {
            budget.poll(host).map_err(Stop::fault)?;
            let instruction =
                Instruction::decode(raw).ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
            if let Instruction::RegExp { pattern, flags, .. } = instruction {
                visitor(budget, self.read(pattern)?, self.read(flags)?)?;
            }
        }
        Ok(())
    }

    fn read(&self, id: ConstantId) -> Result<&[u8], Fault<Infallible>> {
        let range = self
            .image
            .constant(id)
            .ok_or(Fault::Bytecode(BytecodeError::Operand))?;
        let raw = self.bytes.get(range).ok_or(Fault::Capacity)?;
        let Some(Constant::String(text)) = Constant::decode(raw) else {
            return Err(Fault::Bytecode(BytecodeError::Operand));
        };
        self.bytes
            .get(
                self.image
                    .text(text)
                    .ok_or(Fault::Bytecode(BytecodeError::Operand))?,
            )
            .ok_or(Fault::Capacity)
    }
}

/// The structural pass found at least one literal. Reserve once even if
/// several functions or unreachable instructions share the same operands.
pub async fn check<H>(
    host: &H,
    budget: &mut Budget,
    image: &Image,
    bytes: &[u8],
    maximum: u32,
    legacy_work: &mut Option<LegacyWork>,
) -> Result<(), Fault<H::PatternError>>
where
    H: PatternAccess,
{
    let Some(code) = bytes.get(image.instructions()) else {
        return Err(Fault::Capacity);
    };
    let (code, []) = code.as_chunks::<INSTRUCTION_BYTES>() else {
        return Err(Fault::Bytecode(BytecodeError::Encoding));
    };
    let literals = Literals { image, bytes, code };
    let extent = match literals.measure(host, budget, maximum) {
        Ok(extent) => extent,
        Err(error) => return Err(error.widen()),
    };
    let (mut storage, mut scratch) = pin!(extent.reserve(host, budget)).await?;
    let view = storage.as_mut();
    if let Err(stop) = scratch.poll(host) {
        return Err(stop.fault());
    }
    let result = match extent.view(view) {
        Ok(slots) => literals.parse(host, &mut scratch, slots, legacy_work),
        Err(error) => Err(error),
    };
    drop(storage);
    // Latch a stop from the destructor without hiding an earlier bad view.
    if let Err(stop) = scratch.poll(host)
        && !matches!(result, Err(Fault::Capacity))
    {
        return Err(stop.fault());
    }
    result.map_err(Fault::widen)
}
