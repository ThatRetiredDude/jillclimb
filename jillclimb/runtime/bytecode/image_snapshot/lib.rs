//! Snapshot codec for a private bytecode image. The embedder authenticates
//! the payload when source provenance matters.

#![no_std]

use jillclimb_errors::BytecodeError;
use jillclimb_policy::{Budget, Fault, Host, Limit, OwnedBudget, Resource};
use jillclimb_records::{Encoding, FUNCTION_BYTES, Function, INSTRUCTION_BYTES, Instruction};
use jillclimb_sections::{
    BYTECODE_VERSION, CompileOptions, Goal, Image, Layout, Sections, Upgrade,
};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_utf16::SourceEncoding;

/// Holds the declared verification cost separately from the recomputed one.
pub struct Header {
    pub image: Image,
    pub options: CompileOptions,
    pub work: usize,
    pub upgrade: Upgrade,
}

impl Header {
    pub fn read<H, R>(
        decoder: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        decoder.begin("program")?;
        let upgrade =
            Upgrade::from_version(decoder.bytecode_version()?).ok_or(SnapshotError::Version)?;
        let format = decoder.named_u8("source_format")?;
        let encoding = upgrade
            .source_encoding(format & 0x80 != 0)
            .ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
        let options = CompileOptions {
            goal: match format & 0x7f {
                0 => Goal::Script,
                1 => Goal::Module,
                2 => Goal::Eval,
                _ => return Err(Fault::Bytecode(BytecodeError::Encoding).into()),
            },
            strict: decoder.named_flag("strict")?,
        };
        let source = decoder.named_size("source_bytes")?;
        let layout = Layout {
            registers: decoder.named_u32("registers")?,
            constants: decoder.named_u32("constant_count")?,
            instructions: decoder.named_u32("instruction_count")?,
        };
        let sections = Sections {
            text_units: decoder.named_u32("text_units")?,
            functions: decoder.named_u32("function_count")?,
            module_entries: decoder.named_u32("module_entry_count")?,
        };
        let work = decoder.named_size("verification_work")?;
        let mut image =
            Image::new(source, layout, sections).ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
        image.encoding = encoding;
        if !image.valid_for(options.goal) {
            return Err(Fault::Bytecode(BytecodeError::Encoding).into());
        }
        if work < image.work() {
            return Err(Fault::Bytecode(BytecodeError::WorkMismatch).into());
        }
        decoder.require_remaining(image.bytes())?;
        Ok(Self {
            image,
            options,
            work,
            upgrade,
        })
    }

    pub fn read_payload<H, R>(
        &self,
        host: &H,
        budget: &mut Budget,
        decoder: &mut Decoder<'_, H, R>,
        bytes: &mut [u8],
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let bytes = self.image.view_mut(bytes).ok_or(Fault::Capacity)?;
        decoder.begin("payload")?;
        for byte in &mut *bytes {
            *byte = decoder.named_u8("byte")?;
        }
        decoder.end()?;
        decoder.end()?;
        let source = bytes
            .get(..self.image.source())
            .ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
        check_source(host, budget, source)?;
        if self.upgrade.steps() != 0 {
            let functions = bytes
                .get(self.image.functions().ok_or(Fault::Capacity)?)
                .ok_or(Fault::Capacity)?;
            let (headers, []) = functions.as_chunks::<FUNCTION_BYTES>() else {
                return Err(Fault::Bytecode(BytecodeError::Encoding).into());
            };
            for slot in headers {
                budget.check(host)?;
                Function::decode(slot)
                    .and_then(|function| self.upgrade.function(function))
                    .ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
            }
            // All admitted writers use the same slot widths. Upgrade even
            // dead instructions in place, before the regular verifier runs.
            let code = bytes
                .get_mut(self.image.instructions())
                .ok_or(Fault::Capacity)?;
            let (instructions, []) = code.as_chunks_mut::<INSTRUCTION_BYTES>() else {
                return Err(Fault::Bytecode(BytecodeError::Encoding).into());
            };
            for slot in instructions {
                budget.check(host)?;
                Instruction::decode(slot)
                    .and_then(|op| self.upgrade.instruction(op))
                    .and_then(|op| op.encode(slot))
                    .ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
            }
        }
        Ok(())
    }

    /// Recompute the exact saved cost without spending the guest's verification
    /// budget. Temporary allocations still count against the live memory limit.
    pub fn verifier<H>(&self, host: &H, budget: &Budget) -> Result<OwnedBudget, Fault<H::Error>>
    where
        H: Host,
    {
        let mut policy = budget.policy().clone();
        // Indexed verification can cost more than the historical scan.
        // Only indexed writers' claims bound the new verifier. Check
        // historical costs exactly after verifying the entire image.
        let limit = if self.upgrade.legacy_costs() {
            Limit::Unlimited
        } else {
            Limit::Finite(self.work)
        };
        policy.set(Resource::VerifyWork, limit);
        let mut verification = Budget::new(&policy);
        verification.charge(host, Resource::VerifyWork, self.image.work())?;
        verification.charge(
            host,
            Resource::MemoryBytes,
            budget.used(Resource::MemoryBytes),
        )?;
        Ok(verification)
    }
}

pub fn write<H, W>(
    encoder: &mut Encoder<'_, H, W>,
    options: CompileOptions,
    image: &Image,
    bytes: &[u8],
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    let bytes = image.view(bytes).ok_or(Fault::Capacity)?;
    encoder.begin("program")?;
    encoder.named_u32("bytecode_version", BYTECODE_VERSION)?;
    let format = match image.encoding {
        SourceEncoding::Utf8 => 0,
        SourceEncoding::Surrogates => 0x80,
    };
    encoder.named_u8(
        "source_format",
        format
            | match options.goal {
                Goal::Script => 0,
                Goal::Module => 1,
                Goal::Eval => 2,
            },
    )?;
    encoder.named_flag("strict", options.strict)?;
    encoder.named_size("source_bytes", image.source())?;
    encoder.named_u32("registers", image.layout().registers)?;
    encoder.named_u32("constant_count", image.layout().constants)?;
    encoder.named_u32("instruction_count", image.layout().instructions)?;
    encoder.named_u32("text_units", image.sections().text_units)?;
    encoder.named_u32("function_count", image.sections().functions)?;
    encoder.named_u32("module_entry_count", image.sections().module_entries)?;
    encoder.named_size("verification_work", image.work())?;
    encoder.begin("payload")?;
    for &byte in bytes {
        encoder.named_u8("byte", byte)?;
    }
    encoder.end()?;
    encoder.end()
}

/// Preserve UTF-8 boundaries while polling cancellation on long source text.
fn check_source<H, E>(
    host: &H,
    budget: &mut Budget,
    mut source: &[u8],
) -> Result<(), SnapshotError<H::Error, E>>
where
    H: Host,
{
    while !source.is_empty() {
        budget.check(host)?;
        let len = source.len().min(1024);
        let part = source
            .get(..len)
            .ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
        let used = match core::str::from_utf8(part) {
            Ok(_) => len,
            Err(error) if error.error_len().is_none() && len < source.len() => error.valid_up_to(),
            Err(_) => return Err(Fault::Bytecode(BytecodeError::Encoding).into()),
        };
        source = source
            .get(used..)
            .ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
    }
    Ok(())
}
