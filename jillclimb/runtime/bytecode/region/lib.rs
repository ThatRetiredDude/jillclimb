//! Structural constraints local to one script or function body.
#![no_std]

use jillclimb_errors::BytecodeError;
use jillclimb_records::{
    CallKind, Declaration, Encoding, Function, FunctionKind, INSTRUCTION_BYTES, Instruction,
    Register, Target,
};
use jillclimb_sections::{CompileOptions, Goal};

/// Every instruction lookup is clipped to one independent lexical region.
/// Branch targets remain absolute ordinals in the containing program.
pub struct Region<'a> {
    code: &'a [[u8; INSTRUCTION_BYTES]],
    first: u32,
    total: u32,
    kind: Option<FunctionKind>,
    goal: Goal,
    strict: bool,
    phases: Phases,
    prologue: Prologue,
    next_script_function: Option<u32>,
    arguments: Option<u32>,
    var_prefix: u32,
}

impl<'a> Region<'a> {
    pub fn new(
        code: &'a [[u8; INSTRUCTION_BYTES]],
        options: CompileOptions,
        body: Option<Function>,
        end: u32,
    ) -> Option<Self> {
        let total = u32::try_from(code.len()).ok()?;
        let first = body.map_or(0, |f| f.entry.0);
        if first >= end {
            return None;
        }
        let code = code.get(usize::try_from(first).ok()?..usize::try_from(end).ok()?)?;
        let arguments = body.and_then(|f| {
            (!f.kind.is_arrow() && f.kind != FunctionKind::Initializer).then_some(f.length)
        });
        Some(Self {
            code,
            first,
            total,
            kind: body.map(|f| f.kind),
            goal: options.goal,
            strict: body.map_or(options.strict || options.goal == Goal::Module, |f| f.strict),
            phases: Phases::default(),
            prologue: Prologue::Entry,
            next_script_function: None,
            arguments,
            var_prefix: 0,
        })
    }

    pub const fn first(&self) -> u32 {
        self.first
    }

    pub const fn kind(&self) -> Option<FunctionKind> {
        self.kind
    }

    pub fn instruction(&self, index: u32) -> Result<Instruction, BytecodeError> {
        let offset = index
            .checked_sub(self.first)
            .ok_or(BytecodeError::ControlFlow)?;
        let offset = usize::try_from(offset).map_err(|_| BytecodeError::ControlFlow)?;
        let bytes = self.code.get(offset).ok_or(BytecodeError::ControlFlow)?;
        Instruction::decode(bytes).ok_or(BytecodeError::Encoding)
    }

    pub fn advance(
        &mut self,
        instruction: Instruction,
        index: u32,
        last: bool,
    ) -> Result<(), BytecodeError> {
        if last
            && !matches!(
                instruction,
                Instruction::Return { .. }
                    | Instruction::Throw { .. }
                    | Instruction::DeleteSuper
                    | Instruction::InvalidAssignmentTarget
                    | Instruction::Jump { .. }
            )
        {
            return Err(BytecodeError::ControlFlow);
        }
        if self.strict && sloppy_only(instruction) {
            return Err(BytecodeError::Operand);
        }
        if !self.advance_prologue(instruction, index) || !self.phases.bind(instruction) {
            return Err(BytecodeError::ControlFlow);
        }
        Ok(())
    }

    pub const fn enter_body(&mut self, index: u32) -> bool {
        self.kind.is_some() && self.phases.marker.is_none() && self.phases.enter(index)
    }

    pub fn start_generator(&mut self, index: u32) -> bool {
        if !self.in_generator_prelude() || !self.phases.enter(index) {
            return false;
        }
        self.phases.resumable = true;
        true
    }

    pub fn resume_at(&mut self, returned: Target) -> Result<(), BytecodeError> {
        if !self.phases.resumable {
            return Err(BytecodeError::ControlFlow);
        }
        self.branch(returned)
    }

    pub const fn arguments(&mut self, mapped: bool) -> bool {
        let Some(length) = self.arguments.take() else {
            return false;
        };
        self.phases.marker.is_none() && (!mapped || self.var_prefix >= length)
    }

    pub fn forward_super(&mut self, index: u32, callee: Register) -> bool {
        self.kind == Some(FunctionKind::DerivedClass)
            && index.checked_sub(self.first) == Some(2)
            && index.checked_sub(1).is_some_and(|i| {
                self.instruction(i) == Ok(Instruction::SuperConstructor { dst: callee })
            })
            && self.phases.enter(index)
    }

    pub fn in_generator_prelude(&self) -> bool {
        self.kind.is_some_and(FunctionKind::is_generator) && !self.phases.resumable
    }

    pub fn asynchronous(&self) -> bool {
        self.kind
            .map_or(self.goal == Goal::Module, FunctionKind::is_async)
            && !self.in_generator_prelude()
    }

    /// Arrows and direct eval can inherit a home object. Its actual
    /// presence must be checked against the executing environment.
    pub fn super_property(&self) -> bool {
        let Some(kind) = self.kind else {
            return self.goal == Goal::Eval;
        };
        kind.is_method() || kind.is_arrow() || kind.is_class() || kind == FunctionKind::Initializer
    }

    pub fn super_constructor(&self) -> bool {
        let Some(kind) = self.kind else {
            return self.goal == Goal::Eval;
        };
        kind.is_arrow() || kind == FunctionKind::DerivedClass
    }

    fn advance_prologue(&mut self, instruction: Instruction, index: u32) -> bool {
        if index == self.first && self.kind == Some(FunctionKind::DerivedClass) {
            return matches!(instruction, Instruction::DerivedStart { fields }
                if fields <= self.total);
        }
        if matches!(instruction, Instruction::DerivedStart { .. }) {
            return false;
        }
        // A base constructor initializes its fields before its parameters.
        // Keep the declaration prologue open only across this ordered prefix.
        if let Instruction::RunField { index: field } = instruction {
            return self.kind.is_some_and(FunctionKind::is_base_class)
                && index.checked_sub(self.first) == Some(field)
                && (field == 0
                    || index.checked_sub(1).is_some_and(|previous| {
                        matches!(self.instruction(previous), Ok(Instruction::RunField { .. }))
                    }));
        }
        if let Instruction::Declare { kind, .. } = instruction {
            if self.goal == Goal::Module
                && self.kind.is_none()
                && (self.prologue == Prologue::Entry || kind == Declaration::Var)
            {
                return false;
            }
            if matches!(kind, Declaration::LegacyVar | Declaration::GlobalFunction)
                && (self.kind.is_some() || self.prologue != Prologue::Entry)
            {
                return false;
            }
            if kind == Declaration::GlobalFunction {
                self.next_script_function.get_or_insert(index);
            }
            // Mapped arguments address a prefix of Var declarations in reverse
            // formal order. Check the prefix once, independent of claimed arity.
            if kind == Declaration::Var && index.checked_sub(self.first) == Some(self.var_prefix) {
                let Some(next) = self.var_prefix.checked_add(1) else {
                    return false;
                };
                self.var_prefix = next;
            }
            if matches!(
                self.prologue,
                Prologue::Done | Prologue::ScriptFunctions | Prologue::ScriptStore
            ) || (self.prologue == Prologue::Catch && kind != Declaration::Let)
                || (kind == Declaration::PrivateName && self.prologue != Prologue::Scope)
                || (matches!(kind, Declaration::BodyVarCopy | Declaration::BodyVarShared)
                    && (self.first == 0 || self.prologue == Prologue::Entry))
            {
                return false;
            }
        } else if matches!(instruction, Instruction::Closure { .. })
            && self.next_script_function.is_some()
            && matches!(self.prologue, Prologue::Entry | Prologue::ScriptFunctions)
        {
            self.prologue = Prologue::ScriptStore;
        } else if let Instruction::StoreScriptFunction { name, .. } = instruction {
            // Consume the declaration prefix in order. No edge can replay
            // a store or enter between creation and initialization.
            let Some(declaration) = self.next_script_function else {
                return false;
            };
            if self.prologue != Prologue::ScriptStore
                || self.instruction(declaration)
                    != Ok(Instruction::Declare {
                        name,
                        kind: Declaration::GlobalFunction,
                    })
                || !self.phases.enter(index)
            {
                return false;
            }
            self.next_script_function = declaration.checked_add(1);
            self.prologue = Prologue::ScriptFunctions;
        } else if matches!(instruction, Instruction::EnterCatchScope) {
            self.prologue = Prologue::Catch;
        } else if matches!(instruction, Instruction::EnterScope) {
            self.prologue = Prologue::Scope;
        } else if matches!(instruction, Instruction::EnterBody { .. }) {
            self.prologue = Prologue::Body;
        } else {
            self.prologue = Prologue::Done;
        }
        true
    }

    pub fn branch(&mut self, target: Target) -> Result<(), BytecodeError> {
        self.phases.branch(target)?;
        // Prologues and a super call's binding step cannot be entered independently.
        if matches!(
            self.instruction(target.0)?,
            Instruction::Declare { .. }
                | Instruction::EnterCatchScope
                | Instruction::StoreScriptFunction { .. }
                | Instruction::RunField { .. }
                | Instruction::DerivedStart { .. }
                | Instruction::BindThis { .. }
                | Instruction::ForwardSuper { .. }
        ) {
            return Err(BytecodeError::ControlFlow);
        }
        Ok(())
    }

    pub fn handler(&mut self, target: Target) -> Result<(), BytecodeError> {
        if self.instruction(target.0)? == Instruction::EnterCatchScope {
            return self.phases.branch(target);
        }
        self.branch(target)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Prologue {
    Entry,
    ScriptStore,
    ScriptFunctions,
    Scope,
    Catch,
    Body,
    Done,
}

/// A forward edge may reach a phase marker but cannot skip it. After the
/// marker, no edge may replay it or any earlier instruction. This protects
/// parameter setup, generator entry and implicit argument forwarding.
#[derive(Default)]
struct Phases {
    marker: Option<u32>,
    binding: Option<Register>,
    furthest: u32,
    resumable: bool,
}

impl Phases {
    /// Only a successful super call can produce the object being bound.
    /// Its successor must bind that exact register, with no alternate entry.
    fn bind(&mut self, instruction: Instruction) -> bool {
        if let Instruction::BindThis { src } = instruction {
            return self.binding.take() == Some(src);
        }
        if self.binding.is_some() {
            return false;
        }
        if let Instruction::ConstructSuper { dst, .. }
        | Instruction::ForwardSuper { dst, .. }
        | Instruction::CallList {
            dst,
            kind: CallKind::Super,
            ..
        } = instruction
        {
            self.binding = Some(dst);
        }
        true
    }

    const fn enter(&mut self, index: u32) -> bool {
        if self.furthest > index {
            return false;
        }
        self.marker = Some(index);
        true
    }

    fn branch(&mut self, target: Target) -> Result<(), BytecodeError> {
        self.furthest = self.furthest.max(target.0);
        if self.marker.is_some_and(|marker| target.0 <= marker) {
            return Err(BytecodeError::ControlFlow);
        }
        Ok(())
    }
}

/// A strict region cannot opt out of strict behavior at a single site.
/// Sloppy regions can still contain strict operations such as class bodies.
const fn sloppy_only(instruction: Instruction) -> bool {
    matches!(
        instruction,
        Instruction::StoreName { strict: false, .. }
            | Instruction::SetProperty { strict: false, .. }
            | Instruction::SetSuper { strict: false, .. }
            | Instruction::DeleteProperty { strict: false, .. }
            | Instruction::PutResolved { strict: false, .. }
            | Instruction::CallEval { strict: false, .. }
            | Instruction::CallList {
                kind: CallKind::Eval,
                ..
            }
            | Instruction::Arguments { mapped: true, .. }
            | Instruction::Declare {
                kind: Declaration::LegacyVar,
                ..
            }
            | Instruction::StoreBlockFunction { .. }
            | Instruction::DeleteName { .. }
            | Instruction::InvalidAssignmentTarget
            | Instruction::EnterWith { .. }
    )
}
