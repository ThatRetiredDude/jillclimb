//! Select one immediate step or an operation requiring host services.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use builtin::BuiltinHost;
use bytecode::{
    BinaryOp, Condition, Constant, ConstantId, FunctionId, Instruction, MethodKind, Program,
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
use policy::Fault;
use value::{PropertyKey, Value};
use vm_flow::{Input, Step, read};
use vm_reference::{Name, Property};

pub enum Action {
    Direct(Step),
    Enter,
    EnterBody(bool),
    Leave,
    Clone,
    Heap(HeapAction),
}

impl Action {
    pub fn select<H, B>(
        instruction: Instruction,
        slots: &[Value],
        args: &[Value],
        program: &Program<B>,
        heap: Option<&Heap<H>>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
        B: AsRef<[u8]>,
    {
        let step = match instruction {
            Instruction::EnterScope => return Ok(Self::Enter),
            Instruction::EnterBody {
                parameter_expressions,
            } => {
                return Ok(Self::EnterBody(parameter_expressions));
            }
            Instruction::LeaveScope => return Ok(Self::Leave),
            Instruction::Handler { .. } => Step::Next,
            // TODO(anp) Supply the remaining object and iteration operations.
            Instruction::RegExp { .. }
            | Instruction::CallEval { .. }
            | Instruction::Template { .. }
            | Instruction::NamedClosure { .. }
            | Instruction::GeneratorStart
            | Instruction::Yield { .. }
            | Instruction::Await { .. }
            | Instruction::StoreBlockFunction { .. }
            | Instruction::CopyDataProperties { .. }
            | Instruction::ForInStart { .. }
            | Instruction::ForInNext { .. }
            | Instruction::DeleteProperty { .. } => return Err(Fault::Unsupported),
            Instruction::Closure { dst, function } => {
                return Ok(Self::Heap(HeapAction::Closure(dst, function)));
            }
            Instruction::DefineMethod {
                object,
                key,
                function,
                kind,
            } => return Self::method(slots, object, key, function, kind),
            Instruction::Rest { dst, start } => {
                return Ok(Self::Heap(HeapAction::Rest(dst, start)));
            }
            Instruction::Arguments { dst, mapped } => {
                return Ok(Self::Heap(HeapAction::Arguments(dst, mapped)));
            }
            Instruction::Argument { dst, index } => {
                let index = usize::try_from(index).map_err(|_| Fault::Overflow)?;
                Step::Write(dst, args.get(index).copied().unwrap_or(Value::Undefined))
            }
            Instruction::NewObject { dst } => {
                return Ok(Self::Heap(HeapAction::Property(Property::Object(dst))));
            }
            Instruction::NewArray { dst } => {
                return Ok(Self::Heap(HeapAction::Property(Property::Array(dst))));
            }
            Instruction::GetProperty { dst, object, key } => {
                return Ok(Self::Heap(HeapAction::Property(Property::Get(
                    dst,
                    read(slots, object)?,
                    read(slots, key)?,
                ))));
            }
            Instruction::SetProperty {
                object,
                key,
                value,
                strict,
            } => {
                return Ok(Self::Heap(HeapAction::Property(Property::Set(
                    read(slots, object)?,
                    read(slots, key)?,
                    read(slots, value)?,
                    strict,
                ))));
            }
            Instruction::DefineProperty { object, key, value } => {
                return Ok(Self::Heap(HeapAction::Property(Property::Define(
                    read(slots, object)?,
                    read(slots, key)?,
                    read(slots, value)?,
                ))));
            }
            Instruction::Declare { .. } => return Ok(Self::Heap(HeapAction::Declare)),
            Instruction::Initialize { name, src } => {
                return Ok(Self::Heap(HeapAction::Name(
                    name,
                    Name::Initialize(read(slots, src)?),
                )));
            }
            Instruction::StoreName { name, src, strict } => {
                return Ok(Self::Heap(HeapAction::Name(
                    name,
                    Name::Store(read(slots, src)?, strict),
                )));
            }
            Instruction::LoadName { name, dst } => {
                return Ok(Self::Heap(HeapAction::Name(name, Name::Read(dst))));
            }
            Instruction::TypeofName { name, dst } => {
                return Ok(Self::Heap(HeapAction::Name(name, Name::Typeof(dst))));
            }
            Instruction::DeleteName { name, dst } => {
                return Ok(Self::Heap(HeapAction::Name(name, Name::Delete(dst))));
            }
            Instruction::CloneScope => return Ok(Self::Clone),
            Instruction::This { dst } => return Ok(Self::Heap(HeapAction::This(dst))),
            Instruction::NewTarget { dst } => return Ok(Self::Heap(HeapAction::NewTarget(dst))),
            Instruction::IteratorKey { dst } => {
                return Ok(Self::Heap(HeapAction::IteratorKey(dst)));
            }
            Instruction::RequireObject { src } => {
                if matches!(read(slots, src)?, Value::Object(_)) {
                    Step::Next
                } else {
                    Step::Error(ErrorKind::Type)
                }
            }
            Instruction::SetPrototype { object, value } => {
                return Ok(Self::Heap(HeapAction::SetPrototype(
                    read(slots, object)?,
                    read(slots, value)?,
                )));
            }
            Instruction::ToPropertyKey { dst, src } => {
                return Ok(Self::Heap(HeapAction::PropertyKey(dst, read(slots, src)?)));
            }
            Instruction::ToString { dst, src } => {
                return Ok(Self::Heap(HeapAction::String(dst, read(slots, src)?)));
            }
            Instruction::Call { dst, callee, count }
            | Instruction::Construct { dst, callee, count } => {
                let construct = matches!(instruction, Instruction::Construct { .. });
                invoke(slots, dst, callee, count, construct)?
            }
            Instruction::Move { dst, src } => Step::Write(dst, read(slots, src)?),
            Instruction::Jump { target } => Step::Jump(target),
            Instruction::Branch { test, when, target } => {
                if taken(slots, test, when, heap)? {
                    Step::Jump(target)
                } else {
                    Step::Next
                }
            }
            Instruction::Throw { src } => Step::Throw(read(slots, src)?),
            Instruction::LoadConstant { dst, constant } => {
                let value = match program.constant(constant).ok_or(Fault::InvalidState)? {
                    Constant::BigInt(_) => return Err(Fault::Unsupported),
                    Constant::Undefined => Value::Undefined,
                    Constant::Null => Value::Null,
                    Constant::Boolean(value) => Value::Boolean(value),
                    Constant::Number(value) => Value::Number(value),
                    Constant::String(text) => {
                        return Ok(Self::Heap(HeapAction::Literal(dst, text)));
                    }
                    _ => return Err(Fault::InvalidState),
                };
                Step::Write(dst, value)
            }
            Instruction::Unary { dst, op, src } => {
                let arg = read(slots, src)?;
                if op == UnaryOp::Typeof || heap.is_some() {
                    return Ok(Self::Heap(HeapAction::Unary(dst, op, arg)));
                }
                Step::Write(dst, unary(op, arg)?)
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
                    return Ok(Self::Heap(HeapAction::Binary(dst, op, left, right)));
                }
                Step::Write(dst, binary(op, left, right)?)
            }
            Instruction::Return { src } => Step::Return(read(slots, src)?),
            _ => return Err(Fault::InvalidState),
        };

        Ok(Self::Direct(step))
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
}

pub enum HeapAction {
    Declare,
    Name(ConstantId, Name),
    Property(Property),
    Unary(Register, UnaryOp, Value),
    Binary(Register, BinaryOp, Value, Value),
    Literal(Register, Text),
    This(Register),
    NewTarget(Register),
    Closure(Register, FunctionId),
    Method(FunctionId, Definition),
    Rest(Register, u32),
    Arguments(Register, bool),
    IteratorKey(Register),
    SetPrototype(Value, Value),
    PropertyKey(Register, Value),
    String(Register, Value),
}

impl HeapAction {
    pub async fn run<H, B>(
        self,
        mut bindings: Bindings<'_, H>,
        program: &Program<B>,
        context: &Cursor,
        args: &[Value],
    ) -> Result<Step, Fault<H::Error>>
    where
        H: BuiltinHost + EnvironmentHost,
        B: AsRef<[u8]>,
    {
        let host = bindings.host;
        let heap = &mut *bindings.heap;
        let budget = &mut *bindings.budget;
        Ok(match self {
            Self::Declare => match pin!(bindings.instantiate(program, context.pc)).await? {
                Ok(next) => Step::Jump(next),
                Err(kind) => Step::Error(kind),
            },
            Self::Name(id, op) => pin!(op.run(&mut bindings, program, id)).await?,
            Self::Property(op) => pin!(op.run(host, budget, heap)).await?,
            Self::Unary(dst, op, arg) => Step::builtin(
                Some(dst),
                pin!(expressions::unary(host, budget, heap, op, arg)).await?,
            ),
            Self::Binary(dst, op, left, right) => Step::builtin(
                Some(dst),
                pin!(expressions::binary(host, budget, heap, op, left, right)).await?,
            ),
            Self::Literal(dst, text) => {
                let id = pin!(lexical::intern_text(host, budget, heap, program, text)).await?;
                Step::Write(dst, Value::String(id))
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
            Self::Closure(dst, function) => {
                let meta = program.function(function).ok_or(Fault::InvalidState)?;
                let name = if let Some(id) = meta.name {
                    Some(pin!(lexical::intern_name(host, budget, heap, program, id)).await?)
                } else {
                    None
                };
                let closure = capture(context, function)?;
                let id = pin!(closure.create(host, budget, heap, meta, name)).await?;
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
                let valid = if separate {
                    context.depth == 1 && bindings.env.outer(bindings.scope)? == Some(context.base)
                } else {
                    context.depth == 0 && bindings.scope == context.base
                };
                if !valid || context.variable_scope != context.base {
                    return Err(Fault::InvalidState);
                }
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
            Self::IteratorKey(dst) => Step::Write(
                dst,
                Value::Symbol(heap.well_known(WellKnownSymbol::Iterator)?),
            ),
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
            Self::String(dst, value) => {
                if let Some(id) = pin!(coerce::to_string(host, budget, heap, value)).await? {
                    Step::Write(dst, Value::String(id))
                } else {
                    Step::Error(ErrorKind::Type)
                }
            }
        })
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

fn invoke<E>(
    slots: &[Value],
    dst: Register,
    callee: Register,
    count: u32,
    construct: bool,
) -> Result<Step, Fault<E>> {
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
