//! Compile JSON to a synthetic default export without consulting guest globals.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::fmt;
use core::future::Future;
use core::pin::pin;

use jillclimb_bytecode::{
    AssemblyLayout, Builder, CodeHost, Constant, Instruction, Layout, Register, Sections, Text,
    TopLevel, TopLevelGoal, TopLevelOptions,
};
use jillclimb_default_export::{DefaultExport, identity};
use jillclimb_json::{Kind, Member, ParseError, Record, Slot};
use jillclimb_patches::RecordWrites;
use jillclimb_policy::{Budget, Cancellation, Fault, Policy, Resource, Stop};

const PREFIX: &str = "\0JSON\n";

/// Temporary storage for compiling JSON modules. One unit buffer holds
/// input and string decode scratch. One record buffer holds the parse tree.
/// Dropping either buffer or pending request releases the reservation.
pub trait JsonModuleStorage: Sync {
    type Error: Error + Send + 'static;
    type Units: AsRef<[u16]> + AsMut<[u16]> + Send;
    type Records: AsRef<[JsonModuleSlot]> + AsMut<[JsonModuleSlot]> + Send;

    fn json_module_units(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::Units, Self::Error>> + Send;

    fn json_module_records(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::Records, Self::Error>> + Send;
}

/// Inert UTF-8 JSON supplied by an explicitly authorized module loader.
#[derive(Clone, Copy)]
pub struct JsonModule<'a> {
    source: &'a str,
}

impl<'a> JsonModule<'a> {
    pub const OPTIONS: TopLevelOptions = TopLevelOptions {
        goal: TopLevelGoal::Module,
        strict: true,
    };

    pub const fn new(source: &'a str) -> Self {
        Self { source }
    }

    /// Preserve the exact input. The leading NUL separates this key from
    /// valid JavaScript, including JSON such as null that is valid in both
    /// grammars. The embedder still authenticates the type and cache origin.
    pub fn cache_source(self) -> impl Iterator<Item = char> + 'a {
        PREFIX.chars().chain(self.source.chars())
    }

    /// Parse during module loading. Only validated data contributes to the
    /// bytecode, which constructs fresh values in each evaluating realm.
    pub async fn compile<H, S>(
        self,
        host: &H,
        scratch: &S,
        policy: &Policy,
    ) -> Result<TopLevel<H::BytecodeBuffer>, JsonModuleError<H::CodeError>>
    where
        H: CodeHost,
        S: JsonModuleStorage,
        H::CodeError: From<S::Error>,
    {
        let mut budget = Budget::new(policy);
        let (count, capacity, size) = self.capacity(host, &mut budget).map_err(Fault::widen)?;
        let (mut buffer, mut memory) =
            pin!(budget.storage(host, capacity, || scratch.json_module_units(capacity)))
                .await
                .map_err(|fault| fault.map_host(H::CodeError::from))?;
        let input = self
            .read(host, &mut memory, count, buffer.as_mut())
            .map_err(JsonModuleError::widen)?;
        let count = input.count;
        let (mut slots, mut work) =
            pin!(memory.storage(host, count, || scratch.json_module_records(count)))
                .await
                .map_err(|fault| fault.map_host(H::CodeError::from))?;
        let (plan, data) = input
            .parse(host, &mut work, slots.as_mut())
            .map_err(JsonModuleError::widen)?;
        let program = pin!(self.assemble(host, &mut work, size, plan, data)).await?;
        drop(slots);
        drop(work);
        drop(buffer);
        drop(memory);
        budget.poll(host).map_err(Stop::fault)?;
        Ok(program)
    }

    fn capacity(
        self,
        signal: &impl Cancellation,
        budget: &mut Budget,
    ) -> Result<(usize, usize, usize), Fault<Infallible>> {
        let bytes = self
            .source
            .len()
            .checked_add(PREFIX.len())
            .ok_or(Fault::Overflow)?;
        budget
            .spend(signal, Resource::ParseWork, bytes)
            .map_err(Stop::fault)?;
        let mut count = 0usize;
        for ch in self.source.chars() {
            budget
                .spend(signal, Resource::ParseWork, 1)
                .map_err(Stop::fault)?;
            count = count.checked_add(ch.len_utf16()).ok_or(Fault::Overflow)?;
        }
        Ok((count, count.checked_mul(2).ok_or(Fault::Overflow)?, bytes))
    }

    fn read<'u>(
        self,
        signal: &impl Cancellation,
        budget: &mut Budget,
        count: usize,
        units: &'u mut [u16],
    ) -> Result<Input<'u>, JsonModuleError<Infallible>> {
        let (source, decoded) = units.split_at_mut_checked(count).ok_or(Fault::Capacity)?;
        if decoded.len() != count {
            return Err(Fault::Capacity.into());
        }
        for (out, unit) in source.iter_mut().zip(self.source.encode_utf16()) {
            budget
                .spend(signal, Resource::ParseWork, 1)
                .map_err(Stop::fault)?;
            *out = unit;
        }
        let count =
            jillclimb_json::measure(source, || budget.spend(signal, Resource::ParseWork, 1))?;
        Ok(Input {
            source,
            decoded,
            count,
        })
    }

    async fn assemble<H>(
        self,
        host: &H,
        budget: &mut Budget,
        size: usize,
        plan: Plan,
        data: Data<'_>,
    ) -> Result<TopLevel<H::BytecodeBuffer>, JsonModuleError<H::CodeError>>
    where
        H: CodeHost,
    {
        let (mut buffer, mut memory) =
            pin!(jillclimb_image_storage::reserve(host, budget, size)).await?;
        let source = identity(
            self.cache_source(),
            host,
            &mut memory,
            size,
            buffer.as_mut(),
        )
        .map_err(Fault::widen)?;
        let program = pin!(Builder::assemble(
            host,
            AssemblyLayout::current(&mut memory, plan.layout),
            source,
            Self::OPTIONS.into(),
            plan.sections,
            async |budget, builder| {
                data.emit(host, budget, builder)
                    .map_err(JsonModuleError::widen)
            },
        ))
        .await?;
        drop(buffer);
        program.finish_top_level().map_err(Into::into)
    }
}

/// Private parse record and register containing its value during evaluation.
#[derive(Clone, Copy, Default)]
pub struct JsonModuleSlot(Record<u32>);

impl From<Record<u32>> for JsonModuleSlot {
    fn from(record: Record<u32>) -> Self {
        Self(record)
    }
}

impl Slot<u32> for JsonModuleSlot {
    fn parsed_mut(&mut self) -> Option<&mut Record<u32>> {
        Some(&mut self.0)
    }
}

/// Syntax positions are UTF-16 offsets in the original JSON input.
#[derive(Debug, Eq, PartialEq)]
pub enum JsonModuleError<E> {
    Syntax { unit: usize },
    Fault(Fault<E>),
}

impl JsonModuleError<Infallible> {
    const fn widen<E>(self) -> JsonModuleError<E> {
        match self {
            Self::Syntax { unit } => JsonModuleError::Syntax { unit },
            Self::Fault(fault) => JsonModuleError::Fault(fault.widen()),
        }
    }
}

impl<E> From<Fault<E>> for JsonModuleError<E> {
    fn from(error: Fault<E>) -> Self {
        Self::Fault(error)
    }
}

impl<E> From<ParseError<Stop>> for JsonModuleError<E> {
    fn from(error: ParseError<Stop>) -> Self {
        match error {
            ParseError::Syntax(unit) => Self::Syntax { unit },
            ParseError::Capacity => Self::Fault(Fault::Capacity),
            ParseError::Overflow => Self::Fault(Fault::Overflow),
            ParseError::Interrupted(stop) => Self::Fault(stop.fault()),
        }
    }
}

impl<E> fmt::Display for JsonModuleError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax { unit } => write!(f, "invalid JSON module at code unit {unit}"),
            Self::Fault(error) => error.fmt(f),
        }
    }
}

impl<E: Error + 'static> Error for JsonModuleError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Syntax { .. } => None,
            Self::Fault(error) => Some(error),
        }
    }
}

/// Borrow the input exactly once. Synchronous parsing needs cancellation,
/// but need not carry the embedder's storage errors at each work check.
struct Input<'a> {
    source: &'a [u16],
    decoded: &'a mut [u16],
    count: usize,
}

impl<'a> Input<'a> {
    fn parse(
        self,
        signal: &impl Cancellation,
        budget: &mut Budget,
        slots: &'a mut [JsonModuleSlot],
    ) -> Result<(Plan, Data<'a>), JsonModuleError<Infallible>> {
        if slots.len() != self.count {
            return Err(Fault::Capacity.into());
        }
        let parsed = jillclimb_json::parse(self.source, slots, || {
            budget.spend(signal, Resource::ParseWork, 1)
        })?;
        let records = slots.get_mut(..parsed).ok_or(Fault::Capacity)?;
        let plan = Plan::new(signal, budget, records)?;
        let data = Data {
            source: self.source,
            records,
            decoded: self.decoded,
            next_unit: DefaultExport::UNITS,
        };
        Ok((plan, data))
    }
}

struct Plan {
    layout: Layout,
    sections: Sections,
}

impl Plan {
    // The parser emits parents before their children. Assign one value
    // register per live depth. Siblings reuse registers, including the
    // temporary key register immediately after a non-root value.
    fn new(
        signal: &impl Cancellation,
        budget: &mut Budget,
        records: &mut [JsonModuleSlot],
    ) -> Result<Self, Fault<Infallible>> {
        let mut plan = Self {
            layout: Layout {
                registers: 1,
                constants: DefaultExport::CONSTANTS,
                instructions: DefaultExport::INSTRUCTIONS,
            },
            sections: Sections {
                text_units: DefaultExport::UNITS,
                module_entries: DefaultExport::ENTRIES,
                ..Sections::default()
            },
        };
        for index in 0..records.len() {
            budget
                .spend(signal, Resource::CompileWork, 1)
                .map_err(Stop::fault)?;
            let (ancestors, tail) = records.split_at_mut_checked(index).ok_or(Fault::Capacity)?;
            let record = &mut tail.first_mut().ok_or(Fault::Capacity)?.0;
            match record.kind() {
                Kind::Array(_) | Kind::Object => {}
                Kind::Null | Kind::Boolean(_) | Kind::Number => plan.constant(0)?,
                Kind::String(text) => plan.constant(text.units())?,
            }
            plan.layout.instructions = plan
                .layout
                .instructions
                .checked_add(1)
                .ok_or(Fault::Overflow)?;
            let (parent, units) = match record.member() {
                Member::Root => continue,
                Member::Element { parent, .. } => (parent, 0),
                Member::Property { parent, key } => (parent, key.units()),
            };
            let depth = ancestors.get(parent).ok_or(Fault::Capacity)?.0.value;
            record.value = depth.checked_add(1).ok_or(Fault::Overflow)?;
            let width = record.value.checked_add(2).ok_or(Fault::Overflow)?;
            plan.layout.registers = plan.layout.registers.max(width);
            plan.constant(units)?;
            plan.layout.instructions = plan
                .layout
                .instructions
                .checked_add(2)
                .ok_or(Fault::Overflow)?;
        }
        Ok(plan)
    }

    fn constant(&mut self, units: usize) -> Result<(), Fault<Infallible>> {
        let units = u32::try_from(units).map_err(|_| Fault::Overflow)?;
        self.layout.constants = self
            .layout
            .constants
            .checked_add(1)
            .ok_or(Fault::Overflow)?;
        self.sections.text_units = self
            .sections
            .text_units
            .checked_add(units)
            .ok_or(Fault::Overflow)?;
        Ok(())
    }
}

/// Borrow the same storage from syntax checking through issuance. The
/// emitted program retains no parse records, input views or realm objects.
struct Data<'a> {
    source: &'a [u16],
    records: &'a [JsonModuleSlot],
    decoded: &'a mut [u16],
    next_unit: u32,
}

impl Data<'_> {
    fn emit(
        mut self,
        signal: &impl Cancellation,
        budget: &mut Budget,
        builder: &mut impl RecordWrites,
    ) -> Result<(), JsonModuleError<Infallible>> {
        let export = DefaultExport::declare(signal, budget, builder)?;
        for slot in self.records {
            let dst = Register(slot.0.value);
            let op = self.value(signal, budget, builder, &slot.0, dst)?;
            builder.write_instruction(op)?;
            let (parent, key) = match slot.0.member() {
                Member::Root => continue,
                Member::Element { parent, index } => (parent, Constant::Number(f64::from(index))),
                Member::Property { parent, key } => {
                    (parent, self.string(signal, budget, builder, key)?)
                }
            };
            let object = Register(self.records.get(parent).ok_or(Fault::Capacity)?.0.value);
            budget
                .spend(signal, Resource::CompileWork, 3)
                .map_err(Stop::fault)?;
            let constant = builder.write_constant(key)?;
            let key = Register(dst.0.checked_add(1).ok_or(Fault::Overflow)?);
            builder.write_instruction(Instruction::LoadConstant { dst: key, constant })?;
            // Even "__proto__" creates an own data property. Duplicate
            // names replace the value without changing its original position.
            builder.write_instruction(Instruction::DefineProperty {
                object,
                key,
                value: dst,
            })?;
        }
        export.finish(builder, Register(0))?;
        Ok(())
    }

    fn value(
        &mut self,
        signal: &impl Cancellation,
        budget: &mut Budget,
        builder: &mut impl RecordWrites,
        record: &Record<u32>,
        dst: Register,
    ) -> Result<Instruction, JsonModuleError<Infallible>> {
        budget
            .spend(signal, Resource::CompileWork, 1)
            .map_err(Stop::fault)?;
        let value = match record.kind() {
            Kind::Array(_) => return Ok(Instruction::NewArray { dst }),
            Kind::Object => return Ok(Instruction::NewObject { dst }),
            Kind::Null => Constant::Null,
            Kind::Boolean(b) => Constant::Boolean(b),
            Kind::Number => {
                let span = self.source.get(record.span()).ok_or(Fault::Capacity)?;
                let number = jillclimb_number_parse::decimal(span, || {
                    budget.spend(signal, Resource::CompileWork, 1)
                })
                .map_err(Stop::fault)?
                .ok_or_else(|| JsonModuleError::Syntax {
                    unit: record.span().start,
                })?;
                Constant::Number(number)
            }
            Kind::String(text) => self.string(signal, budget, builder, text)?,
        };
        budget
            .spend(signal, Resource::CompileWork, 1)
            .map_err(Stop::fault)?;
        let constant = builder.write_constant(value)?;
        Ok(Instruction::LoadConstant { dst, constant })
    }

    fn string(
        &mut self,
        signal: &impl Cancellation,
        budget: &mut Budget,
        builder: &mut impl RecordWrites,
        text: jillclimb_json::Text,
    ) -> Result<Constant, JsonModuleError<Infallible>> {
        let out = self
            .decoded
            .get_mut(..text.units())
            .ok_or(Fault::Capacity)?;
        text.decode(self.source, out, || {
            budget.spend(signal, Resource::CompileWork, 1)
        })?;
        let start = self.next_unit;
        let len = u32::try_from(out.len()).map_err(|_| Fault::Overflow)?;
        self.next_unit = start.checked_add(len).ok_or(Fault::Overflow)?;
        for &unit in out.iter() {
            budget
                .spend(signal, Resource::CompileWork, 1)
                .map_err(Stop::fault)?;
            builder.write_unit(unit)?;
        }
        Ok(Constant::String(Text { start, len }))
    }
}
