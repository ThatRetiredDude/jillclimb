//! Class definition evaluation and the separate regions of class constructors.

#![no_std]
#![forbid(unsafe_code)]

use bytecode::{
    CodeHost, Constant, ConstantId, Declaration, Function, FunctionId, FunctionKind, Instruction,
    MethodKind, Register,
};
use lower_core::{Pass, Slot, Task};
use policy::Fault;
use syntax::{Id, Kind, Node, Span};

#[derive(Clone, Copy)]
pub struct Step(Operation);

#[derive(Clone, Copy)]
enum Operation {
    Element(Id, Register),
    DefaultConstructor(Span, Option<ConstantId>),
}

pub fn start<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    create(pass, dst, node, None)
}

pub fn named<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
    name: ConstantId,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    create(pass, dst, node, Some(name))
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
    match step.0 {
        Operation::Element(id, prototype) => element(pass, dst, prototype, id),
        Operation::DefaultConstructor(span, name) => {
            let entry = pass.current();
            pass.load(dst, Constant::Undefined)?;
            pass.emit(Instruction::Return { src: dst })?;
            pass.end_function(Function {
                kind: FunctionKind::Class,
                strict: true,
                entry,
                registers: 1,
                length: 0,
                name,
                source_start: span.start,
                source_end: span.end,
            })
        }
    }
}

fn create<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
    inferred: Option<ConstantId>,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    let declaration = node.kind == Kind::ClassDeclaration && inferred.is_none();
    // A declaration's empty completion preserves the preceding statement value.
    let class = if declaration { pass.after(dst)? } else { dst };
    let mut body = pass.take(node.first_child.ok_or(Fault::InvalidState)?)?;
    let binding = if body.kind == Kind::BindingIdentifier {
        let name = pass.name(body)?;
        body = pass.take(body.next.ok_or(Fault::InvalidState)?)?;
        Some(name)
    } else {
        None
    };
    if body.kind == Kind::Extends {
        // TODO(anp) emit heritage validation and super construction.
        return Err(Fault::Unsupported);
    }
    if body.kind != Kind::ClassBody {
        return Err(Fault::InvalidState);
    }
    if let Some(name) = binding {
        // Computed names run with the class binding uninitialized. Methods
        // retain this immutable inner binding even if the outer one changes.
        pass.emit(Instruction::EnterScope)?;
        pass.emit(Instruction::Declare {
            name,
            kind: Declaration::Const,
        })?;
        let initialize = Instruction::Initialize { name, src: class };
        if declaration {
            pass.push(class, Task::Emit(initialize))?;
        }
        pass.push(class, Task::Emit(Instruction::LeaveScope))?;
    }
    let function = constructor(pass, body, node.span, binding.or(inferred))?;
    pass.emit(Instruction::Closure {
        dst: class,
        function,
    })?;
    if let Some(name) = binding {
        let initialize = Instruction::Initialize { name, src: class };
        if body.first_child.is_some() {
            pass.push(class, Task::Emit(initialize))?;
        } else {
            pass.emit(initialize)?;
        }
    }
    if let Some(first) = body.first_child {
        let prototype = pass.after(class)?;
        let key = pass.after(prototype)?;
        let constant = pass.string("prototype".encode_utf16())?;
        pass.emit(Instruction::LoadConstant { dst: key, constant })?;
        pass.emit(Instruction::GetProperty {
            dst: prototype,
            object: class,
            key,
        })?;
        pass.push(class, Step(Operation::Element(first, prototype)))?;
    }
    Ok(())
}

fn constructor<H, F>(
    pass: &mut Pass<'_, H, F>,
    body: Node,
    source: Span,
    name: Option<ConstantId>,
) -> Result<FunctionId, Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    let mut next = body.first_child;
    while let Some(id) = next {
        pass.charge(1)?;
        let member = pass.node(id)?;
        if member.kind == Kind::Constructor {
            let key = pass.take(member.first_child.ok_or(Fault::InvalidState)?)?;
            return lower_function::method(pass, key.next.ok_or(Fault::InvalidState)?, name);
        }
        next = member.next;
    }
    pass.defer(
        Register(0),
        Step(Operation::DefaultConstructor(source, name)),
    )
}

fn element<H, F>(
    pass: &mut Pass<'_, H, F>,
    class: Register,
    prototype: Register,
    id: Id,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    let mut member = pass.take(id)?;
    if let Some(next) = member.next {
        pass.push(class, Step(Operation::Element(next, prototype)))?;
    }
    if member.kind == Kind::Constructor {
        return Ok(());
    }
    let object = if member.kind == Kind::Static {
        member = pass.take(member.first_child.ok_or(Fault::InvalidState)?)?;
        class
    } else {
        prototype
    };
    let kind = if member.kind == Kind::Method {
        MethodKind::ClassMethod
    } else if member.kind == Kind::Getter {
        MethodKind::ClassGetter
    } else if member.kind == Kind::Setter {
        MethodKind::ClassSetter
    } else {
        // TODO(anp) schedule field and static block initialization after definition.
        return Err(Fault::Unsupported);
    };
    let property = member.first_child.ok_or(Fault::InvalidState)?;
    let name = pass.node(property)?;
    if name.kind == Kind::PrivateIdentifier {
        // TODO(anp) bind private methods to their class's private environment.
        return Err(Fault::Unsupported);
    }
    let function = lower_function::method(pass, name.next.ok_or(Fault::InvalidState)?, None)?;
    let key = pass.after(prototype)?;
    pass.push(
        key,
        Task::Emit(Instruction::DefineMethod {
            object,
            key,
            function,
            kind,
        }),
    )?;
    if !matches!(name.kind, Kind::PropertyName | Kind::String) {
        pass.push(
            key,
            Task::Emit(Instruction::ToPropertyKey { dst: key, src: key }),
        )?;
    }
    pass.push(key, Task::Node(property))
}
