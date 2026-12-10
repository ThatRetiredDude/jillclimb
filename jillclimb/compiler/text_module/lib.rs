//! Lower inert UTF-8 text to a module with one mutable default export.
#![no_std]

use core::convert::Infallible;
use core::iter::once;
use core::pin::pin;

use jillclimb_bytecode::{
    Builder, CodeHost, CompileOptions, Constant, Goal, Instruction, Layout, Program, Register,
    Sections, Text,
};
use jillclimb_default_export::{DefaultExport, identity};
use jillclimb_patches::RecordWrites;
use jillclimb_policy::{Budget, Cancellation, Fault, Policy, Resource, Stop};

const PREFIX: &str = "var $=\"";
const SUFFIX: &str = "\";export{$ as default};";
const LAYOUT: Layout = Layout {
    registers: 1,
    constants: DefaultExport::CONSTANTS + 1,
    instructions: DefaultExport::INSTRUCTIONS + 1,
};

/// Text obtained by the embedder with an explicit grant for this module type.
/// Construction performs no I/O, parses no JavaScript and grants no authority.
#[derive(Clone, Copy)]
pub struct TextModule<'a> {
    text: &'a str,
}

impl<'a> TextModule<'a> {
    pub const OPTIONS: CompileOptions = CompileOptions {
        goal: Goal::Module,
        strict: true,
    };

    pub const fn new(text: &'a str) -> Self {
        Self { text }
    }

    /// Source identity for cache lookups. Even when the text itself is valid
    /// JavaScript, its key describes only a module exporting a string literal.
    /// The embedder must authenticate the cache entry and its module type.
    pub fn cache_source(self) -> impl Iterator<Item = char> + 'a {
        let literal = self.text.chars().flat_map(|ch| match escape(ch) {
            Some(code) => once('\\').chain(Some(code)),
            None => once(ch).chain(None),
        });
        PREFIX.chars().chain(literal).chain(SUFFIX.chars())
    }

    /// Build a verified, reusable module. `ParseWork` covers the full cache
    /// identity. The input contributes only UTF-16 literal units to the code.
    pub async fn compile<H>(
        self,
        host: &H,
        policy: &Policy,
    ) -> Result<Program<H::BytecodeBuffer>, Fault<H::CodeError>>
    where
        H: CodeHost,
    {
        let mut budget = Budget::new(policy);
        let sections = self.measure(host, &mut budget).map_err(Fault::widen)?;
        let size = budget.used(Resource::ParseWork);
        let (mut buffer, mut memory) =
            pin!(jillclimb_image_storage::reserve(host, &mut budget, size)).await?;
        let source = identity(
            self.cache_source(),
            host,
            &mut memory,
            size,
            buffer.as_mut(),
        )
        .map_err(Fault::widen)?;
        let (mut builder, mut code) = pin!(Builder::with_sections(
            host,
            &mut memory,
            source,
            Self::OPTIONS,
            LAYOUT,
            sections,
        ))
        .await?;
        self.emit(host, &mut code, &mut builder, sections.text_units)
            .map_err(Fault::widen)?;
        let program = pin!(builder.finish(host, &mut code)).await?;
        code.keep();
        drop(buffer);
        drop(memory);
        budget.poll(host).map_err(Stop::fault)?;
        Ok(program)
    }

    fn measure(
        self,
        signal: &impl Cancellation,
        budget: &mut Budget,
    ) -> Result<Sections, Fault<Infallible>> {
        let bytes = self
            .text
            .len()
            .checked_add(PREFIX.len())
            .and_then(|len| len.checked_add(SUFFIX.len()))
            .ok_or(Fault::Overflow)?;
        budget
            .spend(signal, Resource::ParseWork, bytes)
            .map_err(Stop::fault)?;
        // Reserve the two name strings before the literal.
        let mut units = usize::try_from(DefaultExport::UNITS).map_err(|_| Fault::Overflow)?;
        for ch in self.text.chars() {
            budget
                .spend(signal, Resource::CompileWork, 1)
                .map_err(Stop::fault)?;
            if escape(ch).is_some() {
                budget
                    .spend(signal, Resource::ParseWork, 1)
                    .map_err(Stop::fault)?;
            }
            units = units.checked_add(ch.len_utf16()).ok_or(Fault::Overflow)?;
        }
        Ok(Sections {
            text_units: u32::try_from(units).map_err(|_| Fault::Overflow)?,
            module_entries: DefaultExport::ENTRIES,
            ..Sections::default()
        })
    }

    fn emit(
        self,
        signal: &impl Cancellation,
        budget: &mut Budget,
        builder: &mut impl RecordWrites,
        units: u32,
    ) -> Result<(), Fault<Infallible>> {
        let export = DefaultExport::declare(signal, budget, builder)?;
        for unit in self.text.encode_utf16() {
            budget
                .spend(signal, Resource::CompileWork, 1)
                .map_err(Stop::fault)?;
            builder.write_unit(unit)?;
        }
        // One literal constant and its load instruction.
        budget
            .spend(signal, Resource::CompileWork, 2)
            .map_err(Stop::fault)?;
        let literal = builder.write_constant(Constant::String(Text {
            start: DefaultExport::UNITS,
            len: units
                .checked_sub(DefaultExport::UNITS)
                .ok_or(Fault::Overflow)?,
        }))?;
        let dst = Register(0);
        builder.write_instruction(Instruction::LoadConstant {
            dst,
            constant: literal,
        })?;
        export.finish(builder, dst)
    }
}

const fn escape(ch: char) -> Option<char> {
    match ch {
        '"' | '\\' => Some(ch),
        '\n' => Some('n'),
        '\r' => Some('r'),
        _ => None,
    }
}
