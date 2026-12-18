//! Format-neutral streaming of immutable bytecode. The embedder bounds the
//! transport and codec, including any buffering or decompression. Structural
//! verification and exact source matching cannot prove that an instruction
//! was compiled from that source. Authenticate cache entries before import.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt;
use core::ops::Range;
use core::pin::pin;

use jillclimb_bytecode::{
    BYTECODE_VERSION, Builder, BytecodeError, CodeHost, CompileOptions, Constant, ConstantId,
    Function, FunctionId, Goal, Instruction, Layout, ModuleEntry, ModuleEntryId, Program, Sections,
    Target, Text,
};
use jillclimb_policy::{Budget, Fault, Policy, Resource, Stop};
use jillclimb_sections::Upgrade;

/// Decode one record at a time. Reject unknown tags, truncation, out-of-range
/// fields and invalid encodings in the codec. Return `None` only at EOF.
/// Import owns the mutable borrow across storage requests and can resume on
/// another thread. The reader need not support concurrent access.
pub trait CacheReader: Send {
    type Error;

    fn next_record(&mut self) -> Result<Option<CacheRecord<'_>>, Self::Error>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CacheHeader {
    pub version: u32,
    pub options: CompileOptions,
    pub layout: Layout,
    pub sections: Sections,
    pub source_bytes: usize,
}

/// Sections occur in declaration order. Nonempty source chunks must total
/// exactly `source_bytes`. Chunk boundaries may split UTF-8 code points.
/// Units preserve all literal pool bits, including unpaired surrogates.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum CacheRecord<'a> {
    Header(CacheHeader),
    Source(&'a [u8]),
    Unit(u16),
    Constant(Constant),
    Function(Function),
    ModuleEntry(ModuleEntry),
    Instruction(Instruction),
}

#[derive(Debug, Eq, PartialEq)]
pub enum CacheError<H, R> {
    Version,
    Options,
    Source,
    Record(CacheRecordError),
    Fault(Fault<H>),
    Codec(R),
}

impl<H, R> From<Fault<H>> for CacheError<H, R> {
    fn from(error: Fault<H>) -> Self {
        Self::Fault(error)
    }
}

impl<H, R> fmt::Display for CacheError<H, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Version => f.write_str("incompatible bytecode version"),
            Self::Options => f.write_str("incompatible compilation options"),
            Self::Source => f.write_str("cache source does not match"),
            Self::Record(error) => error.fmt(f),
            Self::Fault(error) => error.fmt(f),
            Self::Codec(_) => f.write_str("cache codec failed"),
        }
    }
}

impl<H: Error + 'static, R: Error + 'static> Error for CacheError<H, R> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Record(error) => Some(error),
            Self::Fault(error) => Some(error),
            Self::Codec(error) => Some(error),
            Self::Version | Self::Options | Self::Source => None,
        }
    }
}

/// Invalid framing of the logical record stream, independent of its codec.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CacheRecordError {
    Layout,
    Truncated,
    Order,
    EmptySource,
    Trailing,
}

impl fmt::Display for CacheRecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Layout => "invalid cache section layout",
            Self::Truncated => "missing cache record",
            Self::Order => "unexpected cache record type",
            Self::EmptySource => "empty cache source chunk",
            Self::Trailing => "trailing cache records",
        })
    }
}

impl Error for CacheRecordError {}

struct Export<'a> {
    program: Option<Program<&'a [u8]>>,
    header: Option<CacheHeader>,
    source: bool,
    units: Range<u32>,
    constants: Range<u32>,
    functions: Range<u32>,
    entries: Range<u32>,
    instructions: Range<u32>,
}

impl CacheReader for Export<'_> {
    type Error = Fault<Infallible>;

    fn next_record(&mut self) -> Result<Option<CacheRecord<'_>>, Self::Error> {
        let program = self.program.as_ref().ok_or(Fault::Capacity)?;
        // Cache import verifies host-supplied UTF-8. Guest source with lone
        // surrogates belongs in a realm snapshot, which retains its encoding.
        if program.source_encoding() != jillclimb_bytecode::SourceEncoding::Utf8 {
            return Err(Fault::Unsupported);
        }
        let record = if let Some(header) = self.header.take() {
            CacheRecord::Header(header)
        } else if self.source {
            self.source = false;
            CacheRecord::Source(program.source_bytes().ok_or(Fault::Capacity)?)
        } else if let Some(start) = self.units.next() {
            let mut text = program
                .text(Text { start, len: 1 })
                .ok_or(Fault::Capacity)?;
            CacheRecord::Unit(text.next().ok_or(Fault::Capacity)?)
        } else if let Some(id) = self.constants.next() {
            CacheRecord::Constant(
                program
                    .constant(ConstantId(id))
                    .ok_or(Fault::Bytecode(BytecodeError::Encoding))?,
            )
        } else if let Some(id) = self.functions.next() {
            CacheRecord::Function(
                program
                    .function(FunctionId(id))
                    .ok_or(Fault::Bytecode(BytecodeError::Encoding))?,
            )
        } else if let Some(id) = self.entries.next() {
            CacheRecord::ModuleEntry(
                program
                    .module_entry(ModuleEntryId(id))
                    .ok_or(Fault::Bytecode(BytecodeError::Encoding))?,
            )
        } else if let Some(id) = self.instructions.next() {
            CacheRecord::Instruction(
                program
                    .instruction(Target(id))
                    .ok_or(Fault::Bytecode(BytecodeError::Encoding))?,
            )
        } else {
            return Ok(None);
        };
        Ok(Some(record))
    }
}

struct Import<'a, H, R> {
    host: &'a H,
    reader: &'a mut R,
}

impl<H: CodeHost, R: CacheReader> Import<'_, H, R> {
    fn next(
        &mut self,
        budget: &mut Budget,
    ) -> Result<Option<CacheRecord<'_>>, CacheError<H::CodeError, R::Error>> {
        budget.poll(self.host).map_err(Stop::fault)?;
        let result = self.reader.next_record();
        budget.poll(self.host).map_err(Stop::fault)?;
        result.map_err(CacheError::Codec)
    }

    fn record(
        &mut self,
        budget: &mut Budget,
    ) -> Result<CacheRecord<'_>, CacheError<H::CodeError, R::Error>> {
        self.next(budget)?
            .ok_or(CacheError::Record(CacheRecordError::Truncated))
    }

    fn header(
        &mut self,
        budget: &mut Budget,
        source: &str,
        options: CompileOptions,
    ) -> Result<(CacheHeader, Upgrade), CacheError<H::CodeError, R::Error>> {
        budget.poll(self.host).map_err(Stop::fault)?;
        if !matches!(options.goal, Goal::Script | Goal::Module) {
            return Err(CacheError::Options);
        }
        budget
            .spend(self.host, Resource::VerifyWork, 1)
            .map_err(Stop::fault)?;
        budget
            .spend(self.host, Resource::VerifyWork, source.len())
            .map_err(Stop::fault)?;
        let CacheRecord::Header(header) = self.record(budget)? else {
            return Err(CacheError::Record(CacheRecordError::Order));
        };
        let upgrade = Upgrade::from_version(header.version).ok_or(CacheError::Version)?;
        if header.options != options {
            return Err(CacheError::Options);
        }
        if header.source_bytes != source.len() {
            return Err(CacheError::Source);
        }
        let bytes = header
            .layout
            .byte_len(source.len(), header.sections)
            .ok_or(Fault::Overflow)?;
        let work = header
            .layout
            .minimum_work(header.sections, options.goal)
            .ok_or(CacheError::Record(CacheRecordError::Layout))?;
        // Pay once per step and instruction before reading the body. This
        // work belongs to import, not to subsequent execution or snapshots.
        if upgrade.steps() != 0 {
            let extra = usize::try_from(header.layout.instructions)
                .map_err(|_| Fault::Overflow)?
                .checked_mul(upgrade.steps())
                .ok_or(Fault::Overflow)?;
            budget
                .spend(self.host, Resource::VerifyWork, extra)
                .map_err(Stop::fault)?;
        }
        // Builder charges these requirements and meters additional work
        // dependent on individual operands during verification.
        budget
            .projected(self.host, Resource::VerifyWork, work)
            .map_err(Stop::fault)?;
        budget
            .projected(self.host, Resource::MemoryBytes, bytes)
            .map_err(Stop::fault)?;
        Ok((header, upgrade))
    }

    fn compare_source(
        &mut self,
        budget: &mut Budget,
        mut expected: &[u8],
    ) -> Result<(), CacheError<H::CodeError, R::Error>> {
        let host = self.host;
        while !expected.is_empty() {
            let CacheRecord::Source(bytes) = self.record(budget)? else {
                return Err(CacheError::Record(CacheRecordError::Order));
            };
            if bytes.is_empty() {
                return Err(CacheError::Record(CacheRecordError::EmptySource));
            }
            let (prefix, rest) = expected
                .split_at_checked(bytes.len())
                .ok_or(CacheError::Source)?;
            for (actual, part) in bytes.chunks(1024).zip(prefix.chunks(1024)) {
                budget.poll(host).map_err(Stop::fault)?;
                if actual != part {
                    return Err(CacheError::Source);
                }
            }
            expected = rest;
        }
        Ok(())
    }

    fn body(
        &mut self,
        budget: &mut Budget,
        header: &CacheHeader,
        upgrade: Upgrade,
        builder: &mut Builder<H>,
    ) -> Result<(), CacheError<H::CodeError, R::Error>> {
        for _ in 0..header.sections.text_units {
            let CacheRecord::Unit(unit) = self.record(budget)? else {
                return Err(CacheError::Record(CacheRecordError::Order));
            };
            builder.unit(unit)?;
        }
        for _ in 0..header.layout.constants {
            let CacheRecord::Constant(value) = self.record(budget)? else {
                return Err(CacheError::Record(CacheRecordError::Order));
            };
            builder.constant(value)?;
        }
        for _ in 0..header.sections.functions {
            let CacheRecord::Function(function) = self.record(budget)? else {
                return Err(CacheError::Record(CacheRecordError::Order));
            };
            let function = upgrade
                .function(function)
                .ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
            builder.function(function)?;
        }
        for _ in 0..header.sections.module_entries {
            let CacheRecord::ModuleEntry(entry) = self.record(budget)? else {
                return Err(CacheError::Record(CacheRecordError::Order));
            };
            builder.module_entry(entry)?;
        }
        for _ in 0..header.layout.instructions {
            let CacheRecord::Instruction(instruction) = self.record(budget)? else {
                return Err(CacheError::Record(CacheRecordError::Order));
            };
            let current = upgrade
                .instruction(instruction)
                .ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
            builder.emit(current)?;
        }
        if self.next(budget)?.is_some() {
            return Err(CacheError::Record(CacheRecordError::Trailing));
        }
        Ok(())
    }
}

/// Borrow typed records for a codec without allocating or exposing the private
/// storage layout. Discard partial output if an export fails.
pub fn export_cache<B>(program: &Program<B>) -> impl CacheReader<Error = Fault<Infallible>> + '_
where
    B: AsRef<[u8]>,
{
    let layout = program.layout();
    let sections = program.sections();
    Export {
        program: program.borrowed(),
        header: Some(CacheHeader {
            version: BYTECODE_VERSION,
            options: program.options(),
            layout,
            sections,
            source_bytes: program.source_len(),
        }),
        source: program.source_len() != 0,
        units: 0..sections.text_units,
        constants: 0..layout.constants,
        functions: 0..sections.functions,
        entries: 0..sections.module_entries,
        instructions: 0..layout.instructions,
    }
}

/// Import an authenticated program under caller-supplied limits. The source
/// check cannot prove that the instructions came from that source. Execution
/// uses the receiving realm's authority, state and resource balances.
pub async fn import_cache<H, R>(
    host: &H,
    source: &str,
    options: CompileOptions,
    policy: &Policy,
    reader: &mut R,
) -> Result<Program<H::BytecodeBuffer>, CacheError<H::CodeError, R::Error>>
where
    H: CodeHost,
    R: CacheReader,
{
    let mut budget = Budget::new(policy);
    pin!(import_with_budget(
        host,
        &mut budget,
        source,
        options,
        reader
    ))
    .await
}

/// Import against an existing budget. Verification charges one header, each
/// expected source byte, historical instruction upgrades and structural
/// work. On success the caller owns the live charge of `Program::byte_len()`
/// bytes and must release it when dropping the program. Failure releases
/// all live charges.
pub async fn import_with_budget<H, R>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    options: CompileOptions,
    reader: &mut R,
) -> Result<Program<H::BytecodeBuffer>, CacheError<H::CodeError, R::Error>>
where
    H: CodeHost,
    R: CacheReader,
{
    let mut stream = Import { host, reader };
    let (header, upgrade) = stream.header(budget, source, options)?;
    stream.compare_source(budget, source.as_bytes())?;
    let (builder, mut memory) = pin!(Builder::with_sections(
        host,
        budget,
        source,
        options,
        header.layout,
        header.sections,
    ))
    .await?;
    let mut builder = builder;
    stream.body(&mut memory, &header, upgrade, &mut builder)?;
    if upgrade.legacy_classes() {
        builder.migrate_classes(host, &mut memory)?;
    }
    let program = pin!(builder.finish(host, &mut memory)).await?;
    memory.poll(host).map_err(Stop::fault)?;
    memory.keep();
    Ok(program)
}
