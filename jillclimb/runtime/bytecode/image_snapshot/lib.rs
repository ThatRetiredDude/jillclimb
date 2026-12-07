//! Snapshot codec for a private bytecode image. The embedder authenticates
//! the payload when source provenance matters.

#![no_std]

use core::ops::Range;

use jillclimb_code_history::{CodeMigrationError, CodeRecord, ImageEpoch, Step, Upgrade};
use jillclimb_errors::BytecodeError;
use jillclimb_policy::{Budget, Fault, Host, Limit, Resource};
use jillclimb_records::{
    Constant, ConstantId, Encoding, Function, FunctionId, Instruction, ModuleEntry, ModuleEntryId,
    Target,
};
use jillclimb_sections::{CompileOptions, Goal, Image, Layout, Sections};
use jillclimb_snapshot::{Decoder, DeferredWork, Encoder, Reader, SnapshotError, Writer};

/// Holds the declared verification cost separately from the recomputed one.
pub struct Header {
    pub image: Image,
    pub options: CompileOptions,
    pub work: usize,
    pub upgrade: Upgrade,
    epoch: Option<ImageEpoch>,
    migration: usize,
}

impl Header {
    pub fn read<H, R>(
        decoder: &mut Decoder<'_, H, R>,
        framing: Framing,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let version = decoder.u32()?;
        let upgrade = Upgrade::image(version)?;
        let writer = decoder.origin().key();
        let epoch = match (framing, writer) {
            (Framing::Standalone, None) => None,
            (Framing::Standalone, Some(_)) | (Framing::Retained, _) => {
                Some(ImageEpoch::retained(version, writer)?)
            }
        };
        let goal = decoder.u8()?;
        if let Some(epoch) = epoch {
            epoch.admit(CodeRecord::Goal, goal)?;
        }
        let options = CompileOptions {
            goal: match goal {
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
        let image =
            Image::new(source, layout, sections).ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
        if !image.valid_for(options.goal) {
            return Err(Fault::Bytecode(BytecodeError::Encoding).into());
        }
        if work < image.work {
            return Err(Fault::Bytecode(BytecodeError::WorkMismatch).into());
        }
        decoder.require_remaining(image.bytes)?;
        let migration = layout
            .migration_work(sections, upgrade)
            .ok_or(Fault::Overflow)?;
        Ok(Self {
            image,
            options,
            work,
            upgrade,
            epoch,
            migration,
        })
    }

    /// A standalone image without a trusted writer has no declaration evidence.
    pub const fn epoch(&self) -> Option<ImageEpoch> {
        self.epoch
    }

    /// Minimum charge before allocating any storage or processing records.
    pub fn prepaid<E>(&self) -> Result<usize, Fault<E>> {
        self.work.checked_add(self.migration).ok_or(Fault::Overflow)
    }

    /// Older writers did not serialize the cost of later verification passes.
    pub fn claim(&self) -> Claim {
        let steps = self.upgrade.steps();
        if steps.contains(&Step::LexicalDepth) {
            Claim::Records(self.work)
        } else if steps.contains(&Step::RegExpValidation) {
            Claim::Scopes(self.work)
        } else {
            Claim::Current
        }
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
        check_source(host, budget, source)?;
        self.migrate(host, budget, bytes)
    }

    /// Every admitted writer shares these widths and padded layouts.
    /// Decode even unreachable rows, then let the corresponding record
    /// type reject selectors or tags unavailable in the original version.
    fn migrate<H, E>(
        &self,
        host: &H,
        budget: &mut Budget,
        bytes: &mut [u8],
    ) -> Result<(), SnapshotError<H::Error, E>>
    where
        H: Host,
    {
        let Some(&first) = self.upgrade.steps().first() else {
            return Ok(());
        };
        let mut packed = Packed {
            bytes,
            path: self.upgrade,
            epoch: self.epoch,
            first,
        };
        let image = &self.image;
        for id in 0..image.layout.constants {
            budget.check(host)?;
            packed.record(
                image.constant(ConstantId(id)),
                CodeRecord::Constant,
                Constant::upgrade,
            )?;
        }
        for id in 0..image.sections.functions {
            budget.check(host)?;
            packed.record(
                image.function(FunctionId(id)),
                CodeRecord::Function,
                Function::upgrade,
            )?;
        }
        for id in 0..image.sections.module_entries {
            budget.check(host)?;
            packed.record(
                image.module_entry(ModuleEntryId(id)),
                CodeRecord::ModuleEntry,
                ModuleEntry::upgrade,
            )?;
        }
        for id in 0..image.layout.instructions {
            budget.check(host)?;
            packed.record(
                image.instruction(Target(id)),
                CodeRecord::Instruction,
                Instruction::upgrade,
            )?;
        }
        Ok(())
    }

    /// Cap verification before it can spend any work. Historical upgrades
    /// also pay for checks added since the writer. The isolated verifier
    /// includes all live reservations in its peak storage and host limits.
    pub fn verifier<H>(
        &self,
        host: &H,
        budget: &Budget,
        extra: Option<&DeferredWork<'_, H>>,
    ) -> Result<(Budget, Bound), Fault<H::Error>>
    where
        H: Host,
    {
        let mut policy = budget.policy().clone();
        let (limit, bound) = if let Some(work) = extra {
            let available = match work.remaining()? {
                Limit::Finite(n) => Limit::Finite(self.work.checked_add(n).ok_or(Fault::Overflow)?),
                Limit::Unlimited => Limit::Unlimited,
            };
            let program = match policy.limit(Resource::VerifyWork) {
                Limit::Finite(n) => Limit::Finite(
                    n.checked_sub(self.migration)
                        .ok_or(Fault::Exhausted(Resource::VerifyWork))?,
                ),
                Limit::Unlimited => Limit::Unlimited,
            };
            if program <= available {
                (program, Bound::Program)
            } else {
                (available, Bound::Snapshot)
            }
        } else {
            (Limit::Finite(self.work), Bound::Claim)
        };
        policy.set(Resource::VerifyWork, limit);
        let mut verification = Budget::new(&policy);
        verification.charge(host, Resource::VerifyWork, self.image.work)?;
        for resource in [Resource::MemoryBytes, Resource::HostOperations] {
            verification.charge(host, resource, budget.used(resource))?;
        }
        Ok((verification, bound))
    }
}

pub enum Framing {
    Standalone,
    Retained,
}

/// Only the check of the old work field depends on history. Every image
/// runs all current verifier passes.
#[derive(Clone, Copy)]
pub enum Claim {
    Current,
    Records(usize),
    Scopes(usize),
}

pub enum Bound {
    Claim,
    Program,
    Snapshot,
}

impl Bound {
    pub const fn exhausted<E>(&self) -> Fault<E> {
        match self {
            Self::Claim => Fault::Bytecode(BytecodeError::WorkMismatch),
            Self::Program => Fault::Exhausted(Resource::VerifyWork),
            Self::Snapshot => Fault::Exhausted(Resource::SnapshotWork),
        }
    }
}

struct Packed<'a> {
    bytes: &'a mut [u8],
    path: Upgrade,
    epoch: Option<ImageEpoch>,
    first: Step,
}

impl Packed<'_> {
    fn record<T>(
        &mut self,
        range: Option<Range<usize>>,
        kind: CodeRecord,
        next: impl Fn(T, Step) -> Result<T, CodeMigrationError>,
    ) -> Result<(), CodeMigrationError>
    where
        T: Encoding,
    {
        let invalid = self.first.malformed(kind);
        let slot = self.bytes.get_mut(range.ok_or(invalid)?).ok_or(invalid)?;
        let before = T::decode(slot).ok_or(invalid)?;
        let tag = *slot.first().ok_or(invalid)?;
        if let Some(epoch) = self.epoch {
            epoch.admit(kind, tag)?;
        }
        self.path.apply(before, next)?.encode(slot).ok_or(invalid)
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
    let bytes = image.view(bytes).ok_or(Fault::Capacity)?;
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
