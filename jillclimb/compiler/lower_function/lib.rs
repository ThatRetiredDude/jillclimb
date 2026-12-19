//! Emit closure creation in the enclosing region. Compile each deferred body
//! in its own region, with a fresh register count and no enclosing tasks.

#![no_std]

use core::convert::Infallible;

use jillclimb_lexer::identifier_chars;
use jillclimb_lower_core::{
    Constant, ConstantId, Declaration, Emitter, Function, FunctionId, FunctionKind, Instruction,
    Pass, PatternMode, Register, ScopeEntry, Slot, Target, Task,
};
use jillclimb_policy::Fault;
use jillclimb_syntax::{Id, Kind, Node};

#[derive(Clone, Copy)]
pub struct Step(Operation);

#[derive(Clone, Copy)]
enum Operation {
    Begin(Body),
    EnterBody(Id, bool),
    End(Body, Target, u32),
    Parameter(Parameter, u32),
    MapArguments(ConstantId),
}

/// An enclosing expression can name a function or class without binding it.
#[derive(Clone, Copy)]
pub enum InferredName {
    Anonymous,
    Fixed(ConstantId),
    Computed(Register),
}

/// An explicit binding takes precedence over any inferred name.
#[derive(Clone, Copy)]
pub enum Name {
    Binding(ConstantId),
    Inferred(InferredName),
}

impl Name {
    pub const fn fixed(self) -> Option<ConstantId> {
        match self {
            Self::Binding(id) | Self::Inferred(InferredName::Fixed(id)) => Some(id),
            Self::Inferred(InferredName::Anonymous | InferredName::Computed(_)) => None,
        }
    }

    /// Computed names retain the evaluated property key, including Symbols.
    pub const fn key(self) -> Option<Register> {
        if let Self::Inferred(InferredName::Computed(key)) = self {
            Some(key)
        } else {
            None
        }
    }
}

/// Instance elements run at entry for a base class and at this binding
/// after a successful super call for a derived class.
#[derive(Clone, Copy)]
pub enum Constructor {
    Base(u32),
    Derived(u32),
}

#[derive(Clone, Copy)]
struct Body {
    parameters: Id,
    name: Option<ConstantId>,
    constructor: Option<Constructor>,
}

impl Body {
    fn defer<W, F>(self, pass: &mut Pass<'_, W, F>) -> Result<FunctionId, Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task> + Slot<Step>,
    {
        if pass.node(self.parameters)?.kind != Kind::Parameters {
            return Err(Fault::InvalidState);
        }
        pass.defer(Register(0), Step(Operation::Begin(self)))
    }

    fn begin<W, F>(self, pass: &mut Pass<'_, W, F>, dst: Register) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task> + Slot<Step>,
    {
        let parameters = pass.take(self.parameters)?;
        let body = parameters.next.ok_or(Fault::InvalidState)?;
        let function = pass.node(parameters.parent.ok_or(Fault::InvalidState)?)?;
        let mut count = 0u32;
        let mut length = 0u32;
        let mut simple = true;
        let mut has_expressions = false;
        let mut binds_arguments = false;
        let mut next = parameters.first_child;
        while let Some(id) = next {
            let node = pass.node(id)?;
            let bindings = jillclimb_lower_pattern::inspect(pass, id)?;
            has_expressions |= bindings.has_expressions;
            binds_arguments |= bindings.binds_arguments;
            simple &= node.kind == Kind::BindingIdentifier;
            // Nested defaults affect the body environment, but only a
            // top-level initializer or rest parameter stops the length count.
            if count == length && !matches!(node.kind, Kind::DefaultValue | Kind::Rest) {
                length = length.checked_add(1).ok_or(Fault::Overflow)?;
            }
            count = count.checked_add(1).ok_or(Fault::Overflow)?;
            next = node.next;
        }
        pass.push(dst, Step(Operation::End(self, pass.current(), length)))?;
        match self.constructor {
            Some(Constructor::Base(fields)) => {
                for index in 0..fields {
                    pass.charge(1)?;
                    pass.emit(Instruction::RunField { index })?;
                }
            }
            Some(Constructor::Derived(fields)) => {
                pass.emit(Instruction::DerivedStart { fields })?;
            }
            None => {}
        }
        if has_expressions && !function.strict {
            // A sloppy direct eval in a parameter expression creates vars
            // outside the parameter bindings (§10.2.11).
            let exit = pass.enter_scope(ScopeEntry::Lexical)?;
            pass.push(dst, Task::Leave(exit))?;
        }
        if has_expressions || pass.node(body)?.kind == Kind::Block {
            pass.push(dst, Step(Operation::EnterBody(body, has_expressions)))?;
        } else {
            pass.push(dst, Task::Node(body))?;
        }

        let arguments = if !matches!(function.kind, Kind::Arrow | Kind::AsyncArrow)
            && !binds_arguments
            && uses_arguments(pass, parameters, body)?
            && (has_expressions || !body_binds_arguments(pass, body)?)
        {
            Some(pass.string("arguments".encode_utf16())?)
        } else {
            None
        };
        let mapped = simple && !function.strict;
        if mapped && let Some(name) = arguments {
            // Simple parameters execute no guest code. Link each argument
            // after all duplicate parameter stores have taken effect.
            pass.push(dst, Step(Operation::MapArguments(name)))?;
        }

        // Declare all names before any defaults run. Walking the flat sibling
        // subtrees backwards schedules parameter initializers left to right.
        let mut end = self.parameters.index();
        for index in (0..count).rev() {
            let id =
                Id::new(end.checked_sub(1).ok_or(Fault::InvalidState)?).ok_or(Fault::Overflow)?;
            let node = pass.node(id)?;
            if node.parent != Some(self.parameters) {
                return Err(Fault::InvalidState);
            }
            end = usize::try_from(node.subtree_start).map_err(|_| Fault::Overflow)?;
            if end > id.index() {
                return Err(Fault::InvalidState);
            }
            let parameter = Parameter::declare(pass, id, simple, function.strict)?;
            pass.push(dst, Step(Operation::Parameter(parameter, index)))?;
        }
        if let Some(name) = arguments {
            let kind = if function.strict {
                Declaration::Const
            } else {
                Declaration::Let
            };
            pass.emit(Instruction::Declare { name, kind })?;
            if !mapped {
                // Parameter expressions can read the unmapped object.
                initialize_arguments(pass, dst, name, false)?;
            }
        }
        Ok(())
    }

    fn end<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        dst: Register,
        entry: Target,
        length: u32,
    ) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let parameters = pass.node(self.parameters)?;
        let node = pass.node(parameters.parent.ok_or(Fault::InvalidState)?)?;
        let block = pass.node(parameters.next.ok_or(Fault::InvalidState)?)?.kind == Kind::Block;
        if block {
            // Falling off a statement body discards its completion value.
            pass.load(dst, Constant::Undefined)?;
        }
        pass.emit(Instruction::Return { src: dst })?;
        let mut source = node.span;
        let mut kind = function_kind(node.kind, false).ok_or(Fault::InvalidState)?;
        if matches!(
            node.kind,
            Kind::FunctionExpression
                | Kind::AsyncFunctionExpression
                | Kind::GeneratorExpression
                | Kind::AsyncGeneratorExpression
        ) && let Some(parent) = node.parent
        {
            let parent = pass.node(parent)?;
            if matches!(parent.kind, Kind::Method | Kind::Getter | Kind::Setter) {
                kind = function_kind(node.kind, true).ok_or(Fault::InvalidState)?;
                source = parent.span;
            } else if parent.kind == Kind::Constructor {
                // A constructor's [[SourceText]] includes the whole class.
                let body = pass.node(parent.parent.ok_or(Fault::InvalidState)?)?;
                let class = pass.node(body.parent.ok_or(Fault::InvalidState)?)?;
                if body.kind != Kind::ClassBody
                    || !matches!(class.kind, Kind::ClassDeclaration | Kind::ClassExpression)
                {
                    return Err(Fault::InvalidState);
                }
                kind = match self.constructor.ok_or(Fault::InvalidState)? {
                    Constructor::Base(_) => FunctionKind::Class,
                    Constructor::Derived(_) => FunctionKind::DerivedClass,
                };
                source = class.span;
            }
        }
        pass.end_function(Function {
            kind,
            strict: node.strict,
            entry,
            registers: 1,
            length,
            name: self.name,
            source_start: source.start,
            source_end: source.end,
        })
    }
}

#[derive(Clone, Copy)]
enum Parameter {
    Simple { name: ConstantId, strict: bool },
    Pattern(Id),
    Rest(Id),
}

impl Parameter {
    fn declare<W, F>(
        pass: &mut Pass<'_, W, F>,
        id: Id,
        simple: bool,
        strict: bool,
    ) -> Result<Self, Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        if simple {
            let node = pass.take(id)?;
            let name = pass.name(node)?;
            pass.emit(Instruction::Declare {
                name,
                kind: Declaration::Var,
            })?;
            return Ok(Self::Simple { name, strict });
        }
        jillclimb_lower_pattern::declare(pass, id, Declaration::Let)?;
        if pass.node(id)?.kind == Kind::Rest {
            let child = pass.take(id)?.first_child.ok_or(Fault::InvalidState)?;
            Ok(Self::Rest(child))
        } else {
            Ok(Self::Pattern(id))
        }
    }

    fn initialize<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        dst: Register,
        index: u32,
    ) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let argument = if matches!(self, Self::Rest(_)) {
            Instruction::Rest { dst, start: index }
        } else {
            Instruction::Argument { dst, index }
        };
        pass.emit(argument)?;
        match self {
            Self::Simple { name, strict } => {
                // Each occurrence replaces the previous value even when
                // the last argument for a duplicate name is absent.
                pass.emit(Instruction::StoreName {
                    name,
                    src: dst,
                    strict,
                })?;
                Ok(())
            }
            Self::Pattern(id) | Self::Rest(id) => {
                pass.push(dst, Task::Pattern(id, PatternMode::Initialize))
            }
        }
    }
}

/// The enclosing declaration prologue stores the closure in its existing binding.
pub fn declaration<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    node: Node,
    name: ConstantId,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    start(pass, dst, node, Name::Binding(name))
}

/// Reserve an anonymous method for a property definition. The method's
/// caller supplies the receiver and computed property key at definition time.
pub fn method<W, F>(
    pass: &mut Pass<'_, W, F>,
    id: Id,
    name: Option<ConstantId>,
) -> Result<FunctionId, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    let node = pass.take(id)?;
    let parameters = node.first_child.ok_or(Fault::InvalidState)?;
    defer(pass, parameters, name)
}

/// Reserve an explicit constructor and record its instance element count.
pub fn constructor<W, F>(
    pass: &mut Pass<'_, W, F>,
    id: Id,
    name: Option<ConstantId>,
    constructor: Constructor,
) -> Result<FunctionId, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    let node = pass.take(id)?;
    let parameters = node.first_child.ok_or(Fault::InvalidState)?;
    Body {
        parameters,
        name,
        constructor: Some(constructor),
    }
    .defer(pass)
}

pub fn resume<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    step: Step,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    match step.0 {
        Operation::Begin(body) => body.begin(pass, dst),
        Operation::EnterBody(id, parameter_expressions) => {
            if parameter_expressions {
                let exit = pass.enter_scope(ScopeEntry::ParameterBody)?;
                // Closures created by parameters cannot see body variables,
                // including those introduced by eval in a concise arrow.
                pass.push(dst, Task::Leave(exit))?;
            } else {
                pass.emit(Instruction::EnterBody {
                    parameter_expressions: false,
                })?;
            }
            let body = if pass.node(id)?.kind == Kind::Block {
                Task::FunctionBody(id, parameter_expressions)
            } else {
                Task::Node(id)
            };
            pass.push(dst, body)
        }
        Operation::End(body, entry, length) => body.end(pass, dst, entry, length),
        Operation::Parameter(parameter, index) => parameter.initialize(pass, dst, index),
        Operation::MapArguments(name) => initialize_arguments(pass, dst, name, true),
    }
}

/// Create a closure in its declaration scope or infer an expression's name.
/// A named expression introduces its own immutable binding.
pub fn start<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    node: Node,
    mut name: Name,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    let mut parameters = node.first_child.ok_or(Fault::InvalidState)?;
    let first = pass.node(parameters)?;
    let mut binding = None;
    if first.kind == Kind::BindingIdentifier {
        let identifier = pass.take(parameters)?;
        if matches!(name, Name::Inferred(_)) {
            let local = pass.name(identifier)?;
            name = Name::Binding(local);
            binding = Some((local, pass.enter_scope(ScopeEntry::Lexical)?));
            pass.emit(Instruction::Declare {
                name: local,
                kind: Declaration::FunctionName,
            })?;
        }
        parameters = first.next.ok_or(Fault::InvalidState)?;
    } else if node.kind == Kind::AsyncArrow && first.kind == Kind::Identifier {
        // The async arrow cover grammar keeps the contextual keyword as a leaf.
        pass.take(parameters)?;
        parameters = first.next.ok_or(Fault::InvalidState)?;
    }
    let function = defer(pass, parameters, name.fixed())?;
    let closure = if let Some(key) = name.key() {
        Instruction::NamedClosure { dst, function, key }
    } else {
        Instruction::Closure { dst, function }
    };
    pass.emit(closure)?;
    if let Some((name, exit)) = binding {
        pass.emit(Instruction::Initialize { name, src: dst })?;
        exit.emit(pass)?;
    }
    Ok(())
}

pub const fn is_declaration(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::FunctionDeclaration
            | Kind::AsyncFunctionDeclaration
            | Kind::GeneratorDeclaration
            | Kind::AsyncGeneratorDeclaration
    )
}

/// Queue a function body whose enclosing scope owns its creation.
pub fn defer<W, F>(
    pass: &mut Pass<'_, W, F>,
    parameters: Id,
    name: Option<ConstantId>,
) -> Result<FunctionId, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    Body {
        parameters,
        name,
        constructor: None,
    }
    .defer(pass)
}

fn initialize_arguments<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    name: ConstantId,
    mapped: bool,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    pass.emit(Instruction::Arguments { dst, mapped })?;
    pass.emit(Instruction::Initialize { name, src: dst })?;
    Ok(())
}

// With no parameter expressions, a top-level function or lexical
// declaration of arguments replaces the implicit binding (§10.2.11).
fn body_binds_arguments<W, F>(
    pass: &mut Pass<'_, W, F>,
    body: Id,
) -> Result<bool, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    let mut statement = pass.node(body)?.first_child;
    while let Some(id) = statement {
        pass.charge(1)?;
        let node = pass.node(id)?;
        statement = node.next;
        let node = pass.unlabel(node)?;
        if is_declaration(node.kind) || node.kind == Kind::ClassDeclaration {
            let name = node.first_child.ok_or(Fault::InvalidState)?;
            if jillclimb_lower_pattern::inspect(pass, name)?.binds_arguments {
                return Ok(true);
            }
        } else if matches!(
            node.kind,
            Kind::Let | Kind::Const | Kind::Using | Kind::AwaitUsing
        ) {
            let mut binding = node.first_child;
            while let Some(id) = binding {
                let node = pass.node(id)?;
                let target = node.first_child.ok_or(Fault::InvalidState)?;
                if jillclimb_lower_pattern::inspect(pass, target)?.binds_arguments {
                    return Ok(true);
                }
                binding = node.next;
            }
        }
    }
    Ok(false)
}

// Arrows and direct eval can observe the enclosing arguments object.
// Other functions have their own binding and form disjoint subtrees.
fn uses_arguments<W, F>(
    pass: &mut Pass<'_, W, F>,
    parameters: Node,
    body: Id,
) -> Result<bool, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    let start = usize::try_from(parameters.subtree_start).map_err(|_| Fault::Overflow)?;
    let mut index = body.index();
    loop {
        pass.charge(1)?;
        let node = pass.node(Id::new(index).ok_or(Fault::Overflow)?)?;
        if matches!(node.kind, Kind::Identifier | Kind::BindingIdentifier) {
            let raw = pass.token(node)?;
            pass.charge(raw.len())?;
            let chars = identifier_chars(raw);
            if chars.clone().eq("arguments".chars())
                || node.kind == Kind::Identifier && chars.eq("eval".chars())
            {
                return Ok(true);
            }
        } else if node.kind.is_function() && !matches!(node.kind, Kind::Arrow | Kind::AsyncArrow) {
            let first = usize::try_from(node.subtree_start).map_err(|_| Fault::Overflow)?;
            if first > index {
                return Err(Fault::InvalidState);
            }
            index = first;
        }
        if index == start {
            return Ok(false);
        }
        if index < start {
            return Err(Fault::InvalidState);
        }
        index = index.checked_sub(1).ok_or(Fault::InvalidState)?;
    }
}

fn function_kind(kind: Kind, method: bool) -> Option<FunctionKind> {
    let (ordinary, member) = if matches!(kind, Kind::FunctionDeclaration | Kind::FunctionExpression)
    {
        (FunctionKind::Normal, FunctionKind::Method)
    } else if matches!(kind, Kind::GeneratorDeclaration | Kind::GeneratorExpression) {
        (FunctionKind::Generator, FunctionKind::GeneratorMethod)
    } else if matches!(
        kind,
        Kind::AsyncFunctionDeclaration | Kind::AsyncFunctionExpression
    ) {
        (FunctionKind::Async, FunctionKind::AsyncMethod)
    } else if matches!(
        kind,
        Kind::AsyncGeneratorDeclaration | Kind::AsyncGeneratorExpression
    ) {
        (
            FunctionKind::AsyncGenerator,
            FunctionKind::AsyncGeneratorMethod,
        )
    } else if kind == Kind::Arrow {
        return Some(FunctionKind::Arrow);
    } else if kind == Kind::AsyncArrow {
        return Some(FunctionKind::AsyncArrow);
    } else {
        return None;
    };
    Some(if method { member } else { ordinary })
}
