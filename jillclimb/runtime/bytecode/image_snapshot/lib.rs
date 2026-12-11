//! Snapshot codec for a private bytecode image. The embedder authenticates
//! the payload when source provenance matters.

#![no_std]

use jillclimb_errors::BytecodeError;
use jillclimb_policy::{Budget, Fault, Host, Limit, Resource};
use jillclimb_sections::{BYTECODE_VERSION, CompileOptions, Goal, Image, Layout, Sections};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_utf16::SourceEncoding;

/// Holds the declared verification cost separately from the recomputed one.
pub struct Header {
    pub image: Image,
    pub options: CompileOptions,
    pub work: usize,
}

impl Header {
    pub fn read<H, R>(
        decoder: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        if decoder.u32()? != BYTECODE_VERSION {
            return Err(SnapshotError::Version);
        }
        let format = decoder.u8()?;
        let options = CompileOptions {
            goal: match format & 0x7f {
                0 => Goal::Script,
                1 => Goal::Module,
                2 => Goal::Eval,
                _ => return Err(Fault::Bytecode(BytecodeError::Encoding).into()),
            },
            strict: decoder.flag()?,
        };
        let source = decoder.size()?;
        let layout = Layout {
            registers: decoder.u32()?,
            constants: decoder.u32()?,
            instructions: decoder.u32()?,
        };
        let sections = Sections {
            text_units: decoder.u32()?,
            functions: decoder.u32()?,
            module_entries: decoder.u32()?,
        };
        let work = decoder.size()?;
        let mut image =
            Image::new(source, layout, sections).ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
        if format & 0x80 != 0 {
            image.encoding = SourceEncoding::Surrogates;
        }
        if !image.valid_for(options.goal) {
            return Err(Fault::Bytecode(BytecodeError::Encoding).into());
        }
        if work < image.work {
            return Err(Fault::Bytecode(BytecodeError::WorkMismatch).into());
        }
        decoder.require_remaining(image.bytes)?;
        Ok(Self {
            image,
            options,
            work,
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
        for byte in &mut *bytes {
            *byte = decoder.u8()?;
        }
        let source = bytes
            .get(..self.image.source)
            .ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
        check_source(host, budget, source)
    }

    /// Recompute the exact saved cost without spending the guest's verification
    /// budget. Temporary allocations still count against the live memory limit.
    pub fn verifier<H>(&self, host: &H, budget: &Budget) -> Result<Budget, Fault<H::Error>>
    where
        H: Host,
    {
        let mut policy = budget.policy().clone();
        policy.set(Resource::VerifyWork, Limit::Finite(self.work));
        let mut verification = Budget::new(&policy);
        verification.charge(host, Resource::VerifyWork, self.image.work)?;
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
    encoder.u32(BYTECODE_VERSION)?;
    let format = match image.encoding {
        SourceEncoding::Utf8 => 0,
        SourceEncoding::Surrogates => 0x80,
    };
    encoder.u8(format
        | match options.goal {
            Goal::Script => 0,
            Goal::Module => 1,
            Goal::Eval => 2,
        })?;
    encoder.flag(options.strict)?;
    encoder.size(image.source)?;
    encoder.u32(image.layout.registers)?;
    encoder.u32(image.layout.constants)?;
    encoder.u32(image.layout.instructions)?;
    encoder.u32(image.sections.text_units)?;
    encoder.u32(image.sections.functions)?;
    encoder.u32(image.sections.module_entries)?;
    encoder.size(image.work)?;
    for &byte in bytes {
        encoder.u8(byte)?;
    }
    Ok(())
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
