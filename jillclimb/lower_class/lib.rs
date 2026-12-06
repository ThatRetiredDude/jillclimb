//! Class definition evaluation and the separate regions of class constructors.

#![no_std]
#![forbid(unsafe_code)]

use bytecode::{
    CodeHost, Constant, ConstantId, Declaration, Function, FunctionId, FunctionKind, Instruction,
    MethodKind, Register, Target,
};
use lower_core::{Pass, Slot, Task};
use policy::Fault;
use syntax::{Id, Kind, Node, Span};

#[derive(Clone, Copy)]
pub struct Step(Operation);

#[derive(Clone, Copy)]
enum Operation {
    Element(Elements),
    Define(Elements),
    Static(Id, Register),
    Initializer(Id),
    EndInitializer(FunctionKind, Target),
    DefaultConstructor(Span, Option<ConstantId>, u32),
}

#[derive(Clone, Copy)]
struct Elements {
    current: Id,
    key: Register,
    binding: Option<ConstantId>,
    statics: Option<Id>,
}

enum Name {
    Anonymous,
    Fixed(ConstantId),
    Computed(Register),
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
    create(pass, dst, node, Name::Anonymous)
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
    create(pass, dst, node, Name::Fixed(name))
}

/// Infer a class constructor name from the evaluated key unless the
/// expression has an explicit class binding.
pub fn computed<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
    key: Register,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    create(pass, dst, node, Name::Computed(key))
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
    let (kind, entry, span, name) = match step.0 {
        Operation::Element(cursor) => return element(pass, dst, cursor),
        Operation::Define(cursor) => return define(pass, dst, cursor),
        Operation::Static(id, scratch) => return statics(pass, dst, id, scratch),
        Operation::Initializer(id) => return initializer(pass, dst, id),
        // ClassFieldDefinitionEvaluation and ClassStaticBlockDefinitionEvaluation
        // give their synthetic functions empty source text.
        Operation::EndInitializer(kind, entry) => (kind, entry, Span::default(), None),
        Operation::DefaultConstructor(span, name, count) => {
            let entry = pass.current();
            for index in 0..count {
                pass.charge(1)?;
                pass.emit(Instruction::RunField { index })?;
            }
            (FunctionKind::Class, entry, span, name)
        }
    };
    pass.load(dst, Constant::Undefined)?;
    pass.emit(Instruction::Return { src: dst })?;
    pass.end_function(Function {
        kind,
        strict: true,
        entry,
        registers: 1,
        length: 0,
        name,
        source_start: span.start,
        source_end: span.end,
    })
}

fn create<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
    inferred: Name,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    let declaration = node.kind == Kind::ClassDeclaration && matches!(inferred, Name::Anonymous);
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
    let name = if let Some(id) = binding {
        Name::Fixed(id)
    } else {
        inferred
    };
    let fixed = if let Name::Fixed(id) = name {
        Some(id)
    } else {
        None
    };
    let function = prepare(pass, class, body, node.span, fixed, binding.is_some())?;
    let closure = if let Name::Computed(key) = name {
        Instruction::NamedClosure {
            dst: class,
            function,
            key,
        }
    } else {
        Instruction::Closure {
            dst: class,
            function,
        }
    };
    pass.emit(closure)?;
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
        let cursor = Elements {
            current: first,
            key,
            binding,
            statics: None,
        };
        pass.push(class, Step(Operation::Element(cursor)))?;
    } else if let Some(name) = binding {
        pass.emit(Instruction::Initialize { name, src: class })?;
    }
    Ok(())
}

/// Establish every private name before computed keys run. Even an
/// anonymous class allocates fresh identities on each evaluation.
fn prepare<H, F>(
    pass: &mut Pass<'_, H, F>,
    class: Register,
    body: Node,
    source: Span,
    name: Option<ConstantId>,
    mut scoped: bool,
) -> Result<FunctionId, Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    let mut next = body.first_child;
    let mut count = 0u32;
    let mut explicit = None;
    while let Some(id) = next {
        pass.charge(1)?;
        let outer = pass.node(id)?;
        let member = if outer.kind == Kind::Static {
            pass.node(outer.first_child.ok_or(Fault::InvalidState)?)?
        } else {
            outer
        };
        if member.kind == Kind::Constructor {
            let key = pass.take(member.first_child.ok_or(Fault::InvalidState)?)?;
            explicit = Some(key.next.ok_or(Fault::InvalidState)?);
        } else if member.kind == Kind::Field {
            if outer.kind != Kind::Static {
                count = count.checked_add(1).ok_or(Fault::Overflow)?;
            }
            let key = pass.node(member.first_child.ok_or(Fault::InvalidState)?)?;
            if key.kind == Kind::PrivateIdentifier {
                if !scoped {
                    pass.emit(Instruction::EnterScope)?;
                    pass.push(class, Task::Emit(Instruction::LeaveScope))?;
                    scoped = true;
                }
                let name = pass.name(key)?;
                pass.emit(Instruction::Declare {
                    name,
                    kind: Declaration::PrivateName,
                })?;
            }
        }
        next = outer.next;
    }
    if let Some(id) = explicit {
        lower_function::constructor(pass, id, name, count)
    } else {
        pass.defer(
            Register(0),
            Step(Operation::DefaultConstructor(source, name, count)),
        )
    }
}

fn element<H, F>(
    pass: &mut Pass<'_, H, F>,
    class: Register,
    cursor: Elements,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    let outer = pass.take(cursor.current)?;
    let member = if outer.kind == Kind::Static {
        pass.take(outer.first_child.ok_or(Fault::InvalidState)?)?
    } else {
        outer
    };
    // A key can contain nested definitions. Keep only one pending step
    // until it is evaluated, even for a minimal one-field class.
    pass.push(class, Step(Operation::Define(cursor)))?;
    if !matches!(member.kind, Kind::Constructor | Kind::StaticBlock) {
        let property = member.first_child.ok_or(Fault::InvalidState)?;
        if pass.node(property)?.kind == Kind::PrivateIdentifier {
            if member.kind != Kind::Field {
                // TODO(anp) install private methods and accessor pairs before fields.
                return Err(Fault::Unsupported);
            }
            // Only the spelling is needed for NamedEvaluation. AddPrivate
            // resolves the identity in the initializer's captured scope.
            let name = pass.take(property)?;
            let constant = pass.name(name)?;
            pass.emit(Instruction::LoadConstant {
                dst: cursor.key,
                constant,
            })?;
            return Ok(());
        }
        pass.push(cursor.key, Task::Node(property))?;
    }
    Ok(())
}

fn define<H, F>(
    pass: &mut Pass<'_, H, F>,
    class: Register,
    mut cursor: Elements,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    let outer = pass.node(cursor.current)?;
    let is_static = outer.kind == Kind::Static;
    let member = if is_static {
        pass.node(outer.first_child.ok_or(Fault::InvalidState)?)?
    } else {
        outer
    };
    let key = cursor.key;
    if member.kind == Kind::StaticBlock {
        cursor.statics.get_or_insert(cursor.current);
    } else if member.kind != Kind::Constructor {
        let name = pass.node(member.first_child.ok_or(Fault::InvalidState)?)?;
        if !matches!(
            name.kind,
            Kind::PropertyName | Kind::String | Kind::PrivateIdentifier
        ) {
            pass.emit(Instruction::ToPropertyKey { dst: key, src: key })?;
        }
        if member.kind == Kind::Field {
            if is_static {
                // Keep the key below any scratch registers used by later
                // elements until static initialization starts.
                cursor.statics.get_or_insert(cursor.current);
                cursor.key = pass.after(key)?;
            } else {
                let function =
                    pass.defer(Register(0), Step(Operation::Initializer(cursor.current)))?;
                pass.emit(Instruction::AddField {
                    class,
                    key,
                    function,
                })?;
            }
        } else {
            let object = if is_static { class } else { pass.after(class)? };
            let kind = if member.kind == Kind::Method {
                MethodKind::ClassMethod
            } else if member.kind == Kind::Getter {
                MethodKind::ClassGetter
            } else if member.kind == Kind::Setter {
                MethodKind::ClassSetter
            } else {
                return Err(Fault::InvalidState);
            };
            let function =
                lower_function::method(pass, name.next.ok_or(Fault::InvalidState)?, None)?;
            pass.emit(Instruction::DefineMethod {
                object,
                key,
                function,
                kind,
            })?;
        }
    }
    if let Some(next) = outer.next {
        cursor.current = next;
        pass.push(class, Step(Operation::Element(cursor)))?;
    } else {
        if let Some(name) = cursor.binding {
            pass.emit(Instruction::Initialize { name, src: class })?;
        }
        if let Some(first) = cursor.statics {
            pass.push(class, Step(Operation::Static(first, cursor.key)))?;
        }
    }
    Ok(())
}

/// Once the inner class binding is initialized, run static fields and
/// blocks in source order. Only then can a declaration publish its result.
fn statics<H, F>(
    pass: &mut Pass<'_, H, F>,
    class: Register,
    first: Id,
    scratch: Register,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    let prototype = pass.after(class)?;
    let mut key = pass.after(prototype)?;
    let mut next = Some(first);
    while let Some(id) = next {
        pass.charge(1)?;
        let outer = pass.node(id)?;
        next = outer.next;
        let field = if outer.kind == Kind::Static {
            let member = outer.first_child.ok_or(Fault::InvalidState)?;
            let node = pass.node(member)?;
            if node.kind != Kind::Field {
                continue;
            }
            let name = pass.node(node.first_child.ok_or(Fault::InvalidState)?)?;
            if name.next.is_none() && name.kind != Kind::PrivateIdentifier {
                pass.load(scratch, Constant::Undefined)?;
                pass.emit(Instruction::DefineProperty {
                    object: class,
                    key,
                    value: scratch,
                })?;
                key = pass.after(key)?;
                continue;
            }
            Some(member)
        } else if outer.kind == Kind::StaticBlock {
            None
        } else {
            continue;
        };
        let function = pass.defer(
            Register(0),
            Step(Operation::Initializer(field.unwrap_or(id))),
        )?;
        pass.emit(Instruction::Closure {
            dst: scratch,
            function,
        })?;
        let receiver = pass.after(scratch)?;
        pass.emit(Instruction::Move {
            dst: receiver,
            src: class,
        })?;
        if field.is_some() {
            let dst = pass.after(receiver)?;
            pass.emit(Instruction::Move { dst, src: key })?;
            key = pass.after(key)?;
        }
        pass.emit(Instruction::Call {
            dst: scratch,
            callee: scratch,
            count: u32::from(field.is_some()),
        })?;
    }
    if key != scratch {
        return Err(Fault::InvalidState);
    }
    Ok(())
}

/// Synthetic functions bind their own this and new.target. A block also
/// has an independent variable scope. Only a field receives its saved key.
fn initializer<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    id: Id,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    let node = pass.node(id)?;
    let child = node.first_child.ok_or(Fault::InvalidState)?;
    let entry = pass.current();
    if node.kind == Kind::StaticBlock {
        pass.push(
            dst,
            Step(Operation::EndInitializer(FunctionKind::Method, entry)),
        )?;
        pass.emit(Instruction::EnterBody {
            parameter_expressions: false,
        })?;
        return pass.push(dst, Task::FunctionBody(child, false));
    }
    pass.push(
        dst,
        Step(Operation::EndInitializer(FunctionKind::Initializer, entry)),
    )?;
    let key = pass.after(dst)?;
    let value = pass.after(key)?;
    pass.emit(Instruction::This { dst })?;
    pass.emit(Instruction::Argument { dst: key, index: 0 })?;
    let property = pass.node(child)?;
    let add = if property.kind == Kind::PrivateIdentifier {
        let name = pass.name(property)?;
        Instruction::AddPrivate {
            object: dst,
            name,
            value,
        }
    } else {
        Instruction::DefineProperty {
            object: dst,
            key,
            value,
        }
    };
    pass.push(dst, Task::Emit(add))?;
    if let Some(expr) = property.next {
        pass.push(value, Task::Computed(expr, key))
    } else {
        pass.load(value, Constant::Undefined)
    }
}
