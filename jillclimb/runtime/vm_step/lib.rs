//! Select one immediate step or an operation requiring host services.
#![no_std]

use core::convert::Infallible;
use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_buffers::{BufferHost, Buffers};
use jillclimb_bytecode::{
    BinaryOp, BytecodeError, CallKind, Condition, Constant, ConstantId, FunctionId, ImportPhase,
    Instruction, Limbs, MethodKind, ObjectCheck, Program, Register, Target, Text, UnaryOp,
};
use jillclimb_call::ErrorKind;
use jillclimb_cursor::{Block, Cursor};
use jillclimb_environment::{EnvironmentAccess, Environments};
use jillclimb_error_object::Diagnostic;
use jillclimb_functions::{Heritage, Invocation};
use jillclimb_heap::{ArgumentList, Heap, HeapHost};
use jillclimb_import_permission::{ImportHost, ImportPermission};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_jobs::{JobHost, Jobs};
use jillclimb_lexical::Bindings;
use jillclimb_method::Definition;
use jillclimb_operators::{binary, to_boolean, unary};
use jillclimb_policy::{Budget, Cancellation, Fault, Host};
use jillclimb_programs::{ProgramHost, Programs};
use jillclimb_regexp_host::PatternAccess;
use jillclimb_value::{ObjectId, PropertyKey, Value};
use jillclimb_vm_flow::{Input, Resume, Step, SuperCall, read};
use jillclimb_vm_function::{FunctionAction, Initializer};
use jillclimb_vm_iteration::Operation;
use jillclimb_vm_private::Private;
use jillclimb_vm_reference::{Binding, Name, Property, Resolved, Super};

pub enum Action<'a> {
    Direct(Step<Infallible>),
    SuperCall(SuperCall),
    Park,
    Await(Value),
    ImportMeta(Register),
    Enter(Scope),
    Leave,
    Heap(HeapAction<'a>),
}

impl<'a> Action<'a> {
    const fn property(op: Property) -> Self {
        Self::Heap(HeapAction::Property(PropertySource::Direct(op)))
    }

    pub fn select<H, B>(
        instruction: Instruction,
        slots: &'a [Value],
        args: &[Value],
        program: &Program<B>,
        heap: Option<&Heap<H>>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
        B: AsRef<[u8]>,
    {
        if let Instruction::AppendList { list, value } = instruction {
            return Self::list(slots, heap, list, ListUse::Append(value));
        }
        if let Instruction::CallList {
            dst,
            callee,
            list,
            kind,
        } = instruction
        {
            return Self::list(slots, heap, list, ListUse::Call { dst, callee, kind });
        }
        if let Instruction::Branch { test, when, target } = instruction {
            return Self::branch(slots, heap, test, when, target);
        }
        if let Instruction::RequireObject { src, kind } = instruction {
            return Self::require(slots, heap, src, Some(kind));
        }
        if let Instruction::RequireCallable { src } = instruction {
            return Self::require(slots, heap, src, None);
        }
        Self::immediate(instruction, slots, args, program, heap.is_some()).map_err(Fault::widen)
    }

    /// Register and program checks carry no host error payload.
    /// Keep this dispatch frame independent of that payload's size.
    fn immediate<B>(
        instruction: Instruction,
        slots: &'a [Value],
        args: &[Value],
        program: &Program<B>,
        has_heap: bool,
    ) -> Result<Self, Fault<Infallible>>
    where
        B: AsRef<[u8]>,
    {
        let action = match instruction {
            Instruction::RequireCoercible { src, property } => {
                if matches!(read(slots, src)?, Value::Null | Value::Undefined) {
                    let issue = match program.constant(property) {
                        Some(Constant::String(name)) => Issue::Destructure(name),
                        Some(Constant::Undefined) => {
                            Issue::Type("Cannot destructure null or undefined value")
                        }
                        _ => return Err(Fault::InvalidState),
                    };
                    Self::Heap(HeapAction::Issue(issue))
                } else {
                    Self::Direct(Step::Next)
                }
            }
            Instruction::PatternNext { src, start, end } => {
                if matches!(read(slots, src)?, Value::Undefined) {
                    Self::Heap(HeapAction::Issue(Issue::MissingNext(start, end)))
                } else {
                    Self::Direct(Step::Next)
                }
            }
            Instruction::Await { src, .. } => Self::Await(read(slots, src)?),
            Instruction::GeneratorStart
            | Instruction::Yield { .. }
            | Instruction::YieldResult { .. } => Self::Park,
            Instruction::EnterScope => Self::Enter(Scope::Block(Block::Lexical)),
            Instruction::EnterCatchScope => Self::Enter(Scope::Block(Block::Catch)),
            Instruction::EnterBody {
                parameter_expressions,
            } => Self::Enter(Scope::Body(parameter_expressions)),
            Instruction::LeaveScope => Self::Leave,
            Instruction::Handler { .. } | Instruction::DerivedStart { .. } => {
                Self::Direct(Step::Next)
            }
            Instruction::EnterWith { object } => Self::Heap(HeapAction::Context(
                ContextAction::EnterWith(read(slots, object)?),
            )),
            Instruction::PrepareHeritage { .. }
            | Instruction::DerivedClosure { .. }
            | Instruction::StaticInitializer { .. } => {
                return Self::class(slots, instruction);
            }
            Instruction::Closure { dst, function } => {
                return Self::closure(slots, dst, function, None);
            }
            Instruction::NamedClosure { dst, function, key } => {
                return Self::closure(slots, dst, function, Some(key));
            }
            Instruction::Rest { dst, start } => {
                Self::Heap(HeapAction::Function(FunctionAction::Rest(dst, start)))
            }
            Instruction::DefineMethod {
                object,
                key,
                function,
                kind,
            } => return Self::member(slots, object, key, function, Some(kind)),
            Instruction::AddField {
                class,
                key,
                function,
            } => {
                return Self::member(slots, class, key, function, None);
            }
            Instruction::RunField { index } => {
                Self::Heap(HeapAction::Function(FunctionAction::RunField(index)))
            }
            Instruction::Arguments { dst, mapped } => {
                Self::Heap(HeapAction::Function(FunctionAction::Arguments(dst, mapped)))
            }
            Instruction::Argument { dst, index } => {
                let index = usize::try_from(index).map_err(|_| Fault::Overflow)?;
                Self::Direct(Step::Write(
                    dst,
                    args.get(index).copied().unwrap_or(Value::Undefined),
                ))
            }
            Instruction::CopyDataProperties { dst, src, count } => {
                return Self::copy(slots, dst, src, count);
            }
            Instruction::RegExp {
                dst,
                pattern,
                flags,
            } => Self::Heap(HeapAction::Value(dst, ValueSource::RegExp(pattern, flags))),
            Instruction::Template { dst, .. } => {
                Self::Heap(HeapAction::Value(dst, ValueSource::Template))
            }
            Instruction::NewObject { dst } => Self::property(Property::Object(dst)),
            Instruction::NewArray { dst } => Self::property(Property::Array(dst)),
            Instruction::ToPropertyKey { dst, src } => {
                Self::property(Property::Key(dst, read(slots, src)?))
            }
            Instruction::GetProperty { dst, object, key }
            | Instruction::DeleteProperty {
                dst, object, key, ..
            } => {
                let object = read(slots, object)?;
                let key = read(slots, key)?;
                let op = if let Instruction::DeleteProperty { strict, .. } = instruction {
                    Property::Delete(dst, object, key, strict)
                } else {
                    Property::Get(dst, object, key)
                };
                Self::property(op)
            }
            Instruction::SetProperty {
                object, key, value, ..
            }
            | Instruction::DefineProperty { object, key, value } => {
                let object = read(slots, object)?;
                let key = read(slots, key)?;
                let value = read(slots, value)?;
                let op = if let Instruction::SetProperty { strict, .. } = instruction {
                    Property::Set(object, key, value, strict)
                } else {
                    Property::Define(object, key, value)
                };
                Self::property(op)
            }
            Instruction::Declare { .. } => Self::Heap(HeapAction::Context(ContextAction::Declare)),
            Instruction::DefinePrivateMethod {
                class,
                name,
                function,
                kind,
            } => {
                return Self::private(slots, class, name, Private::Define(function, kind));
            }
            Instruction::HasPrivate { dst, object, name } => {
                return Self::private(slots, object, name, Private::Has(dst));
            }
            Instruction::GetPrivate { dst, object, name } => {
                return Self::private(slots, object, name, Private::Get(dst));
            }
            Instruction::SetPrivate {
                object,
                name,
                value,
            }
            | Instruction::AddPrivate {
                object,
                name,
                value,
            } => {
                let value = read(slots, value)?;
                let op = if matches!(instruction, Instruction::AddPrivate { .. }) {
                    Private::Add(value)
                } else {
                    Private::Set(value)
                };
                return Self::private(slots, object, name, op);
            }
            Instruction::Initialize { name, src } => {
                Self::binding(Binding::Name(name, Name::Initialize(read(slots, src)?)))
            }
            Instruction::StoreName { name, src, strict } => {
                Self::binding(Binding::Name(name, Name::Store(read(slots, src)?, strict)))
            }
            Instruction::StoreBlockFunction { name, src } => {
                Self::binding(Binding::StoreBlockFunction(name, read(slots, src)?))
            }
            Instruction::StoreScriptFunction { name, src } => {
                Self::binding(Binding::StoreScriptFunction(name, read(slots, src)?))
            }
            Instruction::LoadName { name, dst, strict } => {
                Self::binding(Binding::Name(name, Name::Read(dst, strict)))
            }
            Instruction::TypeofName { name, dst, strict } => {
                Self::binding(Binding::Name(name, Name::Typeof(dst, strict)))
            }
            Instruction::DeleteName { name, dst } => {
                Self::binding(Binding::Name(name, Name::Delete(dst)))
            }
            Instruction::ResolveName { dst, name } => {
                Self::binding(Binding::Name(name, Name::Resolve(dst)))
            }
            Instruction::GetResolved {
                dst,
                reference,
                strict,
            } => Self::binding(Binding::Resolved(
                reference,
                Resolved::Read(dst, strict),
                slots,
            )),
            Instruction::WithBase { dst, reference } => {
                Self::binding(Binding::Resolved(reference, Resolved::Receiver(dst), slots))
            }
            Instruction::PutResolved {
                reference,
                value,
                strict,
            } => Self::binding(Binding::Resolved(
                reference,
                Resolved::Store(value, strict),
                slots,
            )),
            Instruction::StartList { list } => {
                let slot = private_cursor(slots, list)?;
                Self::Heap(HeapAction::Value(slot, ValueSource::List(None)))
            }
            Instruction::ForInStart {
                dst: cursor,
                object: value,
            }
            | Instruction::ForInNext {
                dst: value,
                enumerator: cursor,
            } => {
                let start = matches!(instruction, Instruction::ForInStart { .. });
                return enumeration(slots, cursor, value, start);
            }
            Instruction::CloneScope => Self::Enter(Scope::Iteration),
            Instruction::ImportMeta { dst } => Self::ImportMeta(dst),
            Instruction::SuperConstructor { dst } => Self::SuperCall(SuperCall::Constructor(dst)),
            Instruction::ConstructSuper { dst, callee, count } => {
                return invoke(slots, dst, callee, Operands::Window(CallKind::Super, count));
            }
            Instruction::ForwardSuper { dst, callee } => {
                return invoke(slots, dst, callee, Operands::ForwardSuper);
            }
            Instruction::BindThis { src } => {
                let Value::Object(receiver) = read(slots, src)? else {
                    return Err(Fault::InvalidState);
                };
                Self::SuperCall(SuperCall::Bind(receiver))
            }
            Instruction::SuperBase { dst } => {
                Self::Heap(HeapAction::Super(Super::Base(dst), slots))
            }
            Instruction::GetSuper { dst, reference } => {
                Self::Heap(HeapAction::Super(Super::Read(reference, dst), slots))
            }
            Instruction::SetSuper {
                reference,
                value,
                strict,
            } => Self::Heap(HeapAction::Super(
                Super::Store(reference, value, strict),
                slots,
            )),
            Instruction::DeleteSuper | Instruction::InvalidAssignmentTarget => {
                Self::Direct(Step::Error(ErrorKind::Reference))
            }
            Instruction::This { dst } => Self::Heap(HeapAction::Direct(Synchronous::This(dst))),
            Instruction::NewTarget { dst } => {
                Self::Heap(HeapAction::Direct(Synchronous::NewTarget(dst)))
            }
            Instruction::IteratorKey { .. }
            | Instruction::AsyncIteratorKey { .. }
            | Instruction::AsyncFromSync { .. }
            | Instruction::DisposeKey { .. }
            | Instruction::DisposeResult { .. }
            | Instruction::SuppressedError { .. } => return Self::protocol(instruction, slots),
            Instruction::SetPrototype { object, value } => {
                let object = read(slots, object)?;
                let value = read(slots, value)?;
                Self::Heap(HeapAction::Direct(Synchronous::SetPrototype(object, value)))
            }
            // Flow::call checks the original instruction and intrinsic for direct eval.
            Instruction::Call { dst, callee, count }
            | Instruction::CallEval {
                dst, callee, count, ..
            } => {
                return invoke(slots, dst, callee, Operands::Window(CallKind::Call, count));
            }
            Instruction::Construct { dst, callee, count } => {
                return invoke(
                    slots,
                    dst,
                    callee,
                    Operands::Window(CallKind::Construct, count),
                );
            }
            Instruction::Move { dst, src } => Self::Direct(Step::Write(dst, read(slots, src)?)),
            Instruction::Jump { target } => Self::Direct(Step::Jump(target)),
            Instruction::Throw { src } => Self::Direct(Step::Throw(read(slots, src)?)),
            Instruction::LoadConstant { dst, constant } => {
                let value = program.constant(constant).ok_or(Fault::InvalidState)?;
                return Self::constant(dst, value);
            }
            Instruction::Unary { .. }
            | Instruction::Binary { .. }
            | Instruction::ImportCall { .. }
            | Instruction::ToString { .. } => {
                return Self::expression(instruction, slots, has_heap);
            }
            Instruction::Return { src } => Self::Direct(Step::Return(read(slots, src)?)),
            // select handles these instructions before calling immediate.
            Instruction::AppendList { .. }
            | Instruction::CallList { .. }
            | Instruction::Branch { .. }
            | Instruction::RequireObject { .. }
            | Instruction::RequireCallable { .. } => return Err(Fault::InvalidState),
            _ => return Err(Fault::Unsupported),
        };
        Ok(action)
    }

    fn expression<E>(
        instruction: Instruction,
        slots: &[Value],
        has_heap: bool,
    ) -> Result<Self, Fault<E>> {
        let (dst, expression) = if let Instruction::Unary { dst, op, src } = instruction {
            let arg = read(slots, src)?;
            if !has_heap && op != UnaryOp::Typeof {
                return Ok(Self::Direct(Step::Write(dst, unary(op, arg)?)));
            }
            (dst, Expression::Unary(op, arg))
        } else if let Instruction::Binary {
            dst,
            op,
            left,
            right,
        } = instruction
        {
            let left = read(slots, left)?;
            let right = read(slots, right)?;
            if !has_heap && !matches!(op, BinaryOp::In | BinaryOp::InstanceOf) {
                return Ok(Self::Direct(Step::Write(dst, binary(op, left, right)?)));
            }
            (dst, Expression::Binary(op, left, right))
        } else if let Instruction::ImportCall {
            dst,
            specifier,
            options,
            phase,
        } = instruction
        {
            let request = jillclimb_module_import::Request {
                phase,
                specifier: read(slots, specifier)?,
                options: if phase == ImportPhase::Source {
                    Value::Undefined
                } else {
                    read(slots, options)?
                },
            };
            (dst, Expression::Import(request))
        } else if let Instruction::ToString { dst, src } = instruction {
            (dst, Expression::String(read(slots, src)?))
        } else {
            return Err(Fault::InvalidState);
        };
        Ok(Self::Heap(HeapAction::Expression(dst, expression)))
    }

    fn require<H>(
        slots: &[Value],
        heap: Option<&Heap<H>>,
        src: Register,
        check: Option<ObjectCheck>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let value = read(slots, src)?;
        if let Value::Object(id) = value {
            let kind = heap.ok_or(Fault::InvalidState)?.kind(id)?;
            if check.is_some() || kind.is_callable() {
                return Ok(Self::Direct(Step::Next));
            }
        }
        let issue = match check {
            None | Some(ObjectCheck::Object) => {
                return Ok(Self::Direct(Step::Error(ErrorKind::Type)));
            }
            Some(ObjectCheck::Iterator) => Issue::Iterator(value),
            Some(ObjectCheck::Close) => Issue::Type("iterator.return() did not return an object"),
            Some(ObjectCheck::Pattern) => {
                Issue::Type("Iterator result interface is not an object.")
            }
            Some(_) => return Err(Fault::InvalidState),
        };
        Ok(Self::Heap(HeapAction::Issue(issue)))
    }

    fn protocol(instruction: Instruction, slots: &[Value]) -> Result<Self, Fault<Infallible>> {
        let action = if let Instruction::AsyncFromSync {
            dst,
            iterator,
            next,
        } = instruction
        {
            let Value::Object(iterator) = read(slots, iterator)? else {
                return Err(Fault::InvalidState);
            };
            HeapAction::Value(
                dst,
                ValueSource::Iteration(Operation::AsyncFromSync(iterator, read(slots, next)?)),
            )
        } else if let Instruction::SuppressedError {
            dst,
            error,
            suppressed,
        } = instruction
        {
            HeapAction::Value(
                dst,
                ValueSource::Iteration(Operation::SuppressedError(
                    read(slots, error)?,
                    read(slots, suppressed)?,
                )),
            )
        } else if let Instruction::DisposeResult { dst, rejected } = instruction {
            let result = if rejected {
                Err(read(slots, dst)?)
            } else {
                Ok(())
            };
            HeapAction::Value(
                dst,
                ValueSource::Iteration(Operation::DisposeResult(result)),
            )
        } else if let Instruction::IteratorKey { dst } = instruction {
            HeapAction::Direct(Synchronous::Symbol(dst, WellKnownSymbol::Iterator))
        } else if let Instruction::AsyncIteratorKey { dst } = instruction {
            HeapAction::Direct(Synchronous::Symbol(dst, WellKnownSymbol::AsyncIterator))
        } else if let Instruction::DisposeKey { dst, asynchronous } = instruction {
            let key = if asynchronous {
                WellKnownSymbol::AsyncDispose
            } else {
                WellKnownSymbol::Dispose
            };
            HeapAction::Direct(Synchronous::Symbol(dst, key))
        } else {
            return Err(Fault::InvalidState);
        };
        Ok(Self::Heap(action))
    }

    fn list<H>(
        slots: &'a [Value],
        heap: Option<&Heap<H>>,
        cursor: jillclimb_bytecode::Cursor,
        usage: ListUse,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let slot = private_cursor(slots, cursor)?;
        let heap = heap.ok_or(Fault::InvalidState)?;
        let list = heap.argument_list(read(slots, slot)?)?;
        match usage {
            ListUse::Append(value) => {
                let item = read(slots, value)?;
                Ok(Self::Heap(HeapAction::Value(
                    slot,
                    ValueSource::List(Some((list, item))),
                )))
            }
            ListUse::Call { dst, callee, kind } => {
                invoke(slots, dst, callee, Operands::List(kind, list)).map_err(Fault::widen)
            }
        }
    }

    fn branch<H>(
        slots: &[Value],
        heap: Option<&Heap<H>>,
        test: Register,
        when: Condition,
        target: Target,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let value = read(slots, test)?;
        let nullish = matches!(value, Value::Undefined | Value::Null);
        let taken = match when {
            Condition::Truthy | Condition::Falsy => {
                let truthy = if let Some(heap) = heap {
                    jillclimb_coerce::to_boolean(heap, value)?
                } else {
                    to_boolean(value)?
                };
                truthy == (when == Condition::Truthy)
            }
            Condition::Nullish => nullish,
            Condition::NotNullish => !nullish,
            _ => return Err(Fault::Unsupported),
        };
        if taken {
            Ok(Self::Direct(Step::Jump(target)))
        } else {
            Ok(Self::Direct(Step::Next))
        }
    }

    fn class<E>(slots: &[Value], instruction: Instruction) -> Result<Self, Fault<E>> {
        if let Instruction::PrepareHeritage { dst, parent } = instruction {
            let value = read(slots, parent)?;
            if value == Value::Null {
                return Ok(Self::Direct(Step::Write(dst, Value::Null)));
            }
            if let Value::Object(id) = value {
                return Ok(Self::Heap(HeapAction::Property(PropertySource::Heritage(
                    dst, id,
                ))));
            }
            return Ok(Self::Direct(Step::Error(ErrorKind::Type)));
        }
        if let Instruction::StaticInitializer {
            dst,
            class,
            function,
        } = instruction
        {
            let Value::Object(class) = read(slots, class)? else {
                return Err(Fault::InvalidState);
            };
            let action = FunctionAction::Initialize(function, class, Initializer::Static(dst));
            return Ok(Self::Heap(HeapAction::Function(action)));
        }
        let Instruction::DerivedClosure {
            dst,
            function,
            heritage,
            named,
        } = instruction
        else {
            return Err(Fault::InvalidState);
        };
        let start = usize::try_from(heritage.0).map_err(|_| Fault::Overflow)?;
        let Some(&[parent, prototype, ref tail @ ..]) = slots.get(start..) else {
            return Err(Fault::InvalidState);
        };
        let parents = if let Value::Object(parent) = parent {
            let prototype = if let Value::Object(id) = prototype {
                Some(id)
            } else if prototype == Value::Null {
                None
            } else {
                return Ok(Self::Direct(Step::Error(ErrorKind::Type)));
            };
            Heritage::Constructor { parent, prototype }
        } else if parent == Value::Null && prototype == Value::Null {
            Heritage::Null
        } else {
            return Err(Fault::InvalidState);
        };
        let key = if named {
            Some(property_key(*tail.first().ok_or(Fault::InvalidState)?)?)
        } else {
            None
        };
        let action = FunctionAction::Closure(dst, function, key, Some(parents));
        Ok(Self::Heap(HeapAction::Function(action)))
    }

    fn closure<E>(
        slots: &[Value],
        dst: Register,
        function: FunctionId,
        key: Option<Register>,
    ) -> Result<Self, Fault<E>> {
        let name = if let Some(key) = key {
            Some(property_key(read(slots, key)?)?)
        } else {
            None
        };
        Ok(Self::Heap(HeapAction::Function(FunctionAction::Closure(
            dst, function, name, None,
        ))))
    }

    const fn binding(op: Binding<'a>) -> Self {
        Self::Heap(HeapAction::Binding(op))
    }

    fn private<E>(
        slots: &[Value],
        object: Register,
        name: ConstantId,
        op: Private,
    ) -> Result<Self, Fault<E>> {
        let receiver = read(slots, object)?;
        Ok(Self::binding(Binding::Private(name, receiver, op)))
    }

    fn member<E>(
        slots: &[Value],
        object: Register,
        key: Register,
        function: FunctionId,
        kind: Option<MethodKind>,
    ) -> Result<Self, Fault<E>> {
        let Value::Object(object) = read(slots, object)? else {
            return Err(Fault::InvalidState);
        };
        let key = property_key(read(slots, key)?)?;
        let action = if let Some(kind) = kind {
            FunctionAction::Method(function, Definition::Public { object, key, kind })
        } else {
            FunctionAction::Initialize(function, object, Initializer::Instance(key))
        };
        Ok(Self::Heap(HeapAction::Function(action)))
    }

    fn copy<E>(
        slots: &'a [Value],
        dst: Register,
        src: Register,
        count: u32,
    ) -> Result<Self, Fault<E>> {
        let first = usize::try_from(src.0).map_err(|_| Fault::Overflow)?;
        let count = usize::try_from(count).map_err(|_| Fault::Overflow)?;
        let tail = slots.get(first..).ok_or(Fault::InvalidState)?;
        let (&source, rest) = tail.split_first().ok_or(Fault::InvalidState)?;
        let excluded = rest.get(..count).ok_or(Fault::InvalidState)?;
        Ok(Self::Heap(HeapAction::Copy(
            read(slots, dst)?,
            source,
            excluded,
        )))
    }

    const fn constant<E>(dst: Register, constant: Constant) -> Result<Self, Fault<E>> {
        let value = match constant {
            Constant::Undefined => Value::Undefined,
            Constant::Null => Value::Null,
            Constant::Boolean(value) => Value::Boolean(value),
            Constant::Number(value) => Value::Number(value),
            Constant::String(text) => {
                return Ok(Self::Heap(HeapAction::Value(
                    dst,
                    ValueSource::String(text),
                )));
            }
            Constant::BigInt(limbs) => {
                return Ok(Self::Heap(HeapAction::Value(
                    dst,
                    ValueSource::Integer(limbs),
                )));
            }
            _ => return Err(Fault::InvalidState),
        };
        Ok(Self::Direct(Step::Write(dst, value)))
    }
}

/// Selecting a single scope entry keeps its storage futures and
/// function metadata off the guest instruction loop's poll stack.
pub enum Scope {
    Block(Block),
    Body(bool),
    Iteration,
}

impl Scope {
    pub async fn enter<H, B>(
        self,
        host: &H,
        budget: &mut Budget,
        env: &mut Environments<H>,
        context: &mut Cursor,
        program: &Program<B>,
    ) -> Result<(), Fault<H::EnvironmentError>>
    where
        H: Cancellation + EnvironmentAccess,
        B: AsRef<[u8]>,
    {
        match self {
            Self::Block(block) => pin!(context.enter(host, budget, env, block)).await,
            Self::Body(expressions) => {
                let id = context.function.ok_or(Fault::InvalidState)?;
                let strict = program.function(id).ok_or(Fault::InvalidState)?.strict;
                pin!(context.enter_body(host, budget, env, strict, expressions)).await
            }
            Self::Iteration => {
                if context.current == context.base || context.current == context.variable_scope {
                    return Err(Fault::InvalidState);
                }
                context.current = pin!(env.clone_scope(host, budget, context.current)).await?;
                Ok(())
            }
        }
    }
}

pub enum HeapAction<'a> {
    Issue(Issue),
    Context(ContextAction),
    Binding(Binding<'a>),
    Property(PropertySource),
    Expression(Register, Expression),
    Value(Register, ValueSource),
    Direct(Synchronous),
    Super(Super, &'a [Value]),
    Function(FunctionAction),
    Copy(Value, Value, &'a [Value]),
    ForInNext(Register, Value),
}

/// Current code and the retained programs of callable guest objects.
pub struct Code<'a, H: ProgramHost, B> {
    pub active: &'a Program<B>,
    pub retained: &'a Programs<H>,
    pub context: &'a mut Cursor,
}

/// A class heritage read uses the same resumable operation as ordinary
/// property access once the constructor's prototype key has been resolved.
pub enum PropertySource {
    Direct(Property),
    Heritage(Register, ObjectId),
}

impl PropertySource {
    fn resolve<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        programs: &Programs<H>,
    ) -> Result<Option<Property>, Fault<H::Error>>
    where
        H: HeapHost + ProgramHost,
    {
        let (dst, parent) = match self {
            Self::Direct(op) => return Ok(Some(op)),
            Self::Heritage(dst, parent) => (dst, parent),
        };
        let Some(key) = jillclimb_vm_function::prototype_key(host, budget, heap, programs, parent)?
        else {
            return Ok(None);
        };
        Ok(Some(Property::Get(
            dst,
            Value::Object(parent),
            Value::String(key),
        )))
    }
}

impl HeapAction<'_> {
    pub async fn run<H, B>(
        self,
        mut bindings: Bindings<'_, H>,
        code: Code<'_, H, B>,
        args: &[Value],
        integers: &mut BigInts<H>,
        buffers: &mut Buffers<H>,
        jobs: &mut Jobs<H>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost
            + PatternAccess<PatternError = <H as Host>::Error>
            + EnvironmentAccess<EnvironmentError = <H as Host>::Error>
            + BigIntHost
            + BufferHost
            + ProgramHost
            + JobHost
            + ImportHost,
        B: AsRef<[u8]>,
    {
        let host = bindings.host;
        let heap = &mut *bindings.heap;
        let budget = &mut *bindings.budget;
        let program = code.active;
        let programs = code.retained;
        let context = code.context;
        match self {
            Self::Issue(issue) => pin!(issue.throw(host, budget, heap, program)).await,
            Self::Context(action) => finish(pin!(action.run(bindings, context, program)).await),
            Self::Super(op, slots) => pin!(op.run(&mut bindings, slots, integers, buffers)).await,
            Self::Binding(op) => pin!(op.run(bindings, program, context)).await,
            Self::Property(source) => match source.resolve(host, budget, heap, programs) {
                Ok(Some(op)) => pin!(op.run(host, budget, heap, integers, buffers)).await,
                Ok(None) => Ok(Step::Error(ErrorKind::Type)),
                Err(error) => Err(error),
            },
            Self::Expression(dst, op) => {
                let referrer = if matches!(op, Expression::Import(..))
                    && heap.realm() == jillclimb_value::RealmId::PRIMARY
                    && host.imports().granted()
                    && let Some(id) = context.code
                {
                    programs.source_of(id)?.map(|source| source.0)
                } else {
                    None
                };
                let caller = jillclimb_module_import::Caller { referrer, jobs };
                pin!(op.run(host, budget, heap, integers, dst, caller)).await
            }
            Self::Value(dst, source) => {
                match pin!(source.read(host, budget, heap, integers, program, context)).await {
                    Ok(value) => Ok(Step::Write(dst, value)),
                    Err(error) => Err(error),
                }
            }
            Self::Function(op) => {
                finish(pin!(op.run(bindings, program, context, args, programs)).await)
            }
            Self::Direct(op) => finish(op.run(&mut bindings)),
            Self::Copy(target, source, excluded) => {
                pin!(copy(host, budget, heap, target, source, excluded)).await
            }
            Self::ForInNext(dst, cursor) => {
                pin!(for_in_next(host, budget, heap, cursor, dst)).await
            }
        }
    }
}

/// Establish the environments for the next instruction. Keep storage
/// futures off the poll stack of ordinary property operations.
pub enum ContextAction {
    Declare,
    EnterWith(Value),
}

impl ContextAction {
    async fn run<H, B>(
        self,
        mut bindings: Bindings<'_, H>,
        context: &mut Cursor,
        program: &Program<B>,
    ) -> Result<Step<Infallible>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
        B: AsRef<[u8]>,
    {
        match self {
            Self::EnterWith(value) => {
                if jillclimb_vm_reference::strict_frame(program, context.function)? {
                    return Err(Fault::Bytecode(BytecodeError::Operand));
                }
                pin!(enter_with(bindings, context, value)).await
            }
            Self::Declare => Ok(
                match pin!(bindings.instantiate(program, context.pc)).await? {
                    Ok(next) => Step::Jump(next),
                    Err(kind) => Step::Error(kind),
                },
            ),
        }
    }
}

/// Diagnostics run only after the corresponding protocol check has failed.
/// Source ranges refer to the active, verified program, including eval code.
pub enum Issue {
    Type(&'static str),
    Iterator(Value),
    Destructure(Text),
    MissingNext(u32, u32),
}

impl Issue {
    async fn throw<H, B>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        program: &Program<B>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
        B: AsRef<[u8]>,
    {
        let id = match self {
            Self::Type(message) => {
                pin!(Diagnostic::Type(message).create(host, budget, heap)).await?
            }
            Self::Iterator(value) => {
                let message = jillclimb_error_object::TypeMessage {
                    before: "Iterator result ",
                    value,
                    after: " is not an object",
                };
                pin!(message.create(host, budget, heap)).await?
            }
            Self::Destructure(key) => {
                let units = program.text(key).ok_or(Fault::InvalidState)?;
                let message = Diagnostic::Type("Cannot destructure property '");
                pin!(message.with_units(
                    host,
                    budget,
                    heap,
                    units,
                    "' from null or undefined value"
                ))
                .await?
            }
            Self::MissingNext(start, end) => {
                let start = usize::try_from(start).map_err(|_| Fault::Overflow)?;
                let end = usize::try_from(end).map_err(|_| Fault::Overflow)?;
                let bytes = program
                    .encoded_source_bytes()
                    .and_then(|b| b.get(start..end))
                    .ok_or(Fault::InvalidState)?;
                budget.charge_fuel(host, bytes.len()).await?;
                let text = str::from_utf8(bytes).map_err(|_| Fault::InvalidState)?;
                let units = program.source_encoding().text(text).units();
                let message = Diagnostic::Type("undefined is not a function (near '...");
                pin!(message.with_units(host, budget, heap, units, "...')")).await?
            }
        };
        Ok(Step::Throw(Value::Object(id)))
    }
}

/// Operations that need a realm but cannot suspend or call guest code.
pub enum Synchronous {
    This(Register),
    NewTarget(Register),
    Symbol(Register, WellKnownSymbol),
    SetPrototype(Value, Value),
}

impl Synchronous {
    fn run<H>(self, bindings: &mut Bindings<'_, H>) -> Result<Step<Infallible>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        let step = match self {
            Self::Symbol(dst, key) => {
                Step::Write(dst, Value::Symbol(bindings.heap.well_known(key)?))
            }
            Self::SetPrototype(object, value) => {
                let Value::Object(id) = object else {
                    return Err(Fault::InvalidState);
                };
                let parent = if let Value::Object(parent) = value {
                    Some(parent)
                } else if matches!(value, Value::Null) {
                    None
                } else {
                    return Ok(Step::Next);
                };
                if !bindings
                    .heap
                    .set_prototype(bindings.host, bindings.budget, id, parent)?
                {
                    return Err(Fault::InvalidState);
                }
                Step::Next
            }
            Self::This(dst) | Self::NewTarget(dst) => {
                let binding = bindings
                    .env
                    .this(bindings.host, bindings.budget, bindings.scope)?;
                let value = if matches!(self, Self::NewTarget(_)) {
                    let binding = binding.ok_or(Fault::InvalidState)?;
                    if let Some(target) = binding.new_target {
                        Value::Object(target)
                    } else {
                        Value::Undefined
                    }
                } else if let Some(binding) = binding {
                    let Some(receiver) = binding.receiver() else {
                        return Ok(Step::Error(ErrorKind::Reference));
                    };
                    receiver
                } else {
                    Value::Object(bindings.heap.intrinsic(Intrinsic::Global)?)
                };
                Step::Write(dst, value)
            }
        };
        Ok(step)
    }
}

/// Operations that produce one register value without calling guest code.
/// Keep their fallible growth paths off the heap dispatcher's poll stack.
pub enum ValueSource {
    Iteration(Operation),
    List(Option<(ArgumentList, Value)>),
    String(Text),
    Integer(Limbs),
    RegExp(ConstantId, ConstantId),
    Template,
}

impl ValueSource {
    async fn read<H, B>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        integers: &mut BigInts<H>,
        program: &Program<B>,
        context: &Cursor,
    ) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost + PatternAccess<PatternError = <H as Host>::Error> + BigIntHost,
        B: AsRef<[u8]>,
    {
        match self {
            Self::Iteration(op) => pin!(op.run(host, budget, heap, integers)).await,
            Self::List(item) => {
                if let Some((_, Value::BigInt(id))) = item {
                    integers.get(id)?;
                }
                pin!(heap.reserve(host, budget, 1, 0)).await?;
                let list = heap.extend_list(host, budget, item)?;
                Ok(list.token())
            }
            Self::RegExp(pattern, flags) => pin!(jillclimb_regexp_literal::create(
                host, budget, heap, program, pattern, flags
            ))
            .await
            .map(Value::Object),
            Self::Template => {
                let Some(code) = context.code else {
                    return Err(Fault::InvalidState);
                };
                pin!(jillclimb_template::get(
                    host, budget, heap, program, code, context.pc
                ))
                .await
                .map(Value::Object)
            }
            Self::String(text) => pin!(jillclimb_lexical::intern_text(
                host, budget, heap, program, text
            ))
            .await
            .map(Value::String),
            Self::Integer(limbs) => {
                let Some(words) = program.limbs(limbs) else {
                    return Err(Fault::InvalidState);
                };
                pin!(jillclimb_bigint_ops::constant(
                    host, budget, integers, words
                ))
                .await
                .map(Value::BigInt)
            }
        }
    }
}

/// Expressions that can allocate or request guest coercions after reading their operands.
pub enum Expression {
    PrimitiveCallee,
    Unary(UnaryOp, Value),
    Binary(BinaryOp, Value, Value),
    Import(jillclimb_module_import::Request),
    String(Value),
}

impl Expression {
    async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        integers: &mut BigInts<H>,
        dst: Register,
        caller: jillclimb_module_import::Caller<'_, H>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost + JobHost + ImportHost,
    {
        let step = match self {
            Self::PrimitiveCallee => {
                let issue = Diagnostic::Type("Function expected");
                let id = pin!(issue.create(host, budget, heap)).await?;
                return Ok(Step::Throw(Value::Object(id)));
            }
            Self::Unary(op, arg) => {
                pin!(jillclimb_operand::begin_unary(
                    host, budget, heap, integers, op, arg
                ))
                .await?
            }
            Self::Binary(op, left, right) => {
                pin!(jillclimb_operand::begin_binary(
                    host, budget, heap, integers, op, left, right
                ))
                .await?
            }
            Self::Import(request) => {
                return pin!(import(host, budget, heap, integers, dst, caller, request)).await;
            }
            Self::String(value) => {
                pin!(jillclimb_operand::begin_string(
                    host, budget, heap, integers, value
                ))
                .await?
            }
        };
        Ok(Step::operation(Some(dst), step.map_resume(Resume::Operand)))
    }
}

#[derive(Clone, Copy)]
enum Operands {
    Window(CallKind, u32),
    List(CallKind, ArgumentList),
    ForwardSuper,
}

#[derive(Clone, Copy)]
enum ListUse {
    Append(Register),
    Call {
        dst: Register,
        callee: Register,
        kind: CallKind,
    },
}

/// Widen a completed operation outside the async poll frame.
fn finish<E>(result: Result<Step<Infallible>, Fault<E>>) -> Result<Step, Fault<E>> {
    match result {
        Ok(step) => Ok(step.into()),
        Err(fault) => Err(fault),
    }
}

fn property_key<E>(value: Value) -> Result<PropertyKey, Fault<E>> {
    PropertyKey::from_value(value).ok_or(Fault::InvalidState)
}

// Stack::top slices the frame to the exact verified register count,
// excluding arguments, other frames and excess host capacity.
fn private_cursor<E>(
    slots: &[Value],
    cursor: jillclimb_bytecode::Cursor,
) -> Result<Register, Fault<E>> {
    let width = u32::try_from(slots.len()).map_err(|_| Fault::Overflow)?;
    cursor.register(width).ok_or(Fault::InvalidState)
}

fn enumeration<E>(
    slots: &[Value],
    cursor: jillclimb_bytecode::Cursor,
    value: Register,
    start: bool,
) -> Result<Action<'_>, Fault<E>> {
    let cursor = private_cursor(slots, cursor)?;
    let operation = if start {
        HeapAction::Value(
            cursor,
            ValueSource::Iteration(Operation::ForInStart(read(slots, value)?)),
        )
    } else {
        HeapAction::ForInNext(value, read(slots, cursor)?)
    };
    Ok(Action::Heap(operation))
}

async fn for_in_next<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    cursor: Value,
    dst: Register,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(jillclimb_enumerate::begin(host, budget, heap, cursor)).await?;
    Ok(Step::operation(
        Some(dst),
        step.map_resume(Resume::enumerate),
    ))
}

async fn copy<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: Value,
    source: Value,
    excluded: &[Value],
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(jillclimb_copy_properties::begin(
        host, budget, heap, target, source, excluded
    ))
    .await?;
    Ok(Step::operation(None, step.map_resume(Resume::Copy)))
}

fn invoke(
    slots: &[Value],
    dst: Register,
    callee: Register,
    args: Operands,
) -> Result<Action<'_>, Fault<Infallible>> {
    let value = read(slots, callee)?;
    let kind = match args {
        Operands::Window(kind, _) | Operands::List(kind, _) => kind,
        Operands::ForwardSuper => CallKind::Super,
    };
    let construct = match kind {
        CallKind::Call | CallKind::Eval | CallKind::StrictEval => false,
        CallKind::Construct | CallKind::Super => true,
        _ => return Err(Fault::Bytecode(BytecodeError::Operand)),
    };
    let Value::Object(id) = value else {
        if construct {
            return Ok(Action::Direct(Step::Error(ErrorKind::Type)));
        }
        return Ok(Action::Heap(HeapAction::Expression(
            dst,
            Expression::PrimitiveCallee,
        )));
    };
    let mut first = usize::try_from(callee.0)
        .map_err(|_| Fault::Overflow)?
        .checked_add(1)
        .ok_or(Fault::Overflow)?;
    let receiver = if construct {
        Value::Undefined
    } else {
        let receiver = *slots.get(first).ok_or(Fault::InvalidState)?;
        first = first.checked_add(1).ok_or(Fault::Overflow)?;
        receiver
    };
    let input = match args {
        Operands::Window(_, count) => Input::Registers {
            first,
            count: usize::try_from(count).map_err(|_| Fault::Overflow)?,
        },
        Operands::List(_, list) => Input::List(list),
        Operands::ForwardSuper => Input::Native(jillclimb_call::Source::Skip(0)),
    };
    let target = Invocation {
        callee: id,
        receiver,
        new_target: construct.then_some(id),
        destination: Some(dst),
    };
    if kind == CallKind::Super {
        Ok(Action::SuperCall(SuperCall::Invoke(target, input)))
    } else {
        Ok(Action::Direct(Step::Call(target, input)))
    }
}

/// Map the import continuation in its own polling frame.
async fn import<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    dst: Register,
    caller: jillclimb_module_import::Caller<'_, H>,
    request: jillclimb_module_import::Request,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + BigIntHost + JobHost + ImportHost,
{
    let step = pin!(jillclimb_module_import::begin(
        host, budget, heap, integers, caller, request
    ))
    .await?;
    Ok(Step::operation(Some(dst), step.map_resume(Resume::from)))
}

/// Stage a fresh primitive wrapper and its object environment together.
/// A failed `ToObject` must leave the cursor at its original handler depth.
async fn enter_with<H>(
    bindings: Bindings<'_, H>,
    context: &mut Cursor,
    value: Value,
) -> Result<Step<Infallible>, Fault<H::Error>>
where
    H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
{
    if matches!(value, Value::Null | Value::Undefined) {
        return Ok(Step::Error(ErrorKind::Type));
    }
    let depth = context.depth.checked_add(1).ok_or(Fault::Overflow)?;
    let Bindings {
        host,
        budget,
        heap,
        env,
        scope,
    } = bindings;
    pin!(env.reserve_with(host, budget, 1, async |budget| {
        if !matches!(value, Value::Object(_)) {
            pin!(heap.reserve(host, budget, 1, 0)).await?;
        }
        Ok(())
    }))
    .await?;
    let mut batch = heap.batch();
    let object = jillclimb_to_object::to_object_in(host, budget, &mut batch, value)?
        .ok_or(Fault::InvalidState)?;
    let current = env.nest_with(host, budget, scope, object)?;
    batch.commit();
    context.current = current;
    context.depth = depth;
    Ok(Step::Next)
}
