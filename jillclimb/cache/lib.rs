//! Format-neutral streaming of immutable bytecode. The embedder bounds the
//! transport and codec, including any buffering or decompression. Structural
//! verification and exact source matching cannot prove that an instruction
//! was compiled from that source. The embedder controls cache provenance.
#![forbid(unsafe_code)]
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt;
use core::ops::Range;
use core::pin::pin;

use bytecode::{
    BYTECODE_VERSION, Builder, CodeHost, CompileOptions, Constant, ConstantId, Function,
    FunctionId, Goal, Instruction, Layout, ModuleEntry, ModuleEntryId, Program, Sections, Target,
    Text,
};
use policy::{Budget, Fault, Policy, Resource};

// Version (4), goal and strictness (1 each), six counts (4 each), source length (8).
const HEADER_BYTES: usize = 38;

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

impl CacheHeader {
    /// Logical input bytes charged to `ImportBytes` regardless of encoding.
    /// The weight is 38 header bytes plus the size of the packed program.
    pub fn import_bytes(self) -> Option<usize> {
        HEADER_BYTES.checked_add(self.layout.byte_len(self.source_bytes, self.sections)?)
    }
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
    Malformed,
    Fault(Fault<H>),
    Codec(R),
}

impl<H, R> From<Fault<H>> for CacheError<H, R> {
    fn from(error: Fault<H>) -> Self {
        Self::Fault(error)
    }
}

impl<H: fmt::Display, R> fmt::Display for CacheError<H, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Version => f.write_str("incompatible bytecode version"),
            Self::Options => f.write_str("incompatible compilation options"),
            Self::Source => f.write_str("cache source does not match"),
            Self::Record(error) => error.fmt(f),
            Self::Malformed => f.write_str("invalid cached bytecode"),
            Self::Fault(Fault::Host(_)) => f.write_str("cache host failed"),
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
            Self::Version | Self::Options | Self::Source | Self::Malformed => None,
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
                    .ok_or(Fault::InvalidState)?,
            )
        } else if let Some(id) = self.functions.next() {
            CacheRecord::Function(
                program
                    .function(FunctionId(id))
                    .ok_or(Fault::InvalidState)?,
            )
        } else if let Some(id) = self.entries.next() {
            CacheRecord::ModuleEntry(
                program
                    .module_entry(ModuleEntryId(id))
                    .ok_or(Fault::InvalidState)?,
            )
        } else if let Some(id) = self.instructions.next() {
            CacheRecord::Instruction(program.instruction(Target(id)).ok_or(Fault::InvalidState)?)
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
    ) -> Result<Option<CacheRecord<'_>>, CacheError<H::Error, R::Error>> {
        let mut operation = budget.reserve(self.host, Resource::HostOperations, 1)?;
        let result = self.reader.next_record();
        operation.check(self.host)?;
        result.map_err(CacheError::Codec)
    }

    fn record(
        &mut self,
        budget: &mut Budget,
    ) -> Result<CacheRecord<'_>, CacheError<H::Error, R::Error>> {
        self.next(budget)?
            .ok_or(CacheError::Record(CacheRecordError::Truncated))
    }

    fn header(
        &mut self,
        budget: &mut Budget,
        source: &str,
        options: CompileOptions,
    ) -> Result<CacheHeader, CacheError<H::Error, R::Error>> {
        budget.check(self.host)?;
        if !matches!(options.goal, Goal::Script | Goal::Module) {
            return Err(CacheError::Options);
        }
        budget.charge(self.host, Resource::SourceBytes, source.len())?;
        budget.charge(self.host, Resource::VerifyWork, 1)?;
        budget.charge(self.host, Resource::VerifyWork, source.len())?;
        budget.charge(self.host, Resource::ImportBytes, HEADER_BYTES)?;
        let CacheRecord::Header(header) = self.record(budget)? else {
            return Err(CacheError::Record(CacheRecordError::Order));
        };
        if header.version != BYTECODE_VERSION {
            return Err(CacheError::Version);
        }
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
        budget.charge(self.host, Resource::ImportBytes, bytes)?;
        // Builder charges these requirements and meters additional work
        // dependent on individual operands during verification.
        budget.check_charge(self.host, Resource::BytecodeBytes, bytes)?;
        budget.check_charge(self.host, Resource::VerifyWork, work)?;
        budget.check_charge(self.host, Resource::MemoryBytes, bytes)?;
        Ok(header)
    }

    fn compare_source(
        &mut self,
        budget: &mut Budget,
        mut expected: &[u8],
    ) -> Result<(), CacheError<H::Error, R::Error>> {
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
                budget.check(host)?;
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
        header: CacheHeader,
        builder: &mut Builder<H>,
    ) -> Result<(), CacheError<H::Error, R::Error>> {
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
            builder.emit(instruction)?;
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

/// Import one program under caller-supplied limits. The reader supplies no
/// authority, runtime state or resource balances. Execution uses realm policy.
pub async fn import_cache<H, R>(
    host: &H,
    source: &str,
    options: CompileOptions,
    policy: &Policy,
    reader: &mut R,
) -> Result<Program<H::BytecodeBuffer>, CacheError<H::Error, R::Error>>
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
/// expected source byte and the program's structural work. On success the
/// caller owns the live memory charge of `Program::byte_len()` bytes and must
/// release it when dropping the program. Failure releases all live charges.
pub async fn import_with_budget<H, R>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    options: CompileOptions,
    reader: &mut R,
) -> Result<Program<H::BytecodeBuffer>, CacheError<H::Error, R::Error>>
where
    H: CodeHost,
    R: CacheReader,
{
    let mut stream = Import { host, reader };
    let header = stream.header(budget, source, options)?;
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
    stream.body(&mut memory, header, &mut builder)?;
    let program = match pin!(builder.finish(host, &mut memory)).await {
        Err(Fault::InvalidState) => return Err(CacheError::Malformed),
        result => result?,
    };
    memory.check(host)?;
    memory.keep();
    Ok(program)
}
