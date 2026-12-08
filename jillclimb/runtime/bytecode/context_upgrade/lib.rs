//! Recover historical binding roles from the surrounding instructions.
//! Reject early scripts that lost the global declaration kind.
#![no_std]

use core::ops::Range;

use jillclimb_code_history::{CodeMigrationError, CodeRecord, ImageEpoch, Step, Upgrade};
use jillclimb_policy::{Budget, Fault, Host, Resource, Stop};
use jillclimb_records::{
    Constant, ConstantId, Declaration, Encoding, Function, FunctionId, FunctionKind,
    INSTRUCTION_BYTES, Instruction, Register,
};
use jillclimb_sections::{CompileOptions, Goal, Image};

const STEP: Step = Step::ScriptScopes;
const MALFORMED: CodeMigrationError = STEP.malformed(CodeRecord::Instruction);
const INCOMPATIBLE: CodeMigrationError = STEP.incompatible(CodeRecord::Instruction);

struct Context<'a, H> {
    step: Step,
    host: &'a H,
    budget: &'a mut Budget,
    image: &'a Image,
    metadata: &'a [u8],
    code: &'a mut [[u8; INSTRUCTION_BYTES]],
}

impl<'a, H: Host> Context<'a, H> {
    /// Poll through the caller's existing verification budget.
    fn work(&mut self, units: usize) -> Result<(), Stop> {
        self.budget.spend(self.host, Resource::VerifyWork, units)
    }

    fn read(&self, index: usize) -> Result<Instruction, CodeMigrationError> {
        let invalid = self.step.malformed(CodeRecord::Instruction);
        Instruction::decode(self.code.get(index).ok_or(invalid)?).ok_or(invalid)
    }

    fn write(&mut self, index: usize, op: Instruction) -> Result<(), CodeMigrationError> {
        let invalid = self.step.malformed(CodeRecord::Instruction);
        op.encode(self.code.get_mut(index).ok_or(invalid)?)
            .ok_or(invalid)
    }

    /// Recheck that the instruction still stores a named binding.
    fn declared_store(&self, index: usize) -> Result<NameStore, CodeMigrationError> {
        let invalid = self.step.incompatible(CodeRecord::Instruction);
        NameStore::parse(self.read(index)?).ok_or(invalid)
    }

    fn function(&self, id: FunctionId) -> Result<Function, CodeMigrationError> {
        let invalid = self.step.malformed(CodeRecord::Function);
        let slot = self.image.function(id).ok_or(invalid)?;
        Function::decode(self.metadata.get(slot).ok_or(invalid)?).ok_or(invalid)
    }

    fn name(&self, id: ConstantId) -> Result<&'a [u8], CodeMigrationError> {
        let invalid = self.step.malformed(CodeRecord::Constant);
        let slot = self.image.constant(id).ok_or(invalid)?;
        let Some(Constant::String(text)) =
            Constant::decode(self.metadata.get(slot).ok_or(invalid)?)
        else {
            return Err(invalid);
        };
        self.metadata
            .get(self.image.text(text).ok_or(invalid)?)
            .ok_or(invalid)
    }

    /// The old compiler could give the same name two different constants.
    /// Compare the UTF-16 units without normalization or allocation.
    fn equal_names(&mut self, declaration: ConstantId, store: ConstantId) -> Result<bool, Cause> {
        let left = self.name(declaration)?;
        let right = self.name(store)?;
        if left.len() != right.len() {
            return Ok(false);
        }
        self.work(left.as_chunks::<2>().0.len())?;
        for (a, b) in left.chunks(256).zip(right.chunks(256)) {
            self.work(0)?;
            if a != b {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Before the global function tag, both a hoist and a variable
    /// initializer could start with this exact pair, even with identical
    /// name constants and source offsets. Only hoists perform the global
    /// declaration check. Do not choose one behavior from these records.
    fn reject_ambiguous(&mut self, options: CompileOptions) -> Result<(), Cause> {
        if options.goal == Goal::Module {
            return Ok(());
        }
        let mut prefix = 0;
        let mut has_var = false;
        while prefix < self.code.len() {
            self.work(0)?;
            let Instruction::Declare { kind, .. } = self.read(prefix)? else {
                break;
            };
            if kind == Declaration::GlobalFunction {
                // This writer marked hoists. ScriptScopes checks each pair.
                return Ok(());
            }
            has_var |= kind == Declaration::Var;
            prefix = prefix.checked_add(1).ok_or(Stop::Overflow)?;
        }
        if !has_var {
            return Ok(());
        }
        let Instruction::Closure { dst, function } = self.read(prefix)? else {
            return Ok(());
        };
        let at = prefix.checked_add(1).ok_or(Stop::Overflow)?;
        let Some(store) = NameStore::parse(self.read(at)?) else {
            return Ok(());
        };
        let info = self.function(function)?;
        if store.src != dst || info.name != Some(store.name) || !declaration_kind(info.kind) {
            return Ok(());
        }
        for index in 0..prefix {
            self.work(0)?;
            if let Instruction::Declare {
                name,
                kind: Declaration::Var,
            } = self.read(index)?
                && self.equal_names(name, store.name)?
            {
                return Err(self.step.incompatible(CodeRecord::Instruction).into());
            }
        }
        Ok(())
    }

    /// Through bytecode 6, even strict simple parameters used sloppy
    /// stores. Process disjoint function regions, never the script.
    fn strict_parameters(&mut self) -> Result<(), Cause> {
        let mut end = self.code.len();
        for id in (0..self.image.sections.functions).rev() {
            self.work(1)?;
            let function = self.function(FunctionId(id))?;
            let start = usize::try_from(function.entry.0).map_err(|_| Stop::Overflow)?;
            if start == 0 || start >= end {
                return Err(self.step.malformed(CodeRecord::Function).into());
            }
            if function.strict && function.length != 0 {
                let region = start..end;
                // At most one full pass for admission plus the pair rewrites.
                self.work(region.len().checked_mul(2).ok_or(Stop::Overflow)?)?;
                self.parameters(function, region)?;
            }
            end = start;
        }
        Ok(())
    }

    /// Recognize only the old emitter's complete simple-list prologue.
    /// Field execution precedes parameters in a base constructor. The
    /// implicit arguments object, if present, is initialized before them.
    fn parameters(&mut self, function: Function, region: Range<usize>) -> Result<(), Cause> {
        let bad = self.step.incompatible(CodeRecord::Instruction);
        let mut first = region.start;
        let mut op = self.read(first)?;
        while let Instruction::RunField { index } = op {
            self.work(0)?;
            if function.kind != FunctionKind::Class
                || first.checked_sub(region.start) != usize::try_from(index).ok()
            {
                return Err(bad.into());
            }
            first = first.checked_add(1).ok_or(Stop::Overflow)?;
            if first >= region.end {
                return Err(bad.into());
            }
            op = self.read(first)?;
        }
        if !matches!(
            op,
            Instruction::Declare {
                kind: Declaration::Var,
                ..
            }
        ) {
            // Patterns, defaults and rest parameters initialize lexical
            // bindings. They have no obsolete simple-parameter selectors.
            return Ok(());
        }
        let count = usize::try_from(function.length).map_err(|_| Stop::Overflow)?;
        let after = first.checked_add(count).ok_or(Stop::Overflow)?;
        if after >= region.end {
            return Err(bad.into());
        }
        let arrow = function.kind.is_arrow();
        let pairs = self.skip_arguments(after, region.end, arrow)?;
        let body = pairs
            .checked_add(count.checked_mul(2).ok_or(Stop::Overflow)?)
            .ok_or(Stop::Overflow)?;
        if body >= region.end {
            return Err(bad.into());
        }
        self.check_parameter_body(body, region.end, arrow)?;

        // The writer declared names from right to left, then received
        // arguments in source order. Match the exact ID and register.
        let mut at = pairs;
        for (argument, slot) in (0..function.length).zip((first..after).rev()) {
            self.work(0)?;
            let Instruction::Declare {
                name,
                kind: Declaration::Var,
            } = self.read(slot)?
            else {
                return Err(bad.into());
            };
            let store = self.declared_store(at.checked_add(1).ok_or(Stop::Overflow)?)?;
            if self.read(at)?
                != (Instruction::Argument {
                    dst: Register(0),
                    index: argument,
                })
                || store.src != Register(0)
                || store.name != name
                || store.strict
            {
                return Err(bad.into());
            }
            at = at.checked_add(2).ok_or(Stop::Overflow)?;
        }
        for pair in (pairs..body).step_by(2) {
            self.work(0)?;
            let at = pair.checked_add(1).ok_or(Stop::Overflow)?;
            let store = self.declared_store(at)?;
            self.write(
                at,
                Instruction::StoreName {
                    name: store.name,
                    src: store.src,
                    strict: true,
                },
            )?;
        }
        Ok(())
    }

    /// Strict simple lists can have exactly one implicit, unmapped binding.
    fn skip_arguments(&mut self, after: usize, end: usize, arrow: bool) -> Result<usize, Cause> {
        let bad = self.step.incompatible(CodeRecord::Instruction);
        if let Instruction::Declare {
            name,
            kind: Declaration::Const,
        } = self.read(after)?
        {
            let pairs = after.checked_add(3).ok_or(Stop::Overflow)?;
            if pairs >= end || arrow {
                return Err(bad.into());
            }
            let binding = "arguments";
            self.work(binding.len())?;
            let units = self.name(name)?.as_chunks::<2>().0;
            let text = units.iter().map(|word| u16::from_le_bytes(*word));
            if units.len() != binding.len() || !text.eq(binding.encode_utf16()) {
                return Err(self.step.incompatible(CodeRecord::Constant).into());
            }
            if self.read(after.checked_add(1).ok_or(Stop::Overflow)?)?
                != (Instruction::Arguments {
                    dst: Register(0),
                    mapped: false,
                })
                || self.read(after.checked_add(2).ok_or(Stop::Overflow)?)?
                    != (Instruction::Initialize {
                        name,
                        src: Register(0),
                    })
            {
                return Err(bad.into());
            }
            Ok(pairs)
        } else {
            Ok(after)
        }
    }

    /// Only arrow expressions can omit the body marker. Keep every
    /// branch, handler and generator return outside the parameter stores.
    fn check_parameter_body(&mut self, body: usize, end: usize, arrow: bool) -> Result<(), Cause> {
        let bad = self.step.incompatible(CodeRecord::Instruction);
        for index in body..end {
            self.work(0)?;
            let instruction = self.read(index)?;
            if index == body {
                let valid = if let Instruction::EnterBody {
                    parameter_expressions,
                } = instruction
                {
                    !parameter_expressions
                } else {
                    arrow
                };
                if !valid {
                    return Err(bad.into());
                }
            }
            if let Instruction::Jump { target }
            | Instruction::Branch { target, .. }
            | Instruction::Handler { target, .. }
            | Instruction::Yield {
                returned: target, ..
            }
            | Instruction::YieldResult {
                returned: target, ..
            } = instruction
                && usize::try_from(target.0).map_err(|_| Stop::Overflow)? < body
            {
                return Err(bad.into());
            }
        }
        Ok(())
    }

    fn inspect(&mut self, options: CompileOptions) -> Result<Option<Hoists>, Cause> {
        let mut prefix = 0;
        let mut first = None;
        let mut last = 0;
        for index in 0..self.code.len() {
            self.work(0)?;
            let op = self.read(index)?;
            if matches!(
                op,
                Instruction::EnterCatchScope | Instruction::StoreScriptFunction { .. }
            ) {
                return Err(INCOMPATIBLE.into());
            }
            if let Instruction::Declare { kind, .. } = op {
                if kind == Declaration::GlobalFunction {
                    if options.goal == Goal::Module || prefix != index {
                        return Err(INCOMPATIBLE.into());
                    }
                    first.get_or_insert(index);
                    last = index.checked_add(1).ok_or(Stop::Overflow)?;
                }
                if prefix == index {
                    prefix = index.checked_add(1).ok_or(Stop::Overflow)?;
                }
            }
            if let Instruction::Handler { target, .. } = op {
                let at = usize::try_from(target.0).map_err(|_| Stop::Overflow)?;
                if at <= index {
                    return Err(MALFORMED.into());
                }
                if self.read(at)? == Instruction::EnterScope {
                    let previous = self.read(at.checked_sub(1).ok_or(MALFORMED)?)?;
                    if !matches!(previous, Instruction::Jump { target: skip } if skip.0 > target.0)
                    {
                        return Err(INCOMPATIBLE.into());
                    }
                }
            }
        }
        let Some(first) = first else { return Ok(None) };
        let end =
            usize::try_from(self.function(FunctionId(0))?.entry.0).map_err(|_| Stop::Overflow)?;
        let mut next = prefix;
        for index in first..last {
            self.work(0)?;
            let Instruction::Declare { name, kind } = self.read(index)? else {
                return Err(MALFORMED.into());
            };
            if matches!(kind, Declaration::Let | Declaration::Const) {
                continue;
            }
            if kind != Declaration::GlobalFunction {
                return Err(INCOMPATIBLE.into());
            }
            let closure = self.read(next)?;
            let store = self.declared_store(next.checked_add(1).ok_or(Stop::Overflow)?)?;
            next = next.checked_add(2).ok_or(Stop::Overflow)?;
            let Instruction::Closure { dst, function } = closure else {
                return Err(INCOMPATIBLE.into());
            };
            if next >= end || store.src != dst || (options.strict && !store.strict) {
                return Err(INCOMPATIBLE.into());
            }
            let info = self.function(function)?;
            if !declaration_kind(info.kind)
                || info.name != Some(store.name)
                || info.strict != store.strict
            {
                return Err(STEP.incompatible(CodeRecord::Function).into());
            }
            if !self.equal_names(name, store.name)? {
                return Err(STEP.incompatible(CodeRecord::Constant).into());
            }
        }
        Ok(Some(Hoists {
            declarations: first..last,
            closures: prefix,
        }))
    }

    /// This prefix contains only declarations. Ordinary branch targets and
    /// function entries must remain outside it. Preserve the order of both
    /// lexical and variable bindings, which are instantiated separately.
    fn group_functions(&mut self, hoists: Hoists) -> Result<(), Cause> {
        let first = hoists.declarations.start;
        let mut end = hoists.declarations.end;
        for index in hoists.declarations.rev() {
            self.work(0)?;
            let op = self.read(index)?;
            if !matches!(
                op,
                Instruction::Declare {
                    kind: Declaration::GlobalFunction,
                    ..
                }
            ) {
                end = end.checked_sub(1).ok_or(MALFORMED)?;
                self.write(end, op)?;
            }
        }
        // The verified pairs still hold every function name in source order.
        let mut next = hoists.closures;
        for index in first..end {
            self.work(0)?;
            let store = next.checked_add(1).ok_or(Stop::Overflow)?;
            let NameStore { name, src, .. } = self.declared_store(store)?;
            self.write(
                index,
                Instruction::Declare {
                    name,
                    kind: Declaration::GlobalFunction,
                },
            )?;
            self.write(store, Instruction::StoreScriptFunction { name, src })?;
            next = next.checked_add(2).ok_or(Stop::Overflow)?;
        }
        Ok(())
    }

    /// Unbound catches and finally clauses load a constant at the target.
    /// A scope later in those handlers remains an ordinary lexical block.
    fn catches(&mut self) -> Result<(), Cause> {
        for index in 0..self.code.len() {
            self.work(0)?;
            if let Instruction::Handler { target, .. } = self.read(index)? {
                let at = usize::try_from(target.0).map_err(|_| Stop::Overflow)?;
                let op = self.read(at)?;
                if op == Instruction::EnterCatchScope {
                    return Err(INCOMPATIBLE.into());
                }
                if op == Instruction::EnterScope {
                    self.write(at, Instruction::EnterCatchScope)?;
                }
            }
        }
        Ok(())
    }
}

/// Operands from one decoded record. Its enclosing declarations and
/// preceding instruction determine whether it initializes a binding.
struct NameStore {
    name: ConstantId,
    src: Register,
    strict: bool,
}

impl NameStore {
    const fn parse(op: Instruction) -> Option<Self> {
        let Instruction::StoreName { name, src, strict } = op else {
            return None;
        };
        Some(Self { name, src, strict })
    }
}

struct Hoists {
    declarations: Range<usize>,
    closures: usize,
}

#[derive(Clone, Copy)]
enum Edge {
    EarlyScript,
    StrictParameters,
    ScriptScopes,
}

// A scan cannot receive host errors. Widen once so large embedder error
// types stay out of the per-record and per-code-unit paths.
enum Cause {
    Code(CodeMigrationError),
    Budget(Stop),
    Capacity,
}

impl Cause {
    fn widen<F, E>(self) -> E
    where
        E: From<Fault<F>> + From<CodeMigrationError>,
    {
        match self {
            Self::Code(error) => error.into(),
            Self::Budget(stop) => stop.fault().into(),
            Self::Capacity => Fault::Capacity.into(),
        }
    }
}

impl From<CodeMigrationError> for Cause {
    fn from(error: CodeMigrationError) -> Self {
        Self::Code(error)
    }
}

impl From<Stop> for Cause {
    fn from(stop: Stop) -> Self {
        Self::Budget(stop)
    }
}

const fn declaration_kind(kind: FunctionKind) -> bool {
    matches!(
        kind,
        FunctionKind::Normal
            | FunctionKind::Async
            | FunctionKind::Generator
            | FunctionKind::AsyncGenerator
    )
}

/// Apply the contextual steps in the admitted path to one unpublished view.
/// The header selects an epoch only from the trusted checkpoint. The import
/// pays for these scans separately from the program's verification cost.
pub fn migrate<H, E>(
    host: &H,
    budget: &mut Budget,
    image: &Image,
    options: CompileOptions,
    bytes: &mut [u8],
    path: Upgrade,
    epoch: Option<ImageEpoch>,
) -> Result<(), E>
where
    H: Host,
    E: From<Fault<H::Error>> + From<CodeMigrationError>,
{
    // Keep both the host and codec errors out of intermediate results.
    for (edge, required) in [
        (Edge::EarlyScript, path.uncertain_declarations(epoch)),
        (
            Edge::StrictParameters,
            image.sections.functions != 0 && path.steps().contains(&Step::StrictAssignments),
        ),
        (Edge::ScriptScopes, path.steps().contains(&STEP)),
    ] {
        if required && let Err(error) = upgrade(host, budget, image, options, bytes, edge) {
            return Err(error.widen());
        }
    }
    Ok(())
}

fn upgrade<H>(
    host: &H,
    budget: &mut Budget,
    image: &Image,
    options: CompileOptions,
    bytes: &mut [u8],
    edge: Edge,
) -> Result<(), Cause>
where
    H: Host,
{
    // Cover fixed scans and paired lookups. Charge variable-length
    // comparisons separately before reading the text.
    let (step, scans) = match edge {
        Edge::EarlyScript => (Step::References, 2),
        // Pay for individual functions and scanned regions instead.
        Edge::StrictParameters => (Step::StrictAssignments, 0),
        Edge::ScriptScopes => (STEP, 6),
    };
    let invalid = step.malformed(CodeRecord::Instruction);
    budget.spend(host, Resource::VerifyWork, 0)?;
    let bytes = image.view_mut(bytes).ok_or(Cause::Capacity)?;
    let (metadata, code) = bytes
        .split_at_mut_checked(image.instructions().start)
        .ok_or(invalid)?;
    let (code, []) = code.as_chunks_mut::<INSTRUCTION_BYTES>() else {
        return Err(invalid.into());
    };
    if u32::try_from(code.len()).ok() != Some(image.layout.instructions) {
        return Err(invalid.into());
    }
    let work = code.len().checked_mul(scans).ok_or(Stop::Overflow)?;
    let mut context = Context {
        step,
        host,
        budget,
        image,
        metadata,
        code,
    };
    context.work(work)?;
    match edge {
        Edge::EarlyScript => context.reject_ambiguous(options)?,
        Edge::StrictParameters => context.strict_parameters()?,
        Edge::ScriptScopes => {
            if let Some(hoists) = context.inspect(options)? {
                context.group_functions(hoists)?;
            }
            context.catches()?;
        }
    }
    context.work(0)?;
    Ok(())
}
