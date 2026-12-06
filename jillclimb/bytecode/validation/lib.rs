//! Structural verification of literals, function regions and instructions.
#![forbid(unsafe_code)]
#![no_std]

use core::ops::Range;

use module_rows::verify as verify_module;
use policy::{Budget, Fault, Host, Resource};
use records::{
    CONSTANT_BYTES, CallKind, Constant, ConstantId, Cursor, Declaration, Encoding, FUNCTION_BYTES,
    Function, FunctionId, FunctionKind, INSTRUCTION_BYTES, Instruction, MethodKind, Register,
    Target,
};
use sections::{CompileOptions, Goal, Image};

#[derive(Clone, Copy, Eq, PartialEq)]
enum Prologue {
    Entry,
    Scope,
    Body,
    Done,
}

struct Verifier<'a> {
    image: &'a Image,
    bytes: &'a [u8],
    constants: &'a [[u8; CONSTANT_BYTES]],
    code: &'a [[u8; INSTRUCTION_BYTES]],
    region: Range<u32>,
    strict: bool,
    kind: Option<FunctionKind>,
    goal: Goal,
    phases: Phases,
    depths: bool,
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
        if start >= end || end > self.image.layout.instructions {
            return Err(Fault::InvalidState);
        }
        self.region = start..end;
        let mut frame = RegisterUse {
            count: registers,
            private_start: registers,
            ordinary_end: 0,
        };
        self.var_prefix = 0;
        self.prologue = Prologue::Entry;
        self.phases = Phases::default();
        for index in start..end {
            budget.check(host)?;
            let instruction = self.instruction(index).ok_or(Fault::InvalidState)?;
            self.depths |= flow::needs_depth(instruction);
            if let Instruction::Template { first, count, .. } = instruction {
                self.template(host, budget, first, count)?;
            }
            if !self.valid(
                &mut frame,
                instruction,
                index,
                index.checked_add(1) == Some(end),
            ) {
                return Err(Fault::InvalidState);
            }
        }
        if self.in_generator_prelude() {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn instruction(&self, index: u32) -> Option<Instruction> {
        Instruction::decode(self.code.get(usize::try_from(index).ok()?)?)
    }

    fn function(&self, id: FunctionId) -> Option<Function> {
        Function::decode(self.headers.get(usize::try_from(id.0).ok()?)?)
    }

    fn in_generator_prelude(&self) -> bool {
        self.kind.is_some_and(FunctionKind::is_generator) && !self.phases.resumable
    }

    fn asynchronous(&self) -> bool {
        self.kind
            .map_or(self.goal == Goal::Module, FunctionKind::is_async)
            && !self.in_generator_prelude()
    }

    /// Arrows and direct eval can inherit a home object. Its actual
    /// presence must be checked against the executing environment.
    fn super_property(&self) -> bool {
        let Some(kind) = self.kind else {
            return self.goal == Goal::Eval;
        };
        kind.is_method() || kind.is_arrow() || kind.is_class() || kind == FunctionKind::Initializer
    }

    fn super_constructor(&self) -> bool {
        let Some(kind) = self.kind else {
            return self.goal == Goal::Eval;
        };
        kind.is_arrow() || kind == FunctionKind::DerivedClass
    }

    fn template<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        first: ConstantId,
        count: u32,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        if count == 0 {
            return Err(Fault::InvalidState);
        }
        let start = usize::try_from(first.0).map_err(|_| Fault::Overflow)?;
        let end = count
            .checked_mul(2)
            .and_then(|size| first.0.checked_add(size))
            .ok_or(Fault::InvalidState)?;
        let end = usize::try_from(end).map_err(|_| Fault::Overflow)?;
        let slots = self.constants.get(start..end).ok_or(Fault::InvalidState)?;
        budget.charge(host, Resource::VerifyWork, slots.len())?;
        for [cooked, raw] in slots.as_chunks::<2>().0 {
            budget.check(host)?;
            if !matches!(
                Constant::decode(cooked),
                Some(Constant::String(_) | Constant::Undefined)
            ) || !matches!(Constant::decode(raw), Some(Constant::String(_)))
            {
                return Err(Fault::InvalidState);
            }
        }
        Ok(())
    }

    fn advance_prologue(&mut self, instruction: Instruction, index: u32) -> bool {
        if index == self.region.start && self.kind == Some(FunctionKind::DerivedClass) {
            return matches!(instruction, Instruction::DerivedStart { fields }
                if fields <= self.image.layout.instructions);
        }
        if matches!(instruction, Instruction::DerivedStart { .. }) {
            return false;
        }
        // A base constructor initializes its fields before its parameters.
        // Keep the declaration prologue open only across this ordered prefix.
        if let Instruction::RunField { index: field } = instruction {
            return self.kind == Some(FunctionKind::Class)
                && index.checked_sub(self.region.start) == Some(field)
                && (field == 0
                    || index.checked_sub(1).is_some_and(|previous| {
                        matches!(
                            self.instruction(previous),
                            Some(Instruction::RunField { .. })
                        )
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
                || (kind == Declaration::PrivateName && self.prologue != Prologue::Scope)
                || (matches!(kind, Declaration::BodyVarCopy | Declaration::BodyVarShared)
                    && (self.region.start == 0 || self.prologue == Prologue::Entry))
            {
                return false;
            }
        } else if matches!(instruction, Instruction::EnterScope) {
            self.prologue = Prologue::Scope;
        } else if matches!(instruction, Instruction::EnterBody { .. }) {
            self.prologue = Prologue::Body;
        } else {
            self.prologue = Prologue::Done;
        }
        true
    }

    fn valid(
        &mut self,
        frame: &mut RegisterUse,
        instruction: Instruction,
        index: u32,
        last: bool,
    ) -> bool {
        if last
            && !matches!(
                instruction,
                Instruction::Return { .. }
                    | Instruction::Throw { .. }
                    | Instruction::DeleteSuper
                    | Instruction::Jump { .. }
            )
        {
            return false;
        }
        if (self.strict && sloppy_only(instruction))
            || !self.advance_prologue(instruction, index)
            || !self.phases.bind(instruction)
        {
            return false;
        }
        let mut register = |id: Register| frame.register(id);
        match instruction {
            Instruction::LoadConstant { dst, constant } => {
                register(dst) && constant.0 < self.image.layout.constants
            }
            Instruction::StartList { list } => frame.cursor(list),
            Instruction::AppendList { list, value } => register(value) && frame.cursor(list),
            Instruction::CallList {
                dst,
                callee,
                list,
                kind,
            } => {
                if kind == CallKind::Super && !self.super_constructor() {
                    return false;
                }
                let receiver = match kind {
                    CallKind::Construct | CallKind::Super => 0,
                    CallKind::Call | CallKind::Eval | CallKind::StrictEval => 1,
                    _ => return false,
                };
                register(dst) && frame.window(callee, receiver) && frame.cursor(list)
            }
            Instruction::ForInStart { dst, object } => register(object) && frame.cursor(dst),
            Instruction::ForInNext { dst, enumerator } => register(dst) && frame.cursor(enumerator),
            Instruction::ResolveName { dst, name } => self.name(name) && frame.reference(dst),
            Instruction::WithBase { dst, reference }
            | Instruction::GetResolved { dst, reference } => {
                register(dst) && frame.reference(reference)
            }
            Instruction::PutResolved {
                reference, value, ..
            } => register(value) && frame.reference(reference),
            Instruction::EnterWith { object } => register(object),
            Instruction::GetPrivate { dst, object, name }
            | Instruction::HasPrivate { dst, object, name } => {
                register(dst) && register(object) && self.private_name(name)
            }
            Instruction::AddPrivate {
                object,
                name,
                value,
            }
            | Instruction::SetPrivate {
                object,
                name,
                value,
            } => {
                (!matches!(instruction, Instruction::AddPrivate { .. })
                    || self.kind == Some(FunctionKind::Initializer))
                    && register(object)
                    && register(value)
                    && self.private_name(name)
            }
            Instruction::AddField {
                class,
                key,
                function,
            } => {
                register(class)
                    && register(key)
                    && self
                        .function(function)
                        .is_some_and(|body| body.kind == FunctionKind::Initializer)
            }
            Instruction::StaticInitializer {
                dst,
                class,
                function,
            } => {
                register(dst)
                    && register(class)
                    && self.function(function).is_some_and(|body| {
                        body.strict
                            && body.name.is_none()
                            && body.length == 0
                            && matches!(body.kind, FunctionKind::Method | FunctionKind::Initializer)
                    })
            }
            Instruction::DefinePrivateMethod {
                class,
                name,
                function,
                kind,
            } => {
                register(class)
                    && self.private_name(name)
                    && self
                        .function(function)
                        .is_some_and(|body| accepts_private_method(kind.method_kind(), body))
            }
            Instruction::Unary { dst, src, .. }
            | Instruction::ToString { dst, src }
            | Instruction::Move { dst, src }
            | Instruction::ToPropertyKey { dst, src } => register(dst) && register(src),
            Instruction::Binary {
                dst, left, right, ..
            }
            | Instruction::SuppressedError {
                dst,
                error: left,
                suppressed: right,
            } => register(dst) && register(left) && register(right),
            Instruction::RequireCallable { src }
            | Instruction::BindThis { src }
            | Instruction::RequireObject { src }
            | Instruction::Throw { src } => register(src),
            Instruction::Return { src } => register(src) && !self.in_generator_prelude(),
            Instruction::NewObject { dst }
            | Instruction::Template { dst, .. }
            | Instruction::NewArray { dst }
            | Instruction::IteratorKey { dst }
            | Instruction::This { dst } => register(dst),
            Instruction::Closure { dst, function } => {
                register(dst)
                    && self
                        .function(function)
                        .is_some_and(|body| body.kind != FunctionKind::DerivedClass)
            }
            Instruction::PrepareHeritage { dst, parent } => register(dst) && register(parent),
            Instruction::DerivedClosure {
                dst,
                function,
                heritage,
                named,
            } => {
                register(dst)
                    && frame.window(heritage, if named { 2 } else { 1 })
                    && self.function(function).is_some_and(|body| {
                        body.kind == FunctionKind::DerivedClass && (!named || body.name.is_none())
                    })
            }
            Instruction::DefineMethod {
                object,
                key,
                function,
                kind,
            } => {
                register(object)
                    && register(key)
                    && self
                        .function(function)
                        .is_some_and(|body| accepts_method(kind, body))
            }
            Instruction::NamedClosure { dst, key, function } => {
                register(dst)
                    && register(key)
                    && self.function(function).is_some_and(|body| {
                        body.name.is_none()
                            && !body.kind.is_method()
                            && !matches!(
                                body.kind,
                                FunctionKind::Initializer | FunctionKind::DerivedClass
                            )
                    })
            }
            Instruction::EnterBody { .. } => {
                self.kind.is_some() && self.phases.marker.is_none() && self.phases.enter(index)
            }
            Instruction::GeneratorStart => {
                if !self.in_generator_prelude() || !self.phases.enter(index) {
                    return false;
                }
                self.phases.resumable = true;
                true
            }
            Instruction::Yield { dst, src, returned }
            | Instruction::YieldResult { dst, src, returned } => {
                register(dst) && register(src) && self.phases.resumable && self.branch(returned)
            }
            Instruction::Await { dst, src } => {
                register(dst) && register(src) && self.asynchronous()
            }
            Instruction::DisposeKey { dst, asynchronous } => {
                register(dst) && (!asynchronous || self.asynchronous())
            }
            Instruction::DisposeResult { dst, .. } | Instruction::AsyncIteratorKey { dst } => {
                register(dst) && self.asynchronous()
            }
            Instruction::AsyncFromSync {
                dst,
                iterator,
                next,
            } => register(dst) && register(iterator) && register(next) && self.asynchronous(),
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
                register(dst)
                    && self.phases.marker.is_none()
                    && (!mapped || self.var_prefix >= length)
            }
            Instruction::CopyDataProperties { dst, src, count } => {
                register(dst) && frame.window(src, count)
            }
            Instruction::Argument { dst, .. } | Instruction::Rest { dst, .. } => {
                self.kind.is_some() && register(dst)
            }
            Instruction::NewTarget { dst } => {
                (self.kind.is_some() || self.goal == Goal::Eval) && register(dst)
            }
            Instruction::ImportMeta { dst } => self.goal == Goal::Module && register(dst),
            Instruction::SuperBase { dst } => self.super_property() && register(dst),
            Instruction::GetSuper { dst, reference }
            | Instruction::SetSuper {
                value: dst,
                reference,
                ..
            } => self.super_property() && register(dst) && frame.window(reference, 2),
            Instruction::DeleteSuper => self.super_property(),
            Instruction::SuperConstructor { dst } => self.super_constructor() && register(dst),
            Instruction::ConstructSuper { dst, callee, count } => {
                self.super_constructor() && register(dst) && frame.window(callee, count)
            }
            Instruction::ForwardSuper { dst, callee } => {
                self.kind == Some(FunctionKind::DerivedClass)
                    && index.checked_sub(self.region.start) == Some(2)
                    && index.checked_sub(1).and_then(|i| self.instruction(i))
                        == Some(Instruction::SuperConstructor { dst: callee })
                    && register(dst)
                    && register(callee)
                    && self.phases.enter(index)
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
            | Instruction::CallEval {
                dst, callee, count, ..
            }
            | Instruction::Construct { dst, callee, count } => {
                let receiver = u32::from(!matches!(instruction, Instruction::Construct { .. }));
                register(dst)
                    && count
                        .checked_add(receiver)
                        .is_some_and(|extra| frame.window(callee, extra))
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
            Instruction::Declare {
                name,
                kind: Declaration::PrivateName,
            } => self.private_name(name),
            Instruction::Declare { name, .. } => self.name(name),
            Instruction::StoreBlockFunction { name, src }
            | Instruction::Initialize { name, src }
            | Instruction::StoreName { name, src, .. } => self.name(name) && register(src),
            Instruction::DeleteName { dst, name }
            | Instruction::LoadName { dst, name }
            | Instruction::TypeofName { dst, name } => self.name(name) && register(dst),
            // The VM must also enforce the current frame's dynamic scope boundary.
            Instruction::RunField { .. }
            | Instruction::DerivedStart { .. }
            | Instruction::EnterScope
            | Instruction::LeaveScope
            | Instruction::CloneScope => true,
            _ => false,
        }
    }

    fn constant(&self, id: ConstantId) -> Option<Constant> {
        Constant::decode(self.constants.get(usize::try_from(id.0).ok()?)?)
    }

    fn name(&self, name: ConstantId) -> bool {
        matches!(self.constant(name), Some(Constant::String(_)))
    }

    fn private_name(&self, name: ConstantId) -> bool {
        let Some(Constant::String(text)) = self.constant(name) else {
            return false;
        };
        text.len > 1
            && self
                .image
                .text(text)
                .and_then(|range| self.bytes.get(range))
                .is_some_and(|units| units.starts_with(&[b'#', 0]))
    }

    fn branch(&mut self, target: Target) -> bool {
        if !self.region.contains(&target.0) {
            return false;
        }
        if !self.phases.branch(target) {
            return false;
        }
        // Prologues and a super call's binding step cannot be entered independently.
        !matches!(
            self.instruction(target.0),
            None | Some(
                Instruction::Declare { .. }
                    | Instruction::RunField { .. }
                    | Instruction::DerivedStart { .. }
                    | Instruction::BindThis { .. }
                    | Instruction::ForwardSuper { .. }
            )
        )
    }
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

    fn branch(&mut self, target: Target) -> bool {
        self.furthest = self.furthest.max(target.0);
        self.marker.is_none_or(|marker| target.0 > marker)
    }
}

/// Track the two ends in a single pass. Check either order of use, including
/// unreachable instructions and the last slot of every contiguous window.
struct RegisterUse {
    count: u32,
    private_start: u32,
    ordinary_end: u32,
}

impl RegisterUse {
    fn register(&mut self, id: Register) -> bool {
        let Some(end) = id.0.checked_add(1) else {
            return false;
        };
        self.ordinary_end = self.ordinary_end.max(end);
        self.ordinary_end <= self.private_start
    }

    fn window(&mut self, start: Register, extra: u32) -> bool {
        start
            .0
            .checked_add(extra)
            .is_some_and(|last| self.register(Register(last)))
    }

    fn cursor(&mut self, id: Cursor) -> bool {
        let Some(slot) = id.register(self.count) else {
            return false;
        };
        self.private(slot)
    }

    fn reference(&mut self, id: Cursor) -> bool {
        let Some([_, base]) = id.pair(self.count) else {
            return false;
        };
        self.private(base)
    }

    fn private(&mut self, slot: Register) -> bool {
        self.private_start = self.private_start.min(slot.0);
        self.ordinary_end <= self.private_start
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
) -> Result<bool, Fault<H::Error>>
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
        image,
        bytes,
        constants,
        code,
        region: 0..0,
        strict: options.strict || options.goal == Goal::Module,
        kind: None,
        phases: Phases::default(),
        depths: false,
        goal: options.goal,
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
            || (function.kind.is_class() && !function.strict)
            || (function.kind == FunctionKind::Initializer
                && (!function.strict || function.length != 0 || function.name.is_some()))
            || function.registers == 0
            || function.name.is_some_and(|id| !verifier.name(id))
            || ((options.strict || options.goal == Goal::Module) && !function.strict)
        {
            return Err(Fault::InvalidState);
        }
        let work = usize::try_from(function.registers).map_err(|_| Fault::Overflow)?;
        budget.charge(host, Resource::VerifyWork, work)?;
        verifier.region(host, budget, function.entry.0, registers)?;
        verifier.arguments = (!function.kind.is_arrow()
            && function.kind != FunctionKind::Initializer)
            .then_some(function.length);
        verifier.kind = Some(function.kind);
        verifier.strict = function.strict;
        registers = function.registers;
    }
    verifier.region(host, budget, image.layout.instructions, registers)?;
    if image.sections.module_entries != 0 {
        verify_module(host, budget, image, bytes)?;
    }
    budget.check(host)?;
    Ok(verifier.depths)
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
            | Instruction::EnterWith { .. }
    )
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

/// Bytecode and a restored private definition must agree on anonymity,
/// strictness, function kind and accessor arity.
pub fn accepts_private_method(kind: MethodKind, function: Function) -> bool {
    matches!(
        kind,
        MethodKind::ClassMethod | MethodKind::ClassGetter | MethodKind::ClassSetter
    ) && function.name.is_none()
        && accepts_method(kind, function)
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
        MethodKind::ObjectMethod | MethodKind::ClassMethod => function.kind.is_method(),
        MethodKind::ObjectGetter | MethodKind::ClassGetter => {
            function.kind == FunctionKind::Method && function.length == 0
        }
        MethodKind::ObjectSetter | MethodKind::ClassSetter => {
            function.kind == FunctionKind::Method && function.length <= 1
        }
        _ => false,
    }
}
