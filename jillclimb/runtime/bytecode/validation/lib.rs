//! Structural verification of literals, function regions and instructions.
#![no_std]

use core::convert::Infallible;

use jillclimb_errors::BytecodeError;
use jillclimb_module_rows::verify as verify_module;
use jillclimb_policy::{Budget, Cancellation, Fault, Resource, Stop};
use jillclimb_records::{
    CONSTANT_BYTES, CallKind, Constant, ConstantId, Cursor, Declaration, Encoding, FUNCTION_BYTES,
    Function, FunctionId, FunctionKind, INSTRUCTION_BYTES, ImportPhase, Instruction, MethodKind,
    Register,
};
use jillclimb_region::Region;
use jillclimb_sections::{CompileOptions, Goal, Image};

/// Bounds derived by the structural pass, including scratch requirements
/// for lexical depths and regular expression validation.
#[derive(Default)]
pub struct Analysis {
    pub depths: bool,
    pub requests: bool,
    pub pattern_units: Option<u32>,
    pub highest_handler_end: u32,
}

struct Verifier<'a> {
    image: &'a Image,
    bytes: &'a [u8],
    constants: &'a [[u8; CONSTANT_BYTES]],
    code: &'a [[u8; INSTRUCTION_BYTES]],
    options: CompileOptions,
    analysis: Analysis,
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
        body: Option<Function>,
    ) -> Result<(), Fault<Infallible>>
    where
        H: Cancellation,
    {
        let mut region = Region::new(self.code, self.options, body, end)
            .ok_or(Fault::Bytecode(BytecodeError::Function))?;
        let registers = body.map_or_else(|| self.image.layout().registers, |f| f.registers);
        let mut frame = RegisterUse {
            count: registers,
            private_start: registers,
            ordinary_end: 0,
        };
        for index in region.first()..end {
            budget.poll(host).map_err(Stop::fault)?;
            let instruction = region.instruction(index).map_err(Fault::Bytecode)?;
            self.analysis.depths |= jillclimb_flow::needs_depth(instruction);
            if let Instruction::Template { first, count, .. } = instruction {
                self.template(host, budget, first, count)?;
            }
            region
                .advance(instruction, index, index.checked_add(1) == Some(end))
                .map_err(Fault::Bytecode)?;
            self.instruction(&mut frame, &mut region, instruction, index)
                .map_err(Fault::Bytecode)?;
            if let Instruction::Handler { target, .. } = instruction {
                self.analysis.highest_handler_end = self.analysis.highest_handler_end.max(target.0);
            }
        }
        if region.in_generator_prelude() {
            return Err(Fault::Bytecode(BytecodeError::ControlFlow));
        }
        Ok(())
    }

    fn function(&self, id: FunctionId) -> Option<Function> {
        Function::decode(self.headers.get(usize::try_from(id.0).ok()?)?)
    }

    fn template<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        first: ConstantId,
        count: u32,
    ) -> Result<(), Fault<Infallible>>
    where
        H: Cancellation,
    {
        if count == 0 {
            return Err(Fault::Bytecode(BytecodeError::Operand));
        }
        let start = usize::try_from(first.0).map_err(|_| Fault::Overflow)?;
        let end = count
            .checked_mul(2)
            .and_then(|size| first.0.checked_add(size))
            .ok_or(Fault::Bytecode(BytecodeError::Operand))?;
        let end = usize::try_from(end).map_err(|_| Fault::Overflow)?;
        let slots = self
            .constants
            .get(start..end)
            .ok_or(Fault::Bytecode(BytecodeError::Operand))?;
        budget
            .spend(host, Resource::VerifyWork, slots.len())
            .map_err(Stop::fault)?;
        for [cooked, raw] in slots.as_chunks::<2>().0 {
            budget.poll(host).map_err(Stop::fault)?;
            if !matches!(
                Constant::decode(cooked),
                Some(Constant::String(_) | Constant::Undefined)
            ) || !matches!(Constant::decode(raw), Some(Constant::String(_)))
            {
                return Err(Fault::Bytecode(BytecodeError::Operand));
            }
        }
        Ok(())
    }

    fn instruction(
        &mut self,
        frame: &mut RegisterUse,
        region: &mut Region<'_>,
        instruction: Instruction,
        index: u32,
    ) -> Result<(), BytecodeError> {
        let mut register = |id: Register| frame.register(id);
        let valid = match instruction {
            Instruction::LoadConstant { dst, constant } => {
                register(dst) && constant.0 < self.image.layout().constants
            }
            Instruction::StartList { list } => frame.cursor(list),
            Instruction::AppendList { list, value } => register(value) && frame.cursor(list),
            Instruction::CallList {
                dst,
                callee,
                list,
                kind,
            } => {
                if kind == CallKind::Super && !region.super_constructor() {
                    return Err(BytecodeError::Operand);
                }
                let receiver = match kind {
                    CallKind::Construct | CallKind::Super => 0,
                    CallKind::Call | CallKind::Eval | CallKind::StrictEval => 1,
                    _ => return Err(BytecodeError::Operand),
                };
                register(dst) && frame.window(callee, receiver) && frame.cursor(list)
            }
            Instruction::ForInStart { dst, object } => register(object) && frame.cursor(dst),
            Instruction::ForInNext { dst, enumerator } => register(dst) && frame.cursor(enumerator),
            Instruction::ResolveName { dst, name } => self.name(name) && frame.reference(dst),
            Instruction::WithBase { dst, reference }
            | Instruction::GetResolved { dst, reference, .. } => {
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
                    || region.kind() == Some(FunctionKind::Initializer))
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
                            && body.is_class_initializer()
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
            Instruction::ImportCall {
                dst,
                specifier,
                options,
                phase,
            } => {
                register(dst)
                    && register(specifier)
                    && register(options)
                    && (phase != ImportPhase::Source || options == dst)
            }
            Instruction::Binary {
                dst, left, right, ..
            }
            | Instruction::SuppressedError {
                dst,
                error: left,
                suppressed: right,
            } => register(dst) && register(left) && register(right),
            Instruction::RequireCoercible { src, property } => {
                register(src)
                    && matches!(
                        self.constant(property),
                        Some(Constant::Undefined | Constant::String(_))
                    )
            }
            Instruction::PatternNext { src, start, end } => {
                register(src)
                    && start < end
                    && self
                        .bytes
                        .get(..self.image.source())
                        .is_some_and(|source| valid_span(start, end, source))
            }
            Instruction::RequireCallable { src }
            | Instruction::BindThis { src }
            | Instruction::RequireObject { src, .. }
            | Instruction::Throw { src } => register(src),
            Instruction::Return { src } => {
                if region.in_generator_prelude() {
                    return Err(BytecodeError::ControlFlow);
                }
                register(src)
            }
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
                if !region.enter_body(index) {
                    return Err(BytecodeError::ControlFlow);
                }
                true
            }
            Instruction::GeneratorStart => {
                if !region.start_generator(index) {
                    return Err(BytecodeError::ControlFlow);
                }
                true
            }
            Instruction::Yield { dst, src, returned }
            | Instruction::YieldResult { dst, src, returned } => {
                region.resume_at(returned)?;
                register(dst) && register(src)
            }
            Instruction::Await { dst, src } => {
                register(dst) && register(src) && region.asynchronous()
            }
            Instruction::DisposeKey { dst, asynchronous } => {
                register(dst) && (!asynchronous || region.asynchronous())
            }
            Instruction::DisposeResult { dst, .. } | Instruction::AsyncIteratorKey { dst } => {
                register(dst) && region.asynchronous()
            }
            Instruction::AsyncFromSync {
                dst,
                iterator,
                next,
            } => register(dst) && register(iterator) && register(next) && region.asynchronous(),
            Instruction::RegExp {
                dst,
                pattern,
                flags,
            } => {
                let Some(Constant::String(text)) = self.constant(pattern) else {
                    return Err(BytecodeError::Operand);
                };
                self.analysis.pattern_units = self.analysis.pattern_units.max(Some(text.len));
                register(dst) && self.name(flags)
            }
            Instruction::SetPrototype { object, value } => register(object) && register(value),
            Instruction::Arguments { dst, mapped } => register(dst) && region.arguments(mapped),
            Instruction::CopyDataProperties { dst, src, count } => {
                register(dst) && frame.window(src, count)
            }
            Instruction::Argument { dst, .. } | Instruction::Rest { dst, .. } => {
                region.kind().is_some() && register(dst)
            }
            Instruction::NewTarget { dst } => {
                (region.kind().is_some() || self.options.goal == Goal::Eval) && register(dst)
            }
            Instruction::ImportMeta { dst } => self.options.goal == Goal::Module && register(dst),
            Instruction::SuperBase { dst } => region.super_property() && register(dst),
            Instruction::GetSuper { dst, reference }
            | Instruction::SetSuper {
                value: dst,
                reference,
                ..
            } => region.super_property() && register(dst) && frame.window(reference, 2),
            Instruction::DeleteSuper => region.super_property(),
            Instruction::SuperConstructor { dst } => region.super_constructor() && register(dst),
            Instruction::ConstructSuper { dst, callee, count } => {
                region.super_constructor() && register(dst) && frame.window(callee, count)
            }
            Instruction::ForwardSuper { dst, callee } => {
                if !region.forward_super(index, callee) {
                    return Err(BytecodeError::ControlFlow);
                }
                register(dst) && register(callee)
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
                region.handler(target)?;
                if target.0 <= index
                    || index
                        .checked_sub(region.first())
                        .is_none_or(|depth| scopes > depth)
                {
                    return Err(BytecodeError::ControlFlow);
                }
                register(dst)
            }
            Instruction::Jump { target } => return region.branch(target),
            Instruction::Branch { test, target, .. } => {
                region.branch(target)?;
                register(test)
            }
            Instruction::Declare {
                name,
                kind: Declaration::PrivateName,
            } => self.private_name(name),
            Instruction::Declare { name, .. } => self.name(name),
            Instruction::StoreScriptFunction { name, src } => {
                let previous =
                    region.instruction(index.checked_sub(1).ok_or(BytecodeError::ControlFlow)?)?;
                let Instruction::Closure { dst, function } = previous else {
                    return Err(BytecodeError::ControlFlow);
                };
                src == dst
                    && self.function(function).is_some_and(|body| {
                        body.name == Some(name)
                            && matches!(
                                body.kind,
                                FunctionKind::Normal
                                    | FunctionKind::Generator
                                    | FunctionKind::Async
                                    | FunctionKind::AsyncGenerator
                            )
                    })
            }
            Instruction::EnterCatchScope => {
                // A normal completion of the try body skips the handler.
                let previous =
                    region.instruction(index.checked_sub(1).ok_or(BytecodeError::ControlFlow)?)?;
                if !matches!(previous, Instruction::Jump { .. }) {
                    return Err(BytecodeError::ControlFlow);
                }
                true
            }
            Instruction::StoreBlockFunction { name, src }
            | Instruction::Initialize { name, src }
            | Instruction::StoreName { name, src, .. } => self.name(name) && register(src),
            Instruction::DeleteName { dst, name }
            | Instruction::LoadName { dst, name, .. }
            | Instruction::TypeofName { dst, name, .. } => self.name(name) && register(dst),
            // The VM must also enforce the current frame's dynamic scope boundary.
            Instruction::RunField { .. }
            | Instruction::DerivedStart { .. }
            | Instruction::EnterScope
            | Instruction::LeaveScope
            | Instruction::InvalidAssignmentTarget
            | Instruction::CloneScope => true,
            _ => false,
        };
        if !valid {
            return Err(BytecodeError::Operand);
        }
        Ok(())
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
/// fixed table traversal charged before allocating the image. The scan
/// polls the host for cancellation but cannot produce a host error.
pub fn verify<H>(
    image: &Image,
    host: &H,
    budget: &mut Budget,
    bytes: &[u8],
    options: CompileOptions,
) -> Result<Analysis, Fault<Infallible>>
where
    H: Cancellation,
{
    let constants = bytes
        .get(image.constants().ok_or(Fault::Overflow)?)
        .ok_or(Fault::Capacity)?;
    let (constants, []) = constants.as_chunks::<CONSTANT_BYTES>() else {
        return Err(Fault::Bytecode(BytecodeError::Encoding));
    };
    for slot in constants {
        budget.poll(host).map_err(Stop::fault)?;
        match Constant::decode(slot).ok_or(Fault::Bytecode(BytecodeError::Encoding))? {
            Constant::String(text) => {
                image
                    .text(text)
                    .ok_or(Fault::Bytecode(BytecodeError::Constant))?;
            }
            Constant::BigInt(limbs) => {
                let range = image
                    .limbs(limbs)
                    .ok_or(Fault::Bytecode(BytecodeError::Constant))?;
                let data = bytes.get(range).ok_or(Fault::Capacity)?;
                if limbs.len != 0 && data.last_chunk::<4>().is_none_or(|word| *word == [0; 4]) {
                    return Err(Fault::Bytecode(BytecodeError::Constant));
                }
            }
            Constant::Undefined | Constant::Null | Constant::Boolean(_) | Constant::Number(_) => {}
            _ => return Err(Fault::Bytecode(BytecodeError::Encoding)),
        }
    }
    let code = bytes.get(image.instructions()).ok_or(Fault::Capacity)?;
    let (code, []) = code.as_chunks::<INSTRUCTION_BYTES>() else {
        return Err(Fault::Bytecode(BytecodeError::Encoding));
    };

    let functions = bytes
        .get(image.functions().ok_or(Fault::Overflow)?)
        .ok_or(Fault::Capacity)?;
    let (functions, []) = functions.as_chunks::<FUNCTION_BYTES>() else {
        return Err(Fault::Bytecode(BytecodeError::Encoding));
    };
    let source = bytes.get(..image.source()).ok_or(Fault::Capacity)?;
    let mut verifier = Verifier {
        image,
        bytes,
        constants,
        code,
        options,
        analysis: Analysis::default(),
        headers: functions,
    };
    let mut preceding = None;
    for slot in functions {
        budget.poll(host).map_err(Stop::fault)?;
        let function = Function::decode(slot).ok_or(Fault::Bytecode(BytecodeError::Encoding))?;
        if !valid_span(function.source_start, function.source_end, source)
            || (function.kind.is_class() && !function.strict)
            || (function.kind == FunctionKind::DefaultBase && function.length != 0)
            || (function.kind == FunctionKind::Initializer
                && (!function.strict || function.length != 0 || function.name.is_some()))
            || function.registers == 0
            || function.name.is_some_and(|id| !verifier.name(id))
            || ((options.strict || options.goal == Goal::Module) && !function.strict)
        {
            return Err(Fault::Bytecode(BytecodeError::Function));
        }
        let work = usize::try_from(function.registers).map_err(|_| Fault::Overflow)?;
        budget
            .spend(host, Resource::VerifyWork, work)
            .map_err(Stop::fault)?;
        // Reject an empty or out-of-bounds body before interpreting its
        // instructions as part of the preceding region.
        if function.entry.0 >= image.layout().instructions {
            return Err(Fault::Bytecode(BytecodeError::Function));
        }
        verifier.region(host, budget, function.entry.0, preceding)?;
        preceding = Some(function);
    }
    verifier.region(host, budget, image.layout().instructions, preceding)?;
    if image.sections().module_entries != 0 {
        verifier.analysis.requests = verify_module(host, budget, image, bytes)?;
    }
    budget.poll(host).map_err(Stop::fault)?;
    Ok(verifier.analysis)
}

fn valid_span(start: u32, end: u32, source: &[u8]) -> bool {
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
    start <= end && boundary(start) && boundary(end)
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
