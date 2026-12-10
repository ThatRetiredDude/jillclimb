//! Array and object initializers in source order on the compiler task stack.
#![no_std]

use core::convert::Infallible;

use jillclimb_lower_core::{
    Constant, Emitter, Instruction, MethodKind, Pass, Register, Slot, Task, UnaryOp,
};
use jillclimb_policy::Fault;
use jillclimb_syntax::{Id, Kind, Node};

#[derive(Clone, Copy)]
pub enum Step {
    Element(Id, u32),
    Append(Id),
    Spread,
    Property(Id),
}

pub fn start<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    node: Node,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    if node.kind == Kind::Array {
        pass.emit(Instruction::NewArray { dst })?;
        if let Some(id) = node.first_child {
            pass.push(dst, Step::Element(id, 0))?;
        }
    } else if node.kind == Kind::Object {
        pass.emit(Instruction::NewObject { dst })?;
        if let Some(id) = node.first_child {
            pass.push(dst, Step::Property(id))?;
        }
    } else {
        return Err(Fault::InvalidState);
    }
    Ok(())
}

pub fn resume<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    step: Step,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step> + Slot<jillclimb_lower_function::Step>,
{
    match step {
        Step::Element(id, index) => element(pass, dst, id, Some(index)),
        Step::Append(id) => element(pass, dst, id, None),
        Step::Spread => spread(pass, dst),
        Step::Property(id) => property(pass, dst, id),
    }
}

// The next index is known up to the first spread. Thereafter the
// register immediately above the array holds the count across elements.
fn element<W, F>(
    pass: &mut Pass<'_, W, F>,
    object: Register,
    id: Id,
    fixed: Option<u32>,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    let node = pass.node(id)?;
    let key = pass.after(object)?;
    let value = pass.after(key)?;
    if node.kind == Kind::Spread {
        let operand = pass.take(id)?.first_child.ok_or(Fault::InvalidState)?;
        if let Some(next) = node.next {
            pass.push(object, Step::Append(next))?;
        }
        if let Some(index) = fixed {
            pass.load(key, Constant::Number(f64::from(index)))?;
        }
        pass.push(object, Step::Spread)?;
        return pass.push(value, Task::Node(operand));
    }
    let length = match fixed {
        Some(index) => Some(index.checked_add(1).ok_or(Fault::Overflow)?),
        None => None,
    };
    if let Some(next) = node.next {
        let step = match length {
            Some(length) => Step::Element(next, length),
            None => Step::Append(next),
        };
        pass.push(object, step)?;
    }
    if node.kind == Kind::Hole {
        pass.take(id)?;
        // A following fixed index extends length over intervening holes.
        // A spread may yield nothing, so it cannot do this implicitly.
        if fixed.is_some()
            && let Some(next) = node.next
            && pass.node(next)?.kind != Kind::Spread
        {
            return Ok(());
        }
        let constant = pass.string("length".encode_utf16())?;
        pass.emit(Instruction::LoadConstant {
            dst: value,
            constant,
        })?;
        if let Some(length) = length {
            pass.load(key, Constant::Number(f64::from(length)))?;
        } else {
            pass.emit(increment(key))?;
        }
        pass.emit(Instruction::SetProperty {
            object,
            key: value,
            value: key,
            strict: true,
        })?;
        return Ok(());
    }
    if let Some(index) = fixed {
        pass.load(key, Constant::Number(f64::from(index)))?;
    } else if node.next.is_some() {
        pass.push(object, Task::Emit(increment(key)))?;
    }
    pass.push(
        object,
        Task::Emit(Instruction::DefineProperty { object, key, value }),
    )?;
    pass.push(value, Task::Node(id))
}

fn spread<W, F>(pass: &mut Pass<'_, W, F>, object: Register) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    let key = pass.after(object)?;
    let iterator = pass.after(key)?;
    jillclimb_lower_iterator::spread(pass, iterator, |pass, value| {
        pass.emit(Instruction::DefineProperty { object, key, value })?;
        pass.emit(increment(key))?;
        Ok(())
    })
}

const fn increment(index: Register) -> Instruction {
    Instruction::Unary {
        op: UnaryOp::Increment,
        dst: index,
        src: index,
    }
}

fn property<W, F>(
    pass: &mut Pass<'_, W, F>,
    object: Register,
    id: Id,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step> + Slot<jillclimb_lower_function::Step>,
{
    let node = pass.take(id)?;
    if let Some(next) = node.next {
        pass.push(object, Step::Property(next))?;
    }
    let name = node.first_child.ok_or(Fault::InvalidState)?;
    let key = pass.after(object)?;
    if node.kind == Kind::PrototypeSetter {
        let rhs = pass.take(name)?.next.ok_or(Fault::InvalidState)?;
        pass.push(
            object,
            Task::Emit(Instruction::SetPrototype { object, value: key }),
        )?;
        return pass.push(key, Task::Node(rhs));
    }
    if matches!(node.kind, Kind::Method | Kind::Getter | Kind::Setter) {
        let kind = if node.kind == Kind::Getter {
            MethodKind::ObjectGetter
        } else if node.kind == Kind::Setter {
            MethodKind::ObjectSetter
        } else {
            MethodKind::ObjectMethod
        };
        let body = pass.node(name)?.next.ok_or(Fault::InvalidState)?;
        let function = jillclimb_lower_function::method(pass, body, None)?;
        pass.push(
            object,
            Task::Emit(Instruction::DefineMethod {
                object,
                key,
                function,
                kind,
            }),
        )?;
        return property_key(pass, key, name);
    }
    if node.kind == Kind::Spread {
        pass.push(
            object,
            Task::Emit(Instruction::CopyDataProperties {
                dst: object,
                src: key,
                count: 0,
            }),
        )?;
        return pass.push(key, Task::Node(name));
    }
    if !matches!(node.kind, Kind::Property | Kind::Shorthand) {
        return Err(Fault::InvalidState);
    }
    let value = pass.after(key)?;
    pass.push(
        object,
        Task::Emit(Instruction::DefineProperty { object, key, value }),
    )?;
    if node.kind == Kind::Shorthand {
        let identifier = pass.take(name)?;
        let constant = pass.name(identifier)?;
        pass.emit(Instruction::LoadConstant { dst: key, constant })?;
        pass.emit(Instruction::LoadName {
            dst: value,
            name: constant,
            strict: pass.strict_read(identifier.strict),
        })?;
        return Ok(());
    }
    let key_node = pass.node(name)?;
    let rhs = key_node.next.ok_or(Fault::InvalidState)?;
    if matches!(key_node.kind, Kind::String | Kind::PropertyName) {
        pass.take(name)?;
        let constant = pass.name(key_node)?;
        pass.emit(Instruction::LoadConstant { dst: key, constant })?;
        return pass.push(value, Task::Named(rhs, constant));
    }
    // The object's reference and key stay below the value's scratch
    // registers. ToPropertyKey may invoke guest code and precedes the value.
    pass.push(value, Task::Computed(rhs, key))?;
    property_key(pass, key, name)
}

fn property_key<W, F>(
    pass: &mut Pass<'_, W, F>,
    key: Register,
    name: Id,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    if !matches!(pass.node(name)?.kind, Kind::String | Kind::PropertyName) {
        pass.push(
            key,
            Task::Emit(Instruction::ToPropertyKey { dst: key, src: key }),
        )?;
    }
    pass.push(key, Task::Node(name))
}
