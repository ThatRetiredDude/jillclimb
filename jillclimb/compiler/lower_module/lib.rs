//! Static module metadata and evaluation of exported declarations.

#![no_std]

use core::convert::Infallible;

use jillclimb_lower_core::{
    ConstantId, Declaration, Emitter, Instruction, ModuleEntry, Pass, Register, Slot, Task,
};
use jillclimb_policy::Fault;
use jillclimb_syntax::{Kind, Node};

/// Link-time bindings must exist before any module body in a cycle runs.
pub fn declare<W, F>(
    pass: &mut Pass<'_, W, F>,
    node: Node,
    exported: bool,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<jillclimb_lower_function::Step>,
{
    if jillclimb_lower_function::is_declaration(node.kind) || node.kind == Kind::ClassDeclaration {
        let name = hoisted(pass, node, None)?;
        if exported {
            pass.module_entry(ModuleEntry::Export {
                local: name,
                exported: name,
            })?;
        }
        return Ok(());
    }

    let kind = if node.kind == Kind::Var {
        Declaration::Var
    } else if node.kind == Kind::Let {
        Declaration::Let
    } else if matches!(node.kind, Kind::Const | Kind::Using | Kind::AwaitUsing) {
        Declaration::Const
    } else {
        return Err(Fault::Unsupported);
    };
    let mut item = node.first_child;
    while let Some(id) = item {
        pass.charge(1)?;
        let binding = pass.node(id)?;
        let pattern = binding.first_child.ok_or(Fault::InvalidState)?;
        jillclimb_lower_pattern::for_each_name(pass, pattern, |pass, identifier| {
            let name = pass.name(identifier)?;
            pass.module_entry(ModuleEntry::Binding { name, kind })?;
            if exported {
                pass.module_entry(ModuleEntry::Export {
                    local: name,
                    exported: name,
                })?;
            }
            Ok(())
        })?;
        item = binding.next;
    }
    Ok(())
}

/// Named declarations execute at their original position. Hoisted functions
/// have no evaluation step. A default expression initializes a separate cell.
pub fn item<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    node: Node,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<jillclimb_lower_function::Step>,
{
    if node.kind == Kind::ExportDeclaration {
        let child = node.first_child.ok_or(Fault::InvalidState)?;
        declare(pass, pass.node(child)?, true)?;
        return pass.push(dst, Task::Node(child));
    }
    if node.kind == Kind::ExportDefault {
        let child = node.first_child.ok_or(Fault::InvalidState)?;
        let declaration = pass.node(child)?;
        let exported = pass.string("default".encode_utf16())?;
        let named_class = declaration.kind == Kind::ClassDeclaration
            && pass
                .node(declaration.first_child.ok_or(Fault::InvalidState)?)?
                .kind
                == Kind::BindingIdentifier;
        if jillclimb_lower_function::is_declaration(declaration.kind) || named_class {
            let local = hoisted(pass, declaration, Some(exported))?;
            pass.module_entry(ModuleEntry::Export { local, exported })?;
            return pass.push(dst, Task::Node(child));
        }
        let local = pass.string("*default*".encode_utf16())?;
        pass.module_entry(ModuleEntry::Binding {
            name: local,
            kind: Declaration::Const,
        })?;
        pass.module_entry(ModuleEntry::Export { local, exported })?;
        pass.push(
            dst,
            Task::Emit(Instruction::Initialize {
                name: local,
                src: dst,
            }),
        )?;
        return pass.push(dst, Task::Named(child, exported));
    }
    clause(pass, node)
}

fn hoisted<W, F>(
    pass: &mut Pass<'_, W, F>,
    node: Node,
    default: Option<ConstantId>,
) -> Result<ConstantId, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<jillclimb_lower_function::Step>,
{
    let first = node.first_child.ok_or(Fault::InvalidState)?;
    let identifier = pass.node(first)?;
    let named = identifier.kind == Kind::BindingIdentifier;
    let name = if named {
        pass.name(identifier)?
    } else {
        pass.string("*default*".encode_utf16())?
    };
    if node.kind == Kind::ClassDeclaration {
        pass.module_entry(ModuleEntry::Binding {
            name,
            kind: Declaration::Let,
        })?;
    } else {
        let (parameters, display) = if named {
            (pass.take(first)?.next.ok_or(Fault::InvalidState)?, name)
        } else {
            (first, default.ok_or(Fault::InvalidState)?)
        };
        let function = jillclimb_lower_function::defer(pass, parameters, Some(display))?;
        pass.module_entry(ModuleEntry::Function { name, function })?;
    }
    Ok(name)
}

/// Emit the trailing request and its attributes first, followed by the
/// bindings which refer to it. The declaration itself emits no instructions.
fn clause<W, F>(pass: &mut Pass<'_, W, F>, node: Node) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    let mut request = node.first_child;
    while let Some(id) = request {
        pass.charge(1)?;
        let child = pass.node(id)?;
        if child.kind == Kind::String {
            break;
        }
        request = child.next;
    }
    if let Some(id) = request {
        let source = pass.take(id)?;
        let specifier = pass.name(source)?;
        pass.module_entry(ModuleEntry::Request { specifier })?;
        let mut next = source.next;
        while let Some(id) = next {
            let attr = pass.take(id)?;
            let key = pass.name(attr)?;
            let value = child_name(pass, attr)?;
            pass.module_entry(ModuleEntry::Attribute { key, value })?;
            next = attr.next;
        }
    } else if node.kind != Kind::Export {
        return Err(Fault::InvalidState);
    }

    let mut next = node.first_child;
    if node.kind == Kind::StarExport && next == request {
        return pass.module_entry(ModuleEntry::ExportStar);
    }
    while next != request {
        let entry = pass.take(next.ok_or(Fault::InvalidState)?)?;
        let row = if entry.kind == Kind::BindingIdentifier {
            ModuleEntry::Import {
                local: pass.name(entry)?,
                imported: pass.string("default".encode_utf16())?,
            }
        } else if entry.kind == Kind::NamedImport {
            ModuleEntry::Import {
                local: child_name(pass, entry)?,
                imported: pass.name(entry)?,
            }
        } else if entry.kind == Kind::NamespaceImport {
            ModuleEntry::ImportNamespace {
                local: child_name(pass, entry)?,
            }
        } else if entry.kind == Kind::ModuleName {
            ModuleEntry::ExportNamespace {
                exported: pass.name(entry)?,
            }
        } else if entry.kind == Kind::NamedExport {
            let name = pass.name(entry)?;
            let exported = if entry.first_child.is_some() {
                child_name(pass, entry)?
            } else {
                name
            };
            if request.is_some() {
                ModuleEntry::ExportFrom {
                    imported: name,
                    exported,
                }
            } else {
                ModuleEntry::Export {
                    local: name,
                    exported,
                }
            }
        } else {
            return Err(Fault::InvalidState);
        };
        pass.module_entry(row)?;
        next = entry.next;
    }
    Ok(())
}

fn child_name<W, F>(pass: &mut Pass<'_, W, F>, node: Node) -> Result<ConstantId, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    let child = pass.take(node.first_child.ok_or(Fault::InvalidState)?)?;
    pass.name(child)
}
