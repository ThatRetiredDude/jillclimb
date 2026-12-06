//! Array and object initializers in source order on the compiler task stack.
#![forbid(unsafe_code)]
#![no_std]

use bytecode::{CodeHost, Constant, Instruction, MethodKind, Register};
use lower_core::{Pass, Slot, Task};
use policy::Fault;
use syntax::{Id, Kind, Node};

#[derive(Clone, Copy)]
pub enum Step {
    Element(Id, u32),
    Property(Id),
}

pub fn start<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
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

pub fn resume<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    step: Step,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    match step {
        Step::Element(id, index) => element(pass, dst, id, index),
        Step::Property(id) => property(pass, dst, id),
    }
}

fn element<H, F>(
    pass: &mut Pass<'_, H, F>,
    object: Register,
    id: Id,
    index: u32,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    let node = pass.node(id)?;
    if node.kind == Kind::Spread {
        // TODO(anp) expand iterable elements using the shared iterator protocol.
        return Err(Fault::Unsupported);
    }
    let length = index.checked_add(1).ok_or(Fault::Overflow)?;
    if let Some(next) = node.next {
        pass.push(object, Step::Element(next, length))?;
    }
    let key = pass.after(object)?;
    let value = pass.after(key)?;
    if node.kind == Kind::Hole {
        pass.take(id)?;
        // Defining the next index extends the array over any intervening
        // elisions. A final elision extends length without creating a property.
        if node.next.is_none() {
            let constant = pass.string("length".encode_utf16())?;
            pass.emit(Instruction::LoadConstant { dst: key, constant })?;
            pass.load(value, Constant::Number(f64::from(length)))?;
            pass.emit(Instruction::SetProperty {
                object,
                key,
                value,
                strict: true,
            })?;
        }
        return Ok(());
    }
    pass.load(key, Constant::Number(f64::from(index)))?;
    pass.push(
        object,
        Task::Emit(Instruction::DefineProperty { object, key, value }),
    )?;
    pass.push(value, Task::Node(id))
}

fn property<H, F>(
    pass: &mut Pass<'_, H, F>,
    object: Register,
    id: Id,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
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
        let function = lower_function::method(pass, body, None)?;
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
    let rhs = pass.ungroup(rhs)?;
    let kind = pass.node(rhs)?.kind;
    if kind.is_function() || kind == Kind::ClassExpression {
        // TODO(anp) infer anonymous function names from runtime property keys.
        return Err(Fault::Unsupported);
    }
    pass.push(value, Task::Node(rhs))?;
    property_key(pass, key, name)
}

fn property_key<H, F>(
    pass: &mut Pass<'_, H, F>,
    key: Register,
    name: Id,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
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
