//! Emit closure creation in the enclosing region. Compile each deferred body
//! in its own region, with a fresh register count and no enclosing tasks.

#![forbid(unsafe_code)]
#![no_std]

use bytecode::{
    BinaryOp, CodeHost, Condition, Constant, ConstantId, Declaration, Function, FunctionId,
    FunctionKind, Instruction, Register, Target,
};
use lower_core::{Pass, Slot, Task};
use policy::Fault;
use syntax::{Id, Kind, Node};

#[derive(Clone, Copy)]
pub struct Step(Operation);

#[derive(Clone, Copy)]
enum Operation {
    Begin(Body),
    End(Body, Target, u32),
    Parameter(Parameter),
}

#[derive(Clone, Copy)]
struct Body {
    parameters: Id,
    name: Option<ConstantId>,
}

impl Body {
    fn begin<H, F>(self, pass: &mut Pass<'_, H, F>, dst: Register) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task> + Slot<Step>,
    {
        let parameters = pass.take(self.parameters)?;
        let body = parameters.next.ok_or(Fault::InvalidState)?;
        let mut count = 0u32;
        let mut length = 0u32;
        let mut simple = true;
        let mut has_expressions = false;
        let mut next = parameters.first_child;
        while let Some(id) = next {
            pass.charge(1)?;
            let node = pass.node(id)?;
            has_expressions |= node.kind == Kind::DefaultValue;
            count = count.checked_add(1).ok_or(Fault::Overflow)?;
            if simple && node.kind == Kind::BindingIdentifier {
                length = count;
            } else {
                simple = false;
            }
            next = node.next;
        }
        pass.push(dst, Step(Operation::End(self, pass.current(), length)))?;
        let task = if pass.node(body)?.kind == Kind::Block {
            Task::FunctionBody(body, has_expressions)
        } else {
            Task::Node(body)
        };
        pass.push(dst, task)?;

        // Declare all names before any defaults run. Walking the flat sibling
        // subtrees backwards schedules parameter initializers left to right.
        let mut end = self.parameters.index();
        for index in (0..count).rev() {
            let id =
                Id::new(end.checked_sub(1).ok_or(Fault::InvalidState)?).ok_or(Fault::Overflow)?;
            let node = pass.take(id)?;
            if node.parent != Some(self.parameters) {
                return Err(Fault::InvalidState);
            }
            end = usize::try_from(node.subtree_start).map_err(|_| Fault::Overflow)?;
            if end > id.index() {
                return Err(Fault::InvalidState);
            }
            let (binding, input) = if node.kind == Kind::DefaultValue {
                let binding = pass.take(node.first_child.ok_or(Fault::InvalidState)?)?;
                let initializer = binding.next.ok_or(Fault::InvalidState)?;
                (binding, Input::Default(initializer))
            } else if node.kind == Kind::Rest {
                (
                    pass.take(node.first_child.ok_or(Fault::InvalidState)?)?,
                    Input::Rest,
                )
            } else {
                (node, Input::Argument)
            };
            if binding.kind != Kind::BindingIdentifier {
                // TODO(anp) use binding pattern lowering for destructured parameters.
                return Err(Fault::Unsupported);
            }
            let name = pass.name(binding)?;
            let kind = if simple {
                Declaration::Var
            } else {
                Declaration::Let
            };
            pass.emit(Instruction::Declare { name, kind })?;
            pass.push(
                dst,
                Step(Operation::Parameter(Parameter {
                    name,
                    input,
                    index,
                    simple,
                })),
            )?;
        }
        Ok(())
    }

    fn end<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
        entry: Target,
        length: u32,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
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
                kind = FunctionKind::Class;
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
struct Parameter {
    name: ConstantId,
    input: Input,
    index: u32,
    simple: bool,
}

impl Parameter {
    fn initialize<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let name = self.name;
        let argument = if matches!(self.input, Input::Rest) {
            Instruction::Rest {
                dst,
                start: self.index,
            }
        } else {
            Instruction::Argument {
                dst,
                index: self.index,
            }
        };
        pass.emit(argument)?;
        // Only simple lists can repeat a name. Each occurrence replaces
        // the previous value, even when the last argument is absent.
        let store = if self.simple {
            Instruction::StoreName {
                name,
                src: dst,
                strict: false,
            }
        } else {
            Instruction::Initialize { name, src: dst }
        };
        if let Input::Default(initializer) = self.input {
            let test = pass.after(dst)?;
            pass.load(test, Constant::Undefined)?;
            pass.emit(Instruction::Binary {
                dst: test,
                op: BinaryOp::StrictEqual,
                left: dst,
                right: test,
            })?;
            let branch = pass.emit(Instruction::Branch {
                test,
                when: Condition::Falsy,
                target: Target(u32::MAX),
            })?;
            pass.push(dst, Task::Emit(store))?;
            pass.push(dst, Task::Patch(branch))?;
            pass.push(dst, Task::Named(initializer, name))
        } else {
            pass.emit(store)?;
            Ok(())
        }
    }
}

#[derive(Clone, Copy)]
enum Input {
    Argument,
    Default(Id),
    Rest,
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
    create(pass, dst, node, None, false)
}

/// An inferred name does not introduce a lexical binding.
pub fn named<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
    name: ConstantId,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    create(pass, dst, node, Some(name), false)
}

/// The enclosing declaration prologue stores the closure in its existing binding.
pub fn declaration<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
    name: ConstantId,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    create(pass, dst, node, Some(name), true)
}

/// Reserve an anonymous method for a property definition. The method's
/// caller supplies the receiver and computed property key at definition time.
pub fn method<H, F>(
    pass: &mut Pass<'_, H, F>,
    id: Id,
    name: Option<ConstantId>,
) -> Result<FunctionId, Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    let node = pass.take(id)?;
    let parameters = node.first_child.ok_or(Fault::InvalidState)?;
    defer(pass, parameters, name)
}

pub fn resume<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    step: Step,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    match step.0 {
        Operation::Begin(body) => body.begin(pass, dst),
        Operation::End(body, entry, length) => body.end(pass, dst, entry, length),
        Operation::Parameter(parameter) => parameter.initialize(pass, dst),
    }
}

fn create<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
    mut name: Option<ConstantId>,
    declaration: bool,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    let mut parameters = node.first_child.ok_or(Fault::InvalidState)?;
    let first = pass.node(parameters)?;
    let mut binding = None;
    if first.kind == Kind::BindingIdentifier {
        let identifier = pass.take(parameters)?;
        if !declaration {
            let local = pass.name(identifier)?;
            name = Some(local);
            binding = Some(local);
            pass.emit(Instruction::EnterScope)?;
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
    let function = defer(pass, parameters, name)?;
    pass.emit(Instruction::Closure { dst, function })?;
    if let Some(name) = binding {
        pass.emit(Instruction::Initialize { name, src: dst })?;
        pass.emit(Instruction::LeaveScope)?;
    }
    Ok(())
}

fn defer<H, F>(
    pass: &mut Pass<'_, H, F>,
    parameters: Id,
    name: Option<ConstantId>,
) -> Result<FunctionId, Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    if pass.node(parameters)?.kind != Kind::Parameters {
        return Err(Fault::InvalidState);
    }
    pass.defer(
        Register(0),
        Step(Operation::Begin(Body { parameters, name })),
    )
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
