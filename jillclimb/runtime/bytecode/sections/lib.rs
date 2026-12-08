//! Checked storage boundaries of the source, literal pool and typed tables.
#![no_std]

use core::ops::Range;

use jillclimb_code_history::Upgrade;
use jillclimb_records::{
    CONSTANT_BYTES, ConstantId, FUNCTION_BYTES, FunctionId, INSTRUCTION_BYTES, Limbs,
    MODULE_ENTRY_BYTES, ModuleEntryId, Target, Text,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CompileOptions {
    pub goal: Goal,
    pub strict: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Goal {
    #[default]
    Script,
    Module,
    /// Retained guest-compiled code. Only dynamic invocation can enter
    /// its script region with an inherited lexical environment.
    Eval,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Layout {
    pub registers: u32,
    pub constants: u32,
    pub instructions: u32,
}

impl Layout {
    pub fn byte_len(self, source_bytes: usize, sections: Sections) -> Option<usize> {
        Some(Image::new(source_bytes, self, sections)?.bytes)
    }

    /// One unit per header or typed record on each forward edge. Source
    /// and pool bytes retain their representation and are charged once
    /// when copied and checked.
    pub fn migration_work(self, sections: Sections, upgrade: Upgrade) -> Option<usize> {
        let mut count = 1usize;
        for records in [
            self.constants,
            sections.functions,
            sections.module_entries,
            self.instructions,
        ] {
            count = count.checked_add(usize::try_from(records).ok()?)?;
        }
        count.checked_mul(upgrade.steps().len())
    }

    /// Invalid section counts cannot describe an executable program.
    /// Successful preflight still requires verification of the payload.
    pub fn minimum_work(self, sections: Sections, goal: Goal) -> Option<usize> {
        let image = Image::new(0, self, sections)?;
        image.valid_for(goal).then_some(image.work)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Sections {
    pub text_units: u32,
    pub functions: u32,
    pub module_entries: u32,
}

/// Checked section boundaries. The VM never reads pointers from the image.
#[derive(Clone, Copy)]
pub struct Image {
    pub layout: Layout,
    pub sections: Sections,
    pub source: usize,
    constants: usize,
    functions: usize,
    module_entries: usize,
    code: usize,
    pub bytes: usize,
    pub work: usize,
}

impl Image {
    pub fn new(source: usize, layout: Layout, sections: Sections) -> Option<Self> {
        let constants = usize::try_from(layout.constants).ok()?;
        let instructions = usize::try_from(layout.instructions).ok()?;
        let registers = usize::try_from(layout.registers).ok()?;
        let functions = usize::try_from(sections.functions).ok()?;
        let text_len = usize::try_from(sections.text_units).ok()?;
        let pool_end = source.checked_add(text_len.checked_mul(2)?)?;
        let constants_end = pool_end.checked_add(constants.checked_mul(CONSTANT_BYTES)?)?;
        let entries = usize::try_from(sections.module_entries).ok()?;
        let module_entries = constants_end.checked_add(functions.checked_mul(FUNCTION_BYTES)?)?;
        let code = module_entries.checked_add(entries.checked_mul(MODULE_ENTRY_BYTES)?)?;
        let bytes = code.checked_add(instructions.checked_mul(INSTRUCTION_BYTES)?)?;
        let work = registers
            .checked_add(functions)?
            .checked_add(entries)?
            .checked_add(text_len)?
            .checked_add(constants)?
            .checked_add(instructions)?;
        Some(Self {
            layout,
            source,
            sections,
            constants: pool_end,
            functions: constants_end,
            module_entries,
            code,
            bytes,
            work,
        })
    }

    /// A slot from this image is meaningful only in the full admitted view.
    pub const fn view<'a>(&self, bytes: &'a [u8]) -> Option<&'a [u8]> {
        if bytes.len() != self.bytes {
            return None;
        }
        Some(bytes)
    }

    pub fn view_mut<'a>(&self, bytes: &'a mut [u8]) -> Option<&'a mut [u8]> {
        self.view(bytes)?;
        Some(bytes)
    }

    /// A program has a nonempty entry region and one region per function.
    pub const fn valid_for(&self, goal: Goal) -> bool {
        self.layout.registers != 0
            && self.sections.functions < self.layout.instructions
            && (self.sections.module_entries == 0 || matches!(goal, Goal::Module))
    }

    pub fn text(&self, text: Text) -> Option<Range<usize>> {
        let end = text.start.checked_add(text.len)?;
        if end > self.sections.text_units {
            return None;
        }
        let offset = |pos| {
            self.source
                .checked_add(usize::try_from(pos).ok()?.checked_mul(2)?)
        };
        Some(offset(text.start)?..offset(end)?)
    }

    pub fn limbs(&self, limbs: Limbs) -> Option<Range<usize>> {
        self.text(Text {
            start: limbs.start,
            len: limbs.len.checked_mul(2)?,
        })
    }

    pub const fn constants(&self) -> Range<usize> {
        self.constants..self.functions
    }

    pub const fn functions(&self) -> Range<usize> {
        self.functions..self.module_entries
    }

    pub const fn instructions(&self) -> Range<usize> {
        self.code..self.bytes
    }

    pub fn constant(&self, id: ConstantId) -> Option<Range<usize>> {
        slot(self.constants, CONSTANT_BYTES, id.0, self.layout.constants)
    }

    pub fn function(&self, id: FunctionId) -> Option<Range<usize>> {
        slot(
            self.functions,
            FUNCTION_BYTES,
            id.0,
            self.sections.functions,
        )
    }

    pub fn module_entry(&self, id: ModuleEntryId) -> Option<Range<usize>> {
        slot(
            self.module_entries,
            MODULE_ENTRY_BYTES,
            id.0,
            self.sections.module_entries,
        )
    }

    pub fn instruction(&self, target: Target) -> Option<Range<usize>> {
        slot(
            self.code,
            INSTRUCTION_BYTES,
            target.0,
            self.layout.instructions,
        )
    }
}

fn slot(base: usize, width: usize, index: u32, count: u32) -> Option<Range<usize>> {
    if index >= count {
        return None;
    }
    let offset = usize::try_from(index).ok()?.checked_mul(width)?;
    let start = base.checked_add(offset)?;
    Some(start..start.checked_add(width)?)
}
