//! Declaration instantiation and initialization for blocks and scripts.
#![forbid(unsafe_code)]
#![no_std]

use bytecode::{CodeHost, Constant, Declaration, Instruction, Register};
use lower_core::{Pass, Slot, Task};
use policy::Fault;
use syntax::{Id, Kind, Node};

/// A scope prologue precedes all executable statements. The VM checks
/// declarations as a group before publishing any new bindings.
pub fn scope<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    let Some(first) = node.first_child else {
        return Ok(());
    };
    let mut entered = node.kind != Kind::Block;
    if entered {
        hoist(pass, first, node.kind == Kind::Module)?;
    }
    let mut item = Some(first);
    while let Some(id) = item {
        pass.charge(1)?;
        let statement = pass.node(id)?;
        if matches!(statement.kind, Kind::Let | Kind::Const) {
            // TODO(anp) emit module initialization metadata when linkage lands.
            if node.kind == Kind::Module {
                return Err(Fault::Unsupported);
            }
            if !entered {
                pass.emit(Instruction::EnterScope)?;
                pass.push(dst, Task::Emit(Instruction::LeaveScope))?;
                entered = true;
            }
            declare(pass, statement)?;
        }
        item = statement.next;
    }
    pass.push(dst, Task::Statements(first))
}

/// Emit all names of one declaration without evaluating its initializers.
pub fn declare<H, F>(pass: &mut Pass<'_, H, F>, node: Node) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    let kind = if node.kind == Kind::Var {
        Declaration::Var
    } else if node.kind == Kind::Let {
        Declaration::Let
    } else if node.kind == Kind::Const {
        Declaration::Const
    } else {
        return Err(Fault::Unsupported);
    };
    let mut item = node.first_child;
    while let Some(id) = item {
        pass.charge(1)?;
        let binding = pass.node(id)?;
        let target = pass.node(binding.first_child.ok_or(Fault::InvalidState)?)?;
        // TODO(anp) collect BoundNames for destructuring patterns.
        if target.kind != Kind::BindingIdentifier {
            return Err(Fault::Unsupported);
        }
        let name = pass.name(target)?;
        pass.emit(Instruction::Declare { name, kind })?;
        item = binding.next;
    }
    Ok(())
}

/// A declaration has an empty completion. Keep the preceding statement's
/// value intact, including while evaluating initializers with side effects.
pub fn initialize<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    binding: Node,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    let declaration = pass.node(binding.parent.ok_or(Fault::InvalidState)?)?;
    let target = pass.take(binding.first_child.ok_or(Fault::InvalidState)?)?;
    if target.kind != Kind::BindingIdentifier {
        return Err(Fault::Unsupported);
    }
    if declaration.kind == Kind::Var && target.next.is_none() {
        return Ok(());
    }
    let name = pass.name(target)?;
    let src = pass.after(dst)?;
    let store = if declaration.kind == Kind::Var {
        Instruction::StoreName {
            name,
            src,
            strict: declaration.strict,
        }
    } else {
        Instruction::Initialize { name, src }
    };
    if let Some(init) = target.next {
        pass.push(dst, Task::Emit(store))?;
        pass.push(src, Task::Named(init, name))
    } else {
        pass.load(src, Constant::Undefined)?;
        pass.emit(store)?;
        Ok(())
    }
}

/// Visit statement containers in source order. Expression subtrees, classes
/// and function bodies cannot contribute var names to this scope.
fn hoist<H, F>(pass: &mut Pass<'_, H, F>, first: Id, module: bool) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    let scope = pass.node(first)?.parent.ok_or(Fault::InvalidState)?;
    let mut id = first;
    loop {
        pass.charge(1)?;
        let mut item = pass.node(id)?;
        if item.kind == Kind::Var {
            if module {
                return Err(Fault::Unsupported);
            }
            declare(pass, item)?;
        } else if matches!(
            item.kind,
            Kind::Block
                | Kind::If
                | Kind::While
                | Kind::DoWhile
                | Kind::For
                | Kind::ForIn
                | Kind::ForOf
                | Kind::ForAwaitOf
                | Kind::With
                | Kind::Switch
                | Kind::Case
                | Kind::Default
                | Kind::Try
                | Kind::Catch
                | Kind::Label
        ) && let Some(child) = item.first_child
        {
            id = child;
            continue;
        }
        loop {
            if let Some(next) = item.next {
                id = next;
                break;
            }
            let parent = item.parent.ok_or(Fault::InvalidState)?;
            if parent == scope {
                return Ok(());
            }
            pass.charge(1)?;
            item = pass.node(parent)?;
        }
    }
}
