//! Select one immediate step or an operation requiring host services.
#![no_std]
#![forbid(unsafe_code)]

use builtin::BuiltinHost;
use bytecode::{
    BinaryOp, Condition, Constant, ConstantId, Instruction, Program, Register, Target, Text,
    UnaryOp,
};
use call::{BuiltinStep, Call, ErrorKind};
use environment::EnvironmentHost;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, WellKnownSymbol};
use lexical::Bindings;
use operators::{binary, to_boolean, unary};
use policy::{Budget, Fault};
use value::{PropertyKey, Value};
use vm_flow::{Step, read};
use vm_reference::{Name, Property};

pub enum Action {
    Direct(Step),
    Enter,
    Leave,
    Clone,
    Heap(HeapAction),
}

impl Action {
    pub fn select<H, B>(
        instruction: Instruction,
        slots: &[Value],
        program: &Program<B>,
        heap: Option<&Heap<H>>,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
        B: AsRef<[u8]>,
    {
        let step = match instruction {
            Instruction::EnterScope => return Ok(Self::Enter),
            Instruction::LeaveScope => return Ok(Self::Leave),
            Instruction::Handler { .. } => Step::Next,
            // TODO(anp) Dispatch guest functions, regular expressions and deletion.
            Instruction::RegExp { .. }
            | Instruction::Arguments { .. }
            | Instruction::CopyDataProperties { .. }
            | Instruction::DefineMethod { .. }
            | Instruction::ForInStart { .. }
            | Instruction::ForInNext { .. }
            | Instruction::Closure { .. }
            | Instruction::Rest { .. }
            | Instruction::Argument { .. }
            | Instruction::DeleteProperty { .. } => return Err(Fault::Unsupported),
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
            Instruction::NewTarget { dst } => Step::Write(dst, Value::Undefined),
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
                return Ok(Self::Heap(HeapAction::Call {
                    dst,
                    callee,
                    count,
                    construct: matches!(instruction, Instruction::Construct { .. }),
                }));
            }
            Instruction::Move { dst, src } => Step::Write(dst, read(slots, src)?),
            Instruction::Jump { target } => Step::Jump(target),
            Instruction::Branch { test, when, target } => {
                let value = read(slots, test)?;
                let nullish = matches!(value, Value::Undefined | Value::Null);
                let taken = match when {
                    Condition::Truthy | Condition::Falsy => {
                        let truthy = if let Some(heap) = heap {
                            coerce::to_boolean(heap, value)?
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
}

pub enum HeapAction {
    Declare,
    Name(ConstantId, Name),
    Property(Property),
    Unary(Register, UnaryOp, Value),
    Binary(Register, BinaryOp, Value, Value),
    Literal(Register, Text),
    This(Register),
    IteratorKey(Register),
    SetPrototype(Value, Value),
    PropertyKey(Register, Value),
    String(Register, Value),
    Call {
        dst: Register,
        callee: Register,
        count: u32,
        construct: bool,
    },
}

impl HeapAction {
    pub async fn run<H, B>(
        self,
        mut bindings: Bindings<'_, H>,
        program: &Program<B>,
        slots: &[Value],
        pc: Target,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: BuiltinHost + EnvironmentHost,
        B: AsRef<[u8]>,
    {
        let host = bindings.host;
        let heap = &mut *bindings.heap;
        let budget = &mut *bindings.budget;
        Ok(match self {
            Self::Declare => match bindings.instantiate(program, pc).await? {
                Ok(next) => Step::Jump(next),
                Err(kind) => Step::Error(kind),
            },
            Self::Name(id, op) => op.run(&mut bindings, program, id).await?,
            Self::Property(op) => op.run(host, budget, heap).await?,
            Self::Unary(dst, op, arg) => Step::builtin(
                Some(dst),
                expressions::unary(host, budget, heap, op, arg).await?,
            ),
            Self::Binary(dst, op, left, right) => Step::builtin(
                Some(dst),
                expressions::binary(host, budget, heap, op, left, right).await?,
            ),
            Self::Literal(dst, text) => {
                let id = lexical::intern_text(host, budget, heap, program, text).await?;
                Step::Write(dst, Value::String(id))
            }
            Self::This(dst) => Step::Write(dst, Value::Object(heap.intrinsic(Intrinsic::Global)?)),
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
                let key = coerce::to_property_key(host, budget, heap, value).await?;
                let value = match key {
                    PropertyKey::String(id) => Value::String(id),
                    PropertyKey::Symbol(id) => Value::Symbol(id),
                };
                Step::Write(dst, value)
            }
            Self::String(dst, value) => {
                if let Some(id) = coerce::to_string(host, budget, heap, value).await? {
                    Step::Write(dst, Value::String(id))
                } else {
                    Step::Error(ErrorKind::Type)
                }
            }
            Self::Call {
                dst,
                callee,
                count,
                construct,
            } => {
                let result = invoke(host, budget, heap, slots, callee, count, construct).await?;
                Step::builtin(Some(dst), result)
            }
        })
    }
}

async fn invoke<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    slots: &[Value],
    callee: Register,
    count: u32,
    construct: bool,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: BuiltinHost,
{
    let start = usize::try_from(callee.0).map_err(|_| Fault::Overflow)?;
    let count = usize::try_from(count).map_err(|_| Fault::Overflow)?;
    let tail = slots.get(start..).ok_or(Fault::InvalidState)?;
    let (callee, tail) = tail.split_first().ok_or(Fault::InvalidState)?;
    let Value::Object(id) = *callee else {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    };
    let (receiver, args) = if construct {
        (Value::Undefined, tail)
    } else {
        let (&receiver, remaining) = tail.split_first().ok_or(Fault::InvalidState)?;
        (receiver, remaining)
    };
    let call = Call {
        receiver,
        args: args.get(..count).ok_or(Fault::InvalidState)?,
        new_target: construct.then_some(id),
    };
    let kind = heap.kind(id)?;
    if let ObjectKind::Builtin(builtin) = kind {
        builtin::dispatch(host, budget, heap, builtin, call).await
    } else if kind.is_callable() {
        // TODO(anp) Enter guest function and promise frames.
        Err(Fault::Unsupported)
    } else {
        Ok(BuiltinStep::Error(ErrorKind::Type))
    }
}
