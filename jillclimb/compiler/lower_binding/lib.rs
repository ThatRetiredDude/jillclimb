//! Declaration instantiation and initialization for blocks and scripts.
#![no_std]

use core::convert::Infallible;

use jillclimb_lower_core::{
    Constant, ConstantId, Declaration, Emitter, Instruction, Pass, PatternMode, Register, Slot,
    Task,
};
use jillclimb_policy::Fault;
use jillclimb_syntax::{Id, Kind, Legacy, Node};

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
    pub fn start<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        dst: Register,
        node: Node,
    ) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task> + Slot<jillclimb_lower_function::Step>,
    {
        let mut resources = None;
        if let Some(first) = node.first_child {
            if node.legacy == Legacy::GlobalVar {
                // GlobalDeclarationInstantiation creates the additional
                // properties before ordinary functions and variables.
                var_declarations(pass, first, |pass, item| {
                    if item.legacy == Legacy::GlobalVar {
                        let name = declared_name(pass, item)?;
                        pass.emit(Instruction::Declare {
                            name,
                            kind: Declaration::LegacyVar,
                        })?;
                    }
                    Ok(())
                })?;
            }
            resources = self.instantiate(
                pass,
                dst,
                Items {
                    item: Some(first),
                    clause: None,
                },
            )?;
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
            pass.push(dst, Task::Statements(first, resources))?;
        }
        Ok(())
    }

    fn instantiate<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        dst: Register,
        items: Items,
    ) -> Result<Option<Id>, Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task> + Slot<jillclimb_lower_function::Step>,
    {
        let mut entered = self != Self::Block;
        let mut functions = false;
        let mut script_name = None;
        let mut first_lexical = None;
        let mut resources = None;
        let mut iter = items;
        while let Some((id, statement)) = iter.next(pass)? {
            let function = hoisted_function(statement);
            if resources.is_none() && matches!(statement.kind, Kind::Using | Kind::AwaitUsing) {
                resources = Some(id);
            }
            if function || lexical(statement.kind) {
                if self == Self::Module {
                    jillclimb_lower_module::declare(pass, statement, false)?;
                    continue;
                }
                if !entered {
                    pass.emit(Instruction::EnterScope)?;
                    pass.push(dst, Task::Emit(Instruction::LeaveScope))?;
                    entered = true;
                }
                if function {
                    if statement.legacy != Legacy::RepeatedFunction {
                        let name = declared_name(pass, statement)?;
                        let kind = if self == Self::Script {
                            // Keep script declarations and their name constants
                            // consecutive for the closure stores below.
                            script_name.get_or_insert(name);
                            Declaration::GlobalFunction
                        } else {
                            self.var_kind()
                        };
                        pass.emit(Instruction::Declare { name, kind })?;
                    }
                    functions = true;
                } else if matches!(self, Self::Function { .. }) || script_name.is_some() {
                    first_lexical.get_or_insert(id);
                } else {
                    declare(pass, statement)?;
                }
            }
        }
        if self != Self::Block {
            let first = items.item.ok_or(Fault::InvalidState)?;
            var_declarations(pass, first, |pass, item| self.variable(pass, item))?;
        }
        if let Some(first) = first_lexical {
            if matches!(self, Self::Function { .. }) {
                // Sloppy eval must distinguish lexical declarations from vars.
                // Hoisted functions close over this inner environment.
                pass.emit(Instruction::EnterScope)?;
                pass.push(dst, Task::Emit(Instruction::LeaveScope))?;
            }
            let mut iter = Items {
                item: Some(first),
                ..items
            };
            while let Some((_, statement)) = iter.next(pass)? {
                if lexical(statement.kind) {
                    declare(pass, statement)?;
                }
            }
        }
        if functions {
            self.functions(pass, dst, items, script_name)?;
        }
        Ok(resources)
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

    fn variable<W, F>(self, pass: &mut Pass<'_, W, F>, item: Node) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task> + Slot<jillclimb_lower_function::Step>,
    {
        if item.legacy == Legacy::BodyVar {
            // FunctionDeclarationInstantiation excludes "arguments" from
            // additional variables, but still performs the eventual store.
            let id = item.first_child.ok_or(Fault::InvalidState)?;
            if !jillclimb_lower_pattern::inspect(pass, id)?.binds_arguments {
                let name = declared_name(pass, item)?;
                pass.emit(Instruction::Declare {
                    name,
                    kind: self.var_kind(),
                })?;
            }
        } else if item.kind == Kind::Var {
            if self == Self::Module {
                jillclimb_lower_module::declare(pass, item, false)?;
            } else {
                bindings(pass, item, self.var_kind())?;
            }
        }
        Ok(())
    }

    fn functions<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        dst: Register,
        mut items: Items,
        mut script_name: Option<ConstantId>,
    ) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task> + Slot<jillclimb_lower_function::Step>,
    {
        let src = pass.after(dst)?;
        while let Some((_, statement)) = items.next(pass)? {
            if hoisted_function(statement) {
                let name = if let Some(name) = script_name {
                    script_name = Some(ConstantId(name.0.checked_add(1).ok_or(Fault::Overflow)?));
                    name
                } else {
                    declared_name(pass, statement)?
                };
                jillclimb_lower_function::declaration(pass, src, statement, name)?;
                let store = if self == Self::Script {
                    Instruction::StoreScriptFunction { name, src }
                } else if self == Self::Block && statement.legacy != Legacy::RepeatedFunction {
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
        }
        Ok(())
    }
}

/// Immediate declarations of a statement list or all lists of a `CaseBlock`.
#[derive(Clone, Copy)]
struct Items {
    item: Option<Id>,
    clause: Option<Id>,
}

impl Items {
    fn next<W, F>(
        &mut self,
        pass: &mut Pass<'_, W, F>,
    ) -> Result<Option<(Id, Node)>, Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        while self.item.is_none() {
            let Some(clause) = self.clause else {
                return Ok(None);
            };
            pass.charge(1)?;
            let node = pass.node(clause)?;
            self.clause = node.next;
            self.item = if node.kind == Kind::Case {
                pass.node(node.first_child.ok_or(Fault::InvalidState)?)?
                    .next
            } else if node.kind == Kind::Default {
                node.first_child
            } else {
                return Err(Fault::InvalidState);
            };
        }
        pass.charge(1)?;
        let id = self.item.ok_or(Fault::InvalidState)?;
        let node = pass.node(id)?;
        self.item = node.next;
        Ok(Some((id, pass.unlabel(node)?)))
    }
}

/// A `CaseBlock` has one shared lexical environment. Instantiate it after
/// the discriminant and before the first selector, keeping both live values.
pub fn case_block<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    first: Id,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<jillclimb_lower_function::Step>,
{
    let discriminant = pass.after(dst)?;
    let resources = Scope::Block.instantiate(
        pass,
        discriminant,
        Items {
            item: None,
            clause: Some(first),
        },
    )?;
    // A direct using declaration in a case clause is an early error.
    if resources.is_some() {
        return Err(Fault::InvalidState);
    }
    Ok(())
}

/// Normal block functions are instantiated at scope entry. The additional
/// Annex B assignment occurs only if execution reaches the declaration.
pub fn evaluate_function<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    node: Node,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    if matches!(
        node.legacy,
        Legacy::GlobalVar | Legacy::BodyVar | Legacy::ExistingVar
    ) {
        let name = declared_name(pass, node)?;
        let src = pass.after(dst)?;
        // Earlier statements may have replaced the closure in its binding.
        pass.emit(Instruction::LoadName {
            dst: src,
            name,
            strict: pass.strict_read(node.strict),
        })?;
        pass.emit(Instruction::StoreBlockFunction { name, src })?;
    }
    Ok(())
}

const fn hoisted_function(node: Node) -> bool {
    jillclimb_lower_function::is_declaration(node.kind)
        && !matches!(node.legacy, Legacy::Overridden)
}

const fn lexical(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Let | Kind::Const | Kind::ClassDeclaration | Kind::Using | Kind::AwaitUsing
    )
}

/// Class and function initializers consume their binding identifier later.
fn declared_name<W, F>(
    pass: &mut Pass<'_, W, F>,
    node: Node,
) -> Result<ConstantId, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    let identifier = pass.node(node.first_child.ok_or(Fault::InvalidState)?)?;
    if identifier.kind != Kind::BindingIdentifier {
        return Err(Fault::InvalidState);
    }
    pass.name(identifier)
}

/// Emit all names of one declaration without evaluating its initializers.
pub fn declare<W, F>(pass: &mut Pass<'_, W, F>, node: Node) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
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
    } else if matches!(node.kind, Kind::Const | Kind::Using | Kind::AwaitUsing) {
        Declaration::Const
    } else {
        return Err(Fault::Unsupported);
    };
    bindings(pass, node, kind)
}

fn bindings<W, F>(
    pass: &mut Pass<'_, W, F>,
    node: Node,
    kind: Declaration,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    let mut item = node.first_child;
    while let Some(id) = item {
        pass.charge(1)?;
        let binding = pass.node(id)?;
        let target = binding.first_child.ok_or(Fault::InvalidState)?;
        jillclimb_lower_pattern::declare(pass, target, kind)?;
        item = binding.next;
    }
    Ok(())
}

/// A declaration has an empty completion. Keep the preceding statement's
/// value intact, including while evaluating initializers with side effects.
pub fn initialize<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    binding: Node,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<jillclimb_lower_try::Step>,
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
        Instruction::PutResolved {
            reference: pass.resolve(name)?,
            value: src,
            strict: declaration.strict,
        }
    } else {
        Instruction::Initialize { name, src }
    };
    if let Some(init) = target.next {
        pass.push(dst, Task::Emit(store))?;
        if matches!(declaration.kind, Kind::Using | Kind::AwaitUsing) {
            jillclimb_lower_try::register(pass, src, declaration.kind == Kind::AwaitUsing)?;
        }
        pass.push(src, Task::Named(init, name))
    } else {
        pass.load(src, Constant::Undefined)?;
        pass.emit(store)?;
        Ok(())
    }
}

/// Visit statement containers in source order. Expression subtrees, classes
/// and function bodies cannot contribute var names to this scope.
fn var_declarations<W, F>(
    pass: &mut Pass<'_, W, F>,
    first: Id,
    mut visit: impl FnMut(&mut Pass<'_, W, F>, Node) -> Result<(), Fault<Infallible>>,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<jillclimb_lower_function::Step>,
{
    let scope = pass.node(first)?.parent.ok_or(Fault::InvalidState)?;
    let mut id = first;
    loop {
        pass.charge(1)?;
        let mut item = pass.node(id)?;
        if matches!(item.kind, Kind::Var | Kind::FunctionDeclaration) {
            visit(pass, item)?;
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
