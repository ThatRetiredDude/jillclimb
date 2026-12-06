//! Structural verification of literals, function regions and instructions.
#![forbid(unsafe_code)]
#![no_std]

use core::ops::Range;

use module_rows::verify as verify_module;
use policy::{Budget, Fault, Host, Resource};
use records::{
    CONSTANT_BYTES, Constant, ConstantId, Declaration, Encoding, FUNCTION_BYTES, Function,
    FunctionKind, INSTRUCTION_BYTES, Instruction, MethodKind, Register, Target,
};
use sections::{CompileOptions, Goal, Image, Layout};

#[derive(Clone, Copy, Eq, PartialEq)]
enum Prologue {
    Entry,
    Scope,
    Done,
}

struct Verifier<'a> {
    layout: Layout,
    constants: &'a [[u8; CONSTANT_BYTES]],
    code: &'a [[u8; INSTRUCTION_BYTES]],
    functions: u32,
    region: Range<u32>,
    strict: bool,
    prologue: Prologue,
    arguments: Option<u32>,
    var_prefix: u32,
    headers: &'a [[u8; FUNCTION_BYTES]],
}

impl Verifier<'_> {
    /// Strictly increasing entries partition all instructions, including
    /// unreachable code. Each partition has an independent register file.
    fn region<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        end: u32,
        registers: u32,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        let start = self.region.end;
        if start >= end || end > self.layout.instructions {
            return Err(Fault::InvalidState);
        }
        self.region = start..end;
        self.layout.registers = registers;
        self.var_prefix = 0;
        self.prologue = Prologue::Entry;
        for index in start..end {
            budget.check(host)?;
            let slot = self
                .code
                .get(usize::try_from(index).map_err(|_| Fault::Overflow)?)
                .ok_or(Fault::InvalidState)?;
            let instruction = Instruction::decode(slot).ok_or(Fault::InvalidState)?;
            if !self.valid(instruction, index, index.checked_add(1) == Some(end)) {
                return Err(Fault::InvalidState);
            }
        }
        Ok(())
    }

    fn valid(&mut self, instruction: Instruction, index: u32, last: bool) -> bool {
        if last
            && !matches!(
                instruction,
                Instruction::Return { .. } | Instruction::Throw { .. } | Instruction::Jump { .. }
            )
        {
            return false;
        }
        if let Instruction::Declare { kind, .. } = instruction {
            // Mapped arguments address a prefix of Var declarations in reverse
            // formal order. Check the prefix once, independent of claimed arity.
            if kind == Declaration::Var
                && index.checked_sub(self.region.start) == Some(self.var_prefix)
            {
                let Some(next) = self.var_prefix.checked_add(1) else {
                    return false;
                };
                self.var_prefix = next;
            }
            if self.prologue == Prologue::Done
                || (matches!(kind, Declaration::BodyVarCopy | Declaration::BodyVarShared)
                    && (self.region.start == 0 || self.prologue != Prologue::Scope))
            {
                return false;
            }
        } else if matches!(instruction, Instruction::EnterScope) {
            self.prologue = Prologue::Scope;
        } else {
            self.prologue = Prologue::Done;
        }
        let register = |id: Register| id.0 < self.layout.registers;
        match instruction {
            Instruction::LoadConstant { dst, constant } => {
                register(dst) && constant.0 < self.layout.constants
            }
            Instruction::Unary { dst, src, .. }
            | Instruction::ForInStart { dst, object: src }
            | Instruction::ForInNext {
                dst,
                enumerator: src,
            }
            | Instruction::ToString { dst, src }
            | Instruction::Move { dst, src }
            | Instruction::ToPropertyKey { dst, src } => register(dst) && register(src),
            Instruction::Binary {
                dst, left, right, ..
            } => register(dst) && register(left) && register(right),
            Instruction::RequireObject { src }
            | Instruction::Return { src }
            | Instruction::Throw { src } => register(src),
            Instruction::NewObject { dst }
            | Instruction::NewArray { dst }
            | Instruction::IteratorKey { dst }
            | Instruction::This { dst } => register(dst),
            Instruction::Closure { dst, function } => register(dst) && function.0 < self.functions,
            Instruction::DefineMethod {
                object,
                key,
                function,
                kind,
            } => {
                let Ok(id) = usize::try_from(function.0) else {
                    return false;
                };
                register(object)
                    && register(key)
                    && self
                        .headers
                        .get(id)
                        .and_then(|slot| Function::decode(slot))
                        .is_some_and(|body| accepts_method(kind, body))
            }
            Instruction::RegExp {
                dst,
                pattern,
                flags,
            } => register(dst) && self.name(pattern) && self.name(flags),
            Instruction::SetPrototype { object, value } => register(object) && register(value),
            Instruction::Arguments { dst, mapped } => {
                let Some(length) = self.arguments.take() else {
                    return false;
                };
                register(dst) && (!mapped || (!self.strict && self.var_prefix >= length))
            }
            Instruction::CopyDataProperties { dst, src, count } => {
                register(dst)
                    && src
                        .0
                        .checked_add(count)
                        .is_some_and(|last| register(Register(last)))
            }
            Instruction::Argument { dst, .. }
            | Instruction::Rest { dst, .. }
            | Instruction::NewTarget { dst } => self.region.start != 0 && register(dst),
            Instruction::DeleteName { dst, name } => {
                !self.strict && register(dst) && self.name(name)
            }
            Instruction::GetProperty { dst, object, key }
            | Instruction::DeleteProperty {
                dst, object, key, ..
            } => register(dst) && register(object) && register(key),
            Instruction::SetProperty {
                object, key, value, ..
            }
            | Instruction::DefineProperty { object, key, value } => {
                register(object) && register(key) && register(value)
            }
            Instruction::Call { dst, callee, count }
            | Instruction::Construct { dst, callee, count } => {
                let receiver = u32::from(matches!(instruction, Instruction::Call { .. }));
                let last = callee
                    .0
                    .checked_add(receiver)
                    .and_then(|offset| offset.checked_add(count));
                register(dst) && last.is_some_and(|offset| register(Register(offset)))
            }
            Instruction::Handler {
                target,
                dst,
                scopes,
            } => {
                register(dst)
                    && self.branch(target)
                    && index < target.0
                    && index
                        .checked_sub(self.region.start)
                        .is_some_and(|depth| scopes <= depth)
            }
            Instruction::Jump { target } => self.branch(target),
            Instruction::Branch { test, target, .. } => register(test) && self.branch(target),
            Instruction::Declare { name, .. } => self.name(name),
            Instruction::Initialize { name, src } | Instruction::StoreName { name, src, .. } => {
                self.name(name) && register(src)
            }
            Instruction::LoadName { dst, name } | Instruction::TypeofName { dst, name } => {
                self.name(name) && register(dst)
            }
            // The VM must also enforce the current frame's dynamic scope boundary.
            Instruction::EnterScope | Instruction::LeaveScope | Instruction::CloneScope => true,
            _ => false,
        }
    }

    fn name(&self, name: ConstantId) -> bool {
        let Ok(i) = usize::try_from(name.0) else {
            return false;
        };
        let Some(slot) = self.constants.get(i) else {
            return false;
        };
        matches!(Constant::decode(slot), Some(Constant::String(_)))
    }

    fn branch(&self, target: Target) -> bool {
        if !self.region.contains(&target.0) {
            return false;
        }
        let Ok(i) = usize::try_from(target.0) else {
            return false;
        };
        let Some(slot) = self.code.get(i) else {
            return false;
        };
        // Declarations run together on entry and must not be replayed individually.
        !matches!(
            Instruction::decode(slot),
            None | Some(Instruction::Declare { .. })
        )
    }
}

/// Verify one borrowed image, charging variable work in addition to the
/// fixed table traversal charged before allocating the image.
pub fn verify<H>(
    image: &Image,
    host: &H,
    budget: &mut Budget,
    bytes: &[u8],
    options: CompileOptions,
) -> Result<(), Fault<H::Error>>
where
    H: Host,
{
    let constants = bytes.get(image.constants()).ok_or(Fault::Capacity)?;
    let (constants, []) = constants.as_chunks::<CONSTANT_BYTES>() else {
        return Err(Fault::InvalidState);
    };
    for slot in constants {
        budget.check(host)?;
        match Constant::decode(slot).ok_or(Fault::InvalidState)? {
            Constant::String(text) => {
                image.text(text).ok_or(Fault::InvalidState)?;
            }
            Constant::BigInt(limbs) => {
                let range = image.limbs(limbs).ok_or(Fault::InvalidState)?;
                let data = bytes.get(range).ok_or(Fault::Capacity)?;
                if limbs.len != 0 && data.last_chunk::<4>().is_none_or(|word| *word == [0; 4]) {
                    return Err(Fault::InvalidState);
                }
            }
            Constant::Undefined | Constant::Null | Constant::Boolean(_) | Constant::Number(_) => {}
            _ => return Err(Fault::InvalidState),
        }
    }
    let code = bytes.get(image.instructions()).ok_or(Fault::Capacity)?;
    let (code, []) = code.as_chunks::<INSTRUCTION_BYTES>() else {
        return Err(Fault::InvalidState);
    };

    let functions = bytes.get(image.functions()).ok_or(Fault::Capacity)?;
    let (functions, []) = functions.as_chunks::<FUNCTION_BYTES>() else {
        return Err(Fault::InvalidState);
    };
    let source = bytes.get(..image.source).ok_or(Fault::Capacity)?;
    let mut verifier = Verifier {
        layout: image.layout,
        constants,
        code,
        functions: image.sections.functions,
        region: 0..0,
        strict: options.strict || options.goal == Goal::Module,
        prologue: Prologue::Entry,
        arguments: None,
        var_prefix: 0,
        headers: functions,
    };
    let mut registers = image.layout.registers;
    for slot in functions {
        budget.check(host)?;
        let function = Function::decode(slot).ok_or(Fault::InvalidState)?;
        if !valid_span(function, source)
            || (function.kind == FunctionKind::Class && !function.strict)
            || function.registers == 0
            || function.name.is_some_and(|id| !verifier.name(id))
            || ((options.strict || options.goal == Goal::Module) && !function.strict)
        {
            return Err(Fault::InvalidState);
        }
        let work = usize::try_from(function.registers).map_err(|_| Fault::Overflow)?;
        budget.charge(host, Resource::VerifyWork, work)?;
        verifier.region(host, budget, function.entry.0, registers)?;
        verifier.arguments = if matches!(
            function.kind,
            FunctionKind::Arrow | FunctionKind::AsyncArrow
        ) {
            None
        } else {
            Some(function.length)
        };
        verifier.strict = function.strict;
        registers = function.registers;
    }
    verifier.region(host, budget, image.layout.instructions, registers)?;
    if image.sections.module_entries != 0 {
        verify_module(host, budget, image, bytes)?;
    }
    budget.check(host)
}

fn valid_span(function: Function, source: &[u8]) -> bool {
    // Source was copied from a str. Only the two endpoints can split
    // a UTF-8 sequence; scanning overlapping bodies would be quadratic.
    let boundary = |pos: u32| {
        let Ok(offset) = usize::try_from(pos) else {
            return false;
        };
        offset == source.len()
            || source
                .get(offset)
                .is_some_and(|byte| !matches!(byte, 0x80..=0xbf))
    };
    function.source_start <= function.source_end
        && boundary(function.source_start)
        && boundary(function.source_end)
}
fn accepts_method(kind: MethodKind, function: Function) -> bool {
    if matches!(
        kind,
        MethodKind::ClassMethod | MethodKind::ClassGetter | MethodKind::ClassSetter
    ) && !function.strict
    {
        return false;
    }
    match kind {
        MethodKind::ObjectMethod | MethodKind::ClassMethod => matches!(
            function.kind,
            FunctionKind::Method
                | FunctionKind::GeneratorMethod
                | FunctionKind::AsyncMethod
                | FunctionKind::AsyncGeneratorMethod
        ),
        MethodKind::ObjectGetter | MethodKind::ClassGetter => {
            function.kind == FunctionKind::Method && function.length == 0
        }
        MethodKind::ObjectSetter | MethodKind::ClassSetter => {
            function.kind == FunctionKind::Method && function.length <= 1
        }
        _ => false,
    }
}
