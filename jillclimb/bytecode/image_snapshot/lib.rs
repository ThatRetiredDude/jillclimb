//! Snapshot codec for a private bytecode image. The embedder authenticates
//! the payload when source provenance matters.

#![no_std]
#![forbid(unsafe_code)]

use policy::{Budget, Fault, Host, Limit, Resource};
use sections::{CompileOptions, Goal, Image, Layout, Sections};
use snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};

/// Holds the declared verification cost separately from the recomputed one.
pub struct Header {
    pub image: Image,
    pub options: CompileOptions,
    pub work: usize,
}

impl Header {
    pub fn read<H, R>(
        decoder: &mut Decoder<'_, H, R>,
        version: u32,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        if decoder.u32()? != version {
            return Err(SnapshotError::Version);
        }
        let options = CompileOptions {
            goal: match decoder.u8()? {
                0 => Goal::Script,
                1 => Goal::Module,
                2 => Goal::Eval,
                _ => return Err(SnapshotError::Invalid),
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
        let image = Image::new(source, layout, sections).ok_or(SnapshotError::Invalid)?;
        if !image.valid_for(options.goal) || work < image.work {
            return Err(SnapshotError::Invalid);
        }
        decoder.require_remaining(image.bytes)?;
        Ok(Self {
            image,
            options,
            work,
        })
    }

    /// Limit the ordinary verifier to the work already charged to the
    /// snapshot. Include current live charges when reserving scratch space.
    pub fn read_payload<H, R>(
        &self,
        host: &H,
        budget: &mut Budget,
        decoder: &mut Decoder<'_, H, R>,
        bytes: &mut [u8],
    ) -> Result<Budget, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        if bytes.len() != self.image.bytes {
            return Err(Fault::Capacity.into());
        }
        for byte in &mut *bytes {
            *byte = decoder.u8()?;
        }
        let source = bytes
            .get(..self.image.source)
            .ok_or(SnapshotError::Invalid)?;
        check_source(host, budget, source)?;

        let mut policy = budget.policy().clone();
        policy.set(Resource::VerifyWork, Limit::Finite(self.work));
        let mut verification = Budget::new(&policy);
        verification.charge(host, Resource::VerifyWork, self.image.work)?;
        for resource in [Resource::MemoryBytes, Resource::HostOperations] {
            verification.charge(host, resource, budget.used(resource))?;
        }
        Ok(verification)
    }
}

pub fn write<H, W>(
    encoder: &mut Encoder<'_, H, W>,
    version: u32,
    options: CompileOptions,
    image: &Image,
    bytes: &[u8],
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    if bytes.len() != image.bytes {
        return Err(Fault::Capacity.into());
    }
    encoder.u32(version)?;
    encoder.u8(match options.goal {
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
        let part = source.get(..len).ok_or(SnapshotError::Invalid)?;
        let used = match core::str::from_utf8(part) {
            Ok(_) => len,
            Err(error) if error.error_len().is_none() && len < source.len() => error.valid_up_to(),
            Err(_) => return Err(SnapshotError::Invalid),
        };
        source = source.get(used..).ok_or(SnapshotError::Invalid)?;
    }
    Ok(())
}
