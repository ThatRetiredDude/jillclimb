//! Checked storage boundaries of the source, literal pool and typed tables.
#![no_std]

use core::ops::Range;

use jillclimb_migration::Chain;
use jillclimb_records::{
    CONSTANT_BYTES, ConstantId, FUNCTION_BYTES, Function, FunctionId, FunctionKind,
    INSTRUCTION_BYTES, Instruction, Limbs, MODULE_ENTRY_BYTES, ModuleEntryId, Target, Text,
};
use jillclimb_utf16::SourceEncoding;

/// v24 had writers both before and after the class-scope fix. v25
/// also checks older programs before accepting and re-exporting them.
pub const BYTECODE_VERSION: u32 = 25;
pub const OLDEST_BYTECODE_VERSION: u32 = 18;

const UPGRADES: Chain<Step> = jillclimb_migration::chain!(
    OLDEST_BYTECODE_VERSION,
    BYTECODE_VERSION,
    [
        Step::SourceEncoding,
        Step::Unicode17,
        Step::FoldLiteralAddition,
        Step::ObjectChecks,
        Step::RegExpWork,
        Step::IndexedVerification,
        Step::ClassScopes,
    ]
);

/// Typed cache records and packed images use the same instruction migrations.
/// These steps preserve table indices and every suspended instruction site.
#[derive(Clone, Copy)]
pub struct Upgrade(&'static [Step]);

impl Upgrade {
    pub fn from_version(version: u32) -> Option<Self> {
        Some(Self(UPGRADES.from(version)?))
    }

    pub const fn steps(self) -> usize {
        self.0.len()
    }

    /// v22 changed duplicate capture costs mid-version. The migration
    /// preview wrote v23 before main indexed pattern and module names.
    /// Match one whole writer, never a mix of charges from both.
    pub fn accepts_work(
        self,
        saved: usize,
        current: usize,
        early: Option<usize>,
        late: Option<usize>,
    ) -> bool {
        match self.0.first() {
            Some(
                Step::SourceEncoding
                | Step::Unicode17
                | Step::FoldLiteralAddition
                | Step::ObjectChecks,
            ) => early == Some(saved),
            Some(Step::RegExpWork) => early == Some(saved) || late == Some(saved),
            Some(Step::IndexedVerification) => late == Some(saved) || saved == current,
            Some(Step::ClassScopes) | None => saved == current,
        }
    }

    pub fn legacy_costs(self) -> bool {
        self.0.contains(&Step::IndexedVerification)
    }

    pub fn legacy_classes(self) -> bool {
        self.0.contains(&Step::ClassScopes)
    }

    pub fn source_encoding(self, marked: bool) -> Option<SourceEncoding> {
        // The high bit was padding in v18, not permission to reinterpret UTF-8.
        if !marked {
            return Some(SourceEncoding::Utf8);
        }
        for step in self.0 {
            if matches!(step, Step::SourceEncoding) {
                return None;
            }
        }
        Some(SourceEncoding::Surrogates)
    }

    /// An old Class record can describe either constructor. Preserve its
    /// tag here until the complete body is available for class migration.
    pub fn function(self, function: Function) -> Option<Function> {
        if self.0.contains(&Step::IndexedVerification) && function.kind == FunctionKind::DefaultBase
        {
            return None;
        }
        Some(function)
    }

    pub fn instruction(self, mut instruction: Instruction) -> Option<Instruction> {
        for step in self.0 {
            instruction = match step {
                // Changes to headers, compilation and verifier costs don't
                // move instruction sites in an already compiled program.
                Step::SourceEncoding
                | Step::Unicode17
                | Step::FoldLiteralAddition
                | Step::RegExpWork
                | Step::IndexedVerification
                | Step::ClassScopes => instruction,
                Step::ObjectChecks => instruction.upgrade_from_v21()?,
            };
        }
        Some(instruction)
    }
}

#[derive(PartialEq)]
enum Step {
    SourceEncoding,
    Unicode17,
    FoldLiteralAddition,
    ObjectChecks,
    RegExpWork,
    IndexedVerification,
    ClassScopes,
}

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

impl Goal {
    pub const fn top_level(self) -> Option<TopLevelGoal> {
        match self {
            Self::Script => Some(TopLevelGoal::Script),
            Self::Module => Some(TopLevelGoal::Module),
            Self::Eval => None,
        }
    }
}

/// Eval inherits a caller environment. Only scripts and modules can
/// be compiled, cached or entered directly by the embedder.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TopLevelOptions {
    pub goal: TopLevelGoal,
    pub strict: bool,
}

impl From<TopLevelOptions> for CompileOptions {
    fn from(options: TopLevelOptions) -> Self {
        Self {
            goal: options.goal.into(),
            strict: options.strict,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TopLevelGoal {
    #[default]
    Script,
    Module,
}

impl From<TopLevelGoal> for Goal {
    fn from(goal: TopLevelGoal) -> Self {
        match goal {
            TopLevelGoal::Script => Self::Script,
            TopLevelGoal::Module => Self::Module,
        }
    }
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

/// Counts and lengths cannot change independently of their derived offsets.
/// Source encoding and verifier work do not affect the placement of records.
#[derive(Clone, Copy)]
pub struct Image {
    layout: Layout,
    sections: Sections,
    source: usize,
    pub encoding: SourceEncoding,
    constants: usize,
    code: usize,
    bytes: usize,
    work: usize,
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
            encoding: SourceEncoding::Utf8,
            sections,
            constants: pool_end,
            code,
            bytes,
            work,
        })
    }

    /// Includes at least the fixed traversal charge derived from the layout.
    pub const fn work(&self) -> usize {
        self.work
    }

    /// Record additional traversal without discounting the admitted tables.
    pub fn add_work(&mut self, additional: usize) -> Option<()> {
        self.work = self.work.checked_add(additional)?;
        Some(())
    }

    pub const fn layout(&self) -> Layout {
        self.layout
    }

    pub const fn sections(&self) -> Sections {
        self.sections
    }

    pub const fn source(&self) -> usize {
        self.source
    }

    pub const fn bytes(&self) -> usize {
        self.bytes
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
            && !matches!(
                (goal, self.encoding),
                (Goal::Module, SourceEncoding::Surrogates)
            )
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

    // Derive the less frequently used boundaries from the checked counts.
    // This leaves room for the bytecode location without enlarging programs.
    pub fn constants(&self) -> Option<Range<usize>> {
        Some(self.constants..self.function_start()?)
    }

    pub fn functions(&self) -> Option<Range<usize>> {
        Some(self.function_start()?..self.entry_start()?)
    }

    fn function_start(&self) -> Option<usize> {
        let count = usize::try_from(self.layout.constants).ok()?;
        self.constants
            .checked_add(count.checked_mul(CONSTANT_BYTES)?)
    }

    fn entry_start(&self) -> Option<usize> {
        let count = usize::try_from(self.sections.module_entries).ok()?;
        self.code
            .checked_sub(count.checked_mul(MODULE_ENTRY_BYTES)?)
    }

    pub const fn instructions(&self) -> Range<usize> {
        self.code..self.bytes
    }

    pub fn constant(&self, id: ConstantId) -> Option<Range<usize>> {
        slot(self.constants, CONSTANT_BYTES, id.0, self.layout.constants)
    }

    pub fn function(&self, id: FunctionId) -> Option<Range<usize>> {
        slot(
            self.function_start()?,
            FUNCTION_BYTES,
            id.0,
            self.sections.functions,
        )
    }

    pub fn module_entry(&self, id: ModuleEntryId) -> Option<Range<usize>> {
        slot(
            self.entry_start()?,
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
