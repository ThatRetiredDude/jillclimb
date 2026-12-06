//! Select one immediate step or an operation requiring host services.
#![no_std]
#![forbid(unsafe_code)]

use core::convert::Infallible;
use core::pin::pin;

use bigint_store::{BigIntHost, BigInts};
use builtin::BuiltinHost;
use bytecode::{
    BinaryOp, Condition, Constant, ConstantId, FunctionId, Instruction, Limbs, MethodKind, Program,
    Register, Text, UnaryOp,
};
use call::ErrorKind;
use cursor::Cursor;
use environment::EnvironmentHost;
use functions::{Closure, Invocation};
use heap::{Heap, HeapHost};
use intrinsic::{Intrinsic, WellKnownSymbol};
use lexical::Bindings;
use method::Definition;
use operators::{binary, to_boolean, unary};
use policy::{Budget, Fault};
use value::{PropertyKey, Value};
use vm_flow::{Input, Resume, Step, read};
use vm_reference::{Name, Property};

pub enum Action<'a> {
    Direct(Step<Infallible>),
    Enter,
    EnterBody(bool),
    Leave,
    Clone,
    Heap(HeapAction<'a>),
}

impl<'a> Action<'a> {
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
        let action = match instruction {
            Instruction::EnterScope => Self::Enter,
            Instruction::EnterBody {
                parameter_expressions,
            } => Self::EnterBody(parameter_expressions),
            Instruction::LeaveScope => Self::Leave,
            Instruction::Handler { .. } => Self::Direct(Step::Next),
            // TODO(anp) Supply the remaining object and iteration operations.
            Instruction::RegExp { .. }
            | Instruction::AsyncFromSync { .. }
            | Instruction::YieldResult { .. }
            | Instruction::AddField { .. }
            | Instruction::RunField { .. }
            | Instruction::ResolveName { .. }
            | Instruction::GetResolved { .. }
            | Instruction::PutResolved { .. }
            | Instruction::EnterWith { .. }
            | Instruction::WithBase { .. }
            | Instruction::StartList { .. }
            | Instruction::AppendList { .. }
            | Instruction::CallList { .. }
            | Instruction::DisposeResult { .. }
            | Instruction::CallEval { .. }
            | Instruction::Template { .. }
            | Instruction::GeneratorStart
            | Instruction::Yield { .. }
            | Instruction::Await { .. }
            | Instruction::DeleteProperty { .. } => return Err(Fault::Unsupported),
            Instruction::Closure { dst, function } => {
                return Self::closure(slots, dst, function, None);
            }
            Instruction::NamedClosure { dst, function, key } => {
                return Self::closure(slots, dst, function, Some(key));
            }
            Instruction::Rest { dst, start } => Self::Heap(HeapAction::Rest(dst, start)),
            Instruction::DefineMethod {
                object,
                key,
                function,
                kind,
            } => return Self::method(slots, object, key, function, kind),
            Instruction::Arguments { dst, mapped } => {
                Self::Heap(HeapAction::Arguments(dst, mapped))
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
            Instruction::NewObject { dst } => {
                Self::Heap(HeapAction::Property(Property::Object(dst)))
            }
            Instruction::NewArray { dst } => Self::Heap(HeapAction::Property(Property::Array(dst))),
            Instruction::GetProperty { dst, object, key } => Self::Heap(HeapAction::Property(
                Property::Get(dst, read(slots, object)?, read(slots, key)?),
            )),
            Instruction::SetProperty {
                object,
                key,
                value,
                strict,
            } => Self::Heap(HeapAction::Property(Property::Set(
                read(slots, object)?,
                read(slots, key)?,
                read(slots, value)?,
                strict,
            ))),
            Instruction::DefineProperty { object, key, value } => Self::Heap(HeapAction::Property(
                Property::Define(read(slots, object)?, read(slots, key)?, read(slots, value)?),
            )),
            Instruction::Declare { .. } => Self::Heap(HeapAction::Declare),
            Instruction::Initialize { name, src } => {
                Self::Heap(HeapAction::Name(name, Name::Initialize(read(slots, src)?)))
            }
            Instruction::StoreName { name, src, strict } => Self::Heap(HeapAction::Name(
                name,
                Name::Store(read(slots, src)?, strict),
            )),
            Instruction::StoreBlockFunction { name, src } => {
                Self::Heap(HeapAction::StoreBlockFunction(name, read(slots, src)?))
            }
            Instruction::LoadName { name, dst } => {
                Self::Heap(HeapAction::Name(name, Name::Read(dst)))
            }
            Instruction::TypeofName { name, dst } => {
                Self::Heap(HeapAction::Name(name, Name::Typeof(dst)))
            }
            Instruction::DeleteName { name, dst } => {
                Self::Heap(HeapAction::Name(name, Name::Delete(dst)))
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
            Instruction::CloneScope => Self::Clone,
            Instruction::This { dst } => Self::Heap(HeapAction::This(dst)),
            Instruction::NewTarget { dst } => Self::Heap(HeapAction::NewTarget(dst)),
            Instruction::IteratorKey { .. }
            | Instruction::AsyncIteratorKey { .. }
            | Instruction::DisposeKey { .. }
            | Instruction::RequireCallable { .. }
            | Instruction::RequireObject { .. }
            | Instruction::SuppressedError { .. } => {
                return Self::protocol(instruction, slots, heap);
            }
            Instruction::SetPrototype { object, value } => Self::Heap(HeapAction::SetPrototype(
                read(slots, object)?,
                read(slots, value)?,
            )),
            Instruction::ToPropertyKey { dst, src } => {
                Self::Heap(HeapAction::PropertyKey(dst, read(slots, src)?))
            }
            Instruction::ToString { dst, src } => Self::Heap(HeapAction::Expression(
                dst,
                Expression::String(read(slots, src)?),
            )),
            Instruction::Call { dst, callee, count }
            | Instruction::Construct { dst, callee, count } => {
                let construct = matches!(instruction, Instruction::Construct { .. });
                Self::Direct(invoke(slots, dst, callee, count, construct)?)
            }
            Instruction::Move { dst, src } => Self::Direct(Step::Write(dst, read(slots, src)?)),
            Instruction::Jump { target } => Self::Direct(Step::Jump(target)),
            Instruction::Branch { test, when, target } => {
                if taken(slots, test, when, heap)? {
                    Self::Direct(Step::Jump(target))
                } else {
                    Self::Direct(Step::Next)
                }
            }
            Instruction::Throw { src } => Self::Direct(Step::Throw(read(slots, src)?)),
            Instruction::LoadConstant { dst, constant } => {
                let value = program.constant(constant).ok_or(Fault::InvalidState)?;
                return Self::constant(dst, value);
            }
            Instruction::Unary { dst, op, src } => {
                let arg = read(slots, src)?;
                if op == UnaryOp::Typeof || heap.is_some() {
                    Self::Heap(HeapAction::Expression(dst, Expression::Unary(op, arg)))
                } else {
                    Self::Direct(Step::Write(dst, unary(op, arg)?))
                }
            }
            Instruction::Binary {
                dst,
                op,
                left,
                right,
            } => {
                let left = read(slots, left)?;
                let right = read(slots, right)?;
                if heap.is_some() || matches!(op, BinaryOp::In | BinaryOp::InstanceOf) {
                    Self::Heap(HeapAction::Expression(
                        dst,
                        Expression::Binary(op, left, right),
                    ))
                } else {
                    Self::Direct(Step::Write(dst, binary(op, left, right)?))
                }
            }
            Instruction::Return { src } => Self::Direct(Step::Return(read(slots, src)?)),
            _ => return Err(Fault::InvalidState),
        };
        Ok(action)
    }

    fn protocol<H>(
        instruction: Instruction,
        slots: &[Value],
        heap: Option<&Heap<H>>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Instruction::RequireObject { src } | Instruction::RequireCallable { src } =
            instruction
        {
            if let Value::Object(id) = read(slots, src)? {
                let kind = heap.ok_or(Fault::InvalidState)?.kind(id)?;
                if matches!(instruction, Instruction::RequireObject { .. }) || kind.is_callable() {
                    return Ok(Self::Direct(Step::Next));
                }
            }
            return Ok(Self::Direct(Step::Error(ErrorKind::Type)));
        }
        let action = if let Instruction::SuppressedError {
            dst,
            error,
            suppressed,
        } = instruction
        {
            HeapAction::SuppressedError(dst, read(slots, error)?, read(slots, suppressed)?)
        } else if let Instruction::IteratorKey { dst } = instruction {
            HeapAction::Symbol(dst, WellKnownSymbol::Iterator)
        } else if let Instruction::AsyncIteratorKey { dst } = instruction {
            HeapAction::Symbol(dst, WellKnownSymbol::AsyncIterator)
        } else if let Instruction::DisposeKey { dst, asynchronous } = instruction {
            let key = if asynchronous {
                WellKnownSymbol::AsyncDispose
            } else {
                WellKnownSymbol::Dispose
            };
            HeapAction::Symbol(dst, key)
        } else {
            return Err(Fault::InvalidState);
        };
        Ok(Self::Heap(action))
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
        Ok(Self::Heap(HeapAction::Closure(dst, function, name)))
    }

    fn method<E>(
        slots: &[Value],
        object: Register,
        key: Register,
        function: FunctionId,
        kind: MethodKind,
    ) -> Result<Self, Fault<E>> {
        let Value::Object(object) = read(slots, object)? else {
            return Err(Fault::InvalidState);
        };
        let key = property_key(read(slots, key)?)?;
        let definition = Definition { object, key, kind };
        Ok(Self::Heap(HeapAction::Method(function, definition)))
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
            Constant::String(text) => return Ok(Self::Heap(HeapAction::Literal(dst, text))),
            Constant::BigInt(limbs) => return Ok(Self::Heap(HeapAction::Integer(dst, limbs))),
            _ => return Err(Fault::InvalidState),
        };
        Ok(Self::Direct(Step::Write(dst, value)))
    }
}

pub enum HeapAction<'a> {
    Declare,
    Name(ConstantId, Name),
    StoreBlockFunction(ConstantId, Value),
    Property(Property),
    Expression(Register, Expression),
    Literal(Register, Text),
    Integer(Register, Limbs),
    This(Register),
    NewTarget(Register),
    Closure(Register, FunctionId, Option<PropertyKey>),
    Method(FunctionId, Definition),
    Rest(Register, u32),
    Copy(Value, Value, &'a [Value]),
    Arguments(Register, bool),
    ForInStart(Register, Value),
    ForInNext(Register, Value),
    Symbol(Register, WellKnownSymbol),
    SuppressedError(Register, Value, Value),
    SetPrototype(Value, Value),
    PropertyKey(Register, Value),
}

impl HeapAction<'_> {
    pub async fn run<H, B>(
        self,
        mut bindings: Bindings<'_, H>,
        program: &Program<B>,
        context: &Cursor,
        args: &[Value],
        integers: &mut BigInts<H>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: BuiltinHost + EnvironmentHost + BigIntHost,
        B: AsRef<[u8]>,
    {
        let host = bindings.host;
        let heap = &mut *bindings.heap;
        let budget = &mut *bindings.budget;
        let direct: Step<Infallible> = match self {
            Self::Declare => match pin!(bindings.instantiate(program, context.pc)).await? {
                Ok(next) => Step::Jump(next),
                Err(kind) => Step::Error(kind),
            },
            Self::Name(id, op) => return pin!(op.run(&mut bindings, program, id)).await,
            Self::StoreBlockFunction(id, value) => {
                // Only a nested lexical scope can project a function. Use
                // the frame's variable environment without moving its cursor.
                if context.depth == 0 || context.current == context.variable_scope {
                    return Err(Fault::InvalidState);
                }
                bindings.scope = context.variable_scope;
                let op = Name::StoreBlockFunction(context.base, value);
                return pin!(op.run(&mut bindings, program, id)).await;
            }
            Self::Property(op) => return pin!(op.run(host, budget, heap)).await,
            Self::Expression(dst, op) => {
                return pin!(op.run(host, budget, heap, integers, dst)).await;
            }
            Self::Literal(dst, text) => {
                let id = pin!(lexical::intern_text(host, budget, heap, program, text)).await?;
                Step::Write(dst, Value::String(id))
            }
            Self::Integer(dst, limbs) => {
                let words = program.limbs(limbs).ok_or(Fault::InvalidState)?;
                let id = pin!(bigint_ops::constant(host, budget, integers, words)).await?;
                Step::Write(dst, Value::BigInt(id))
            }
            Self::This(dst) => {
                let value =
                    if let Some(binding) = bindings.env.this(host, budget, bindings.scope)? {
                        binding.this
                    } else {
                        Value::Object(heap.intrinsic(Intrinsic::Global)?)
                    };
                Step::Write(dst, value)
            }
            Self::NewTarget(dst) => {
                let binding = bindings
                    .env
                    .this(host, budget, bindings.scope)?
                    .ok_or(Fault::InvalidState)?;
                let value = if let Some(id) = binding.new_target {
                    Value::Object(id)
                } else {
                    Value::Undefined
                };
                Step::Write(dst, value)
            }
            Self::Closure(dst, function, key) => {
                let meta = program.function(function).ok_or(Fault::InvalidState)?;
                let closure = capture(context, function)?;
                let id = if let Some(key) = key {
                    pin!(method::create_named(host, budget, heap, closure, meta, key)).await?
                } else {
                    let name = if let Some(id) = meta.name {
                        Some(pin!(lexical::intern_name(host, budget, heap, program, id)).await?)
                    } else {
                        None
                    };
                    pin!(closure.create(host, budget, heap, meta, name)).await?
                };
                Step::Write(dst, Value::Object(id))
            }
            Self::Method(function, definition) => {
                let meta = program.function(function).ok_or(Fault::InvalidState)?;
                let closure = capture(context, function)?;
                if pin!(definition.install(host, budget, heap, closure, meta)).await? {
                    Step::Next
                } else {
                    Step::Error(ErrorKind::Type)
                }
            }
            Self::Copy(target, source, excluded) => {
                return pin!(copy(host, budget, heap, target, source, excluded)).await;
            }
            Self::Rest(dst, start) => {
                let id = pin!(functions::rest(host, budget, heap, args, start)).await?;
                Step::Write(dst, Value::Object(id))
            }
            Self::Arguments(dst, mapped) => {
                let function = context.function.ok_or(Fault::InvalidState)?;
                let meta = program.function(function).ok_or(Fault::InvalidState)?;
                // Sloppy functions with parameter expressions start in a
                // separate parameter environment above the function scope.
                let separate = !meta.strict
                    && !mapped
                    && matches!(
                        program.instruction(meta.entry),
                        Some(Instruction::EnterScope)
                    );
                if bindings.scope != context.current {
                    return Err(Fault::InvalidState);
                }
                context.check_parameters(bindings.env, separate)?;
                let callee = context.callee.ok_or(Fault::InvalidState)?;
                let object = pin!(arguments::create(
                    &mut bindings,
                    program,
                    function,
                    callee,
                    args,
                    mapped,
                ))
                .await?;
                Step::Write(dst, Value::Object(object))
            }
            Self::ForInStart(dst, object) => {
                let cursor = pin!(enumerate::start(host, budget, heap, object)).await?;
                Step::Write(dst, cursor)
            }
            Self::ForInNext(dst, cursor) => {
                let key = pin!(enumerate::next(host, budget, heap, cursor)).await?;
                Step::Write(dst, key)
            }
            Self::Symbol(dst, key) => Step::Write(dst, Value::Symbol(heap.well_known(key)?)),
            Self::SuppressedError(dst, error, suppressed) => {
                let id = pin!(error_object::suppressed(
                    host, budget, heap, error, suppressed
                ))
                .await?;
                Step::Write(dst, Value::Object(id))
            }
            Self::SetPrototype(object, value) => {
                let Value::Object(id) = object else {
                    return Err(Fault::InvalidState);
                };
                if matches!(value, Value::Null | Value::Object(_)) {
                    let prototype = if let Value::Object(id) = value {
                        Some(id)
                    } else {
                        None
                    };
                    if !heap.set_prototype(host, budget, id, prototype)? {
                        return Err(Fault::InvalidState);
                    }
                }
                Step::Next
            }
            Self::PropertyKey(dst, value) => {
                let key = pin!(coerce::to_property_key(host, budget, heap, value)).await?;
                let value = match key {
                    PropertyKey::String(id) => Value::String(id),
                    PropertyKey::Symbol(id) => Value::Symbol(id),
                };
                Step::Write(dst, value)
            }
        };
        Ok(direct.into())
    }
}

/// Operators and template substitutions may request guest coercions.
pub enum Expression {
    Unary(UnaryOp, Value),
    Binary(BinaryOp, Value, Value),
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
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let step = match self {
            Self::Unary(op, arg) => {
                pin!(operand::begin_unary(host, budget, heap, integers, op, arg)).await?
            }
            Self::Binary(op, left, right) => {
                pin!(operand::begin_binary(
                    host, budget, heap, integers, op, left, right
                ))
                .await?
            }
            Self::String(value) => {
                pin!(operand::begin_string(host, budget, heap, integers, value)).await?
            }
        };
        Ok(Step::operation(Some(dst), step.map_resume(Resume::Operand)))
    }
}

fn taken<H>(
    slots: &[Value],
    test: Register,
    when: Condition,
    heap: Option<&Heap<H>>,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    let value = read(slots, test)?;
    let nullish = matches!(value, Value::Undefined | Value::Null);
    match when {
        Condition::Truthy | Condition::Falsy => {
            let truthy = if let Some(heap) = heap {
                coerce::to_boolean(heap, value)?
            } else {
                to_boolean(value)?
            };
            Ok(truthy == (when == Condition::Truthy))
        }
        Condition::Nullish => Ok(nullish),
        Condition::NotNullish => Ok(!nullish),
        _ => Err(Fault::Unsupported),
    }
}

fn capture<E>(context: &Cursor, function: FunctionId) -> Result<Closure, Fault<E>> {
    Ok(Closure {
        code: context.code.ok_or(Fault::InvalidState)?,
        function,
        environment: context.current,
    })
}

const fn property_key<E>(value: Value) -> Result<PropertyKey, Fault<E>> {
    if let Value::String(id) = value {
        Ok(PropertyKey::String(id))
    } else if let Value::Symbol(id) = value {
        Ok(PropertyKey::Symbol(id))
    } else {
        Err(Fault::InvalidState)
    }
}

// Stack::top slices the frame to the exact verified register count,
// excluding arguments, other frames and excess host capacity.
fn enumeration<E>(
    slots: &[Value],
    cursor: bytecode::Cursor,
    value: Register,
    start: bool,
) -> Result<Action<'_>, Fault<E>> {
    let width = u32::try_from(slots.len()).map_err(|_| Fault::Overflow)?;
    let cursor = cursor.register(width).ok_or(Fault::InvalidState)?;
    let operation = if start {
        HeapAction::ForInStart(cursor, read(slots, value)?)
    } else {
        HeapAction::ForInNext(value, read(slots, cursor)?)
    };
    Ok(Action::Heap(operation))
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
    let step = pin!(copy_properties::begin(
        host, budget, heap, target, source, excluded
    ))
    .await?;
    Ok(Step::operation(None, step.map_resume(Resume::Copy)))
}

fn invoke<E>(
    slots: &[Value],
    dst: Register,
    callee: Register,
    count: u32,
    construct: bool,
) -> Result<Step<Infallible>, Fault<E>> {
    let Value::Object(id) = read(slots, callee)? else {
        return Ok(Step::Error(ErrorKind::Type));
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
    let count = usize::try_from(count).map_err(|_| Fault::Overflow)?;
    let target = Invocation {
        callee: id,
        receiver,
        new_target: construct.then_some(id),
        destination: Some(dst),
    };
    Ok(Step::Call(target, Input::Registers { first, count }))
}
