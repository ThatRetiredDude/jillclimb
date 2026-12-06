//! Declaration instantiation and initialization for blocks and scripts.
#![forbid(unsafe_code)]
#![no_std]

use bytecode::{CodeHost, Constant, ConstantId, Declaration, Instruction, Register};
use lower_core::{Pass, PatternMode, Slot, Task};
use policy::Fault;
use syntax::{Id, Kind, Node};

/// Variable declarations belong to a script or function even when nested in
/// another statement. A block installs only its immediately scoped names.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Scope {
    Script,
    Module,
    Function { parameter_expressions: bool },
    Block,
}

impl Scope {
    /// The VM checks a contiguous group before publishing any bindings.
    pub fn start<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
        node: Node,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task> + Slot<lower_function::Step>,
    {
        if let Some(first) = node.first_child {
            self.instantiate(pass, dst, node, first)?;
        }
        if matches!(self, Self::Function { .. }) {
            let function = pass.node(node.parent.ok_or(Fault::InvalidState)?)?;
            if matches!(
                function.kind,
                Kind::GeneratorDeclaration
                    | Kind::GeneratorExpression
                    | Kind::AsyncGeneratorDeclaration
                    | Kind::AsyncGeneratorExpression
            ) {
                // Even an empty generator suspends after instantiation.
                pass.emit(Instruction::GeneratorStart)?;
            }
        }
        if let Some(first) = node.first_child {
            pass.push(dst, Task::Statements(first))?;
        }
        Ok(())
    }

    fn instantiate<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
        node: Node,
        first: Id,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task> + Slot<lower_function::Step>,
    {
        let mut entered = self != Self::Block;
        let mut functions = false;
        let mut body_lexicals = false;
        let mut item = Some(first);
        while let Some(id) = item {
            pass.charge(1)?;
            let statement = pass.node(id)?;
            let function = lower_function::is_declaration(statement.kind);
            if function || lexical(statement.kind) {
                if self == Self::Module {
                    lower_module::declare(pass, statement, false)?;
                    item = statement.next;
                    continue;
                }
                if !entered {
                    pass.emit(Instruction::EnterScope)?;
                    pass.push(dst, Task::Emit(Instruction::LeaveScope))?;
                    entered = true;
                }
                if function {
                    // TODO(anp) support Annex B additional var bindings in sloppy blocks.
                    if self == Self::Block
                        && !node.strict
                        && statement.kind == Kind::FunctionDeclaration
                    {
                        return Err(Fault::Unsupported);
                    }
                    let name = declared_name(pass, statement)?;
                    pass.emit(Instruction::Declare {
                        name,
                        kind: self.var_kind(),
                    })?;
                    functions = true;
                } else if matches!(self, Self::Function { .. }) {
                    body_lexicals = true;
                } else {
                    declare(pass, statement)?;
                }
            }
            item = statement.next;
        }
        if self != Self::Block {
            hoist(pass, first, self)?;
        }
        if body_lexicals {
            // Sloppy eval must distinguish lexical declarations from vars.
            // Hoisted functions close over this inner lexical environment.
            pass.emit(Instruction::EnterScope)?;
            pass.push(dst, Task::Emit(Instruction::LeaveScope))?;
            let mut item = Some(first);
            while let Some(id) = item {
                pass.charge(1)?;
                let statement = pass.node(id)?;
                if lexical(statement.kind) {
                    declare(pass, statement)?;
                }
                item = statement.next;
            }
        }
        if functions {
            self.functions(pass, dst, first)?;
        }
        Ok(())
    }

    const fn var_kind(self) -> Declaration {
        match self {
            Self::Script
            | Self::Function {
                parameter_expressions: false,
            } => Declaration::Var,
            Self::Block | Self::Module => Declaration::Let,
            Self::Function {
                parameter_expressions: true,
            } => Declaration::BodyVarCopy,
        }
    }

    fn functions<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
        first: Id,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task> + Slot<lower_function::Step>,
    {
        let src = pass.after(dst)?;
        let mut item = Some(first);
        while let Some(id) = item {
            pass.charge(1)?;
            let statement = pass.node(id)?;
            if lower_function::is_declaration(statement.kind) {
                let name = declared_name(pass, statement)?;
                lower_function::declaration(pass, src, statement, name)?;
                let store = if self == Self::Block {
                    Instruction::Initialize { name, src }
                } else {
                    Instruction::StoreName {
                        name,
                        src,
                        strict: statement.strict,
                    }
                };
                pass.emit(store)?;
            }
            item = statement.next;
        }
        Ok(())
    }
}

const fn lexical(kind: Kind) -> bool {
    matches!(kind, Kind::Let | Kind::Const | Kind::ClassDeclaration)
}

/// Class and function declarations keep the binding identifier as their
/// first child. Their respective initializers will consume that node later.
fn declared_name<H, F>(pass: &mut Pass<'_, H, F>, node: Node) -> Result<ConstantId, Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    let identifier = pass.node(node.first_child.ok_or(Fault::InvalidState)?)?;
    if identifier.kind != Kind::BindingIdentifier {
        return Err(Fault::InvalidState);
    }
    pass.name(identifier)
}

/// Emit all names of one declaration without evaluating its initializers.
pub fn declare<H, F>(pass: &mut Pass<'_, H, F>, node: Node) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    if node.kind == Kind::ClassDeclaration {
        let name = declared_name(pass, node)?;
        pass.emit(Instruction::Declare {
            name,
            kind: Declaration::Let,
        })?;
        return Ok(());
    }
    let kind = if node.kind == Kind::Var {
        Declaration::Var
    } else if node.kind == Kind::Let {
        Declaration::Let
    } else if node.kind == Kind::Const {
        Declaration::Const
    } else {
        return Err(Fault::Unsupported);
    };
    bindings(pass, node, kind)
}

fn bindings<H, F>(
    pass: &mut Pass<'_, H, F>,
    node: Node,
    kind: Declaration,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    let mut item = node.first_child;
    while let Some(id) = item {
        pass.charge(1)?;
        let binding = pass.node(id)?;
        let target = binding.first_child.ok_or(Fault::InvalidState)?;
        lower_pattern::declare(pass, target, kind)?;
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
    let id = binding.first_child.ok_or(Fault::InvalidState)?;
    if pass.node(id)?.kind != Kind::BindingIdentifier {
        let init = pass.node(id)?.next.ok_or(Fault::InvalidState)?;
        let src = pass.after(dst)?;
        let mode = if declaration.kind == Kind::Var {
            PatternMode::Assign
        } else {
            PatternMode::Initialize
        };
        pass.push(src, Task::Pattern(id, mode))?;
        return pass.push(src, Task::Node(init));
    }
    let target = pass.take(id)?;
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
fn hoist<H, F>(
    pass: &mut Pass<'_, H, F>,
    first: Id,
    scope_kind: Scope,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<lower_function::Step>,
{
    let scope = pass.node(first)?.parent.ok_or(Fault::InvalidState)?;
    let mut id = first;
    loop {
        pass.charge(1)?;
        let mut item = pass.node(id)?;
        if item.kind == Kind::Var {
            if scope_kind == Scope::Module {
                lower_module::declare(pass, item, false)?;
            } else {
                bindings(pass, item, scope_kind.var_kind())?;
            }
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
