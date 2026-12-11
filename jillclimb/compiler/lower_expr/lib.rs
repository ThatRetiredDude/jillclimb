//! Left-to-right evaluation and short-circuiting of expression operands.
#![no_std]

use core::convert::Infallible;

use jillclimb_lower_core::{
    BinaryOp, Condition, Constant, Emitter, Exit, Forward, ImportPhase, Instruction, Pass, Pending,
    Register, Slot, Task, UnaryOp,
};
use jillclimb_lower_iterator::{IteratorKind, Protocol};
use jillclimb_policy::Fault;
use jillclimb_syntax::{Id, Kind, Node};

#[derive(Clone, Copy)]
pub enum Step {
    ShortCircuit(Condition, Id),
    Consequent(Id, Id),
    Alternate(Pending, Id),
    Yield,
    Delegate(IteratorKind),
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
    let token = pass.token(node)?;
    if matches!(node.kind, Kind::Unary | Kind::Binary | Kind::Conditional) {
        return operator(pass, dst, node, token);
    }
    if matches!(
        node.kind,
        Kind::Number
            | Kind::BigInt
            | Kind::RegExp
            | Kind::Identifier
            | Kind::String
            | Kind::TemplatePart
            | Kind::PropertyName
            | Kind::Null
            | Kind::Boolean
    ) {
        return primary(pass, dst, node, token);
    }
    control(pass, dst, node)
}

fn control<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    node: Node,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    let first = || node.first_child.ok_or(Fault::InvalidState);
    if matches!(node.kind, Kind::Group | Kind::ComputedName) {
        return pass.push(dst, Task::Node(first()?));
    }
    if node.kind == Kind::Sequence {
        return pass.push(dst, Task::Statements(first()?, None));
    }
    let phase = if node.kind == Kind::ImportCall {
        Some(ImportPhase::Evaluation)
    } else if node.kind == Kind::DeferredImportCall {
        Some(ImportPhase::Deferred)
    } else if node.kind == Kind::SourceImportCall {
        Some(ImportPhase::Source)
    } else {
        None
    };
    if let Some(phase) = phase {
        let first = first()?;
        let second = pass.node(first)?.next;
        let (specifier, options) = if phase == ImportPhase::Source {
            if second.is_some() {
                return Err(Fault::InvalidState);
            }
            (dst, dst)
        } else if second.is_some() {
            (dst, pass.after(dst)?)
        } else {
            // Keep the missing option below the first expression's scratch.
            pass.load(dst, Constant::Undefined)?;
            (pass.after(dst)?, dst)
        };
        pass.push(
            dst,
            Task::Emit(Instruction::ImportCall {
                dst,
                specifier,
                options,
                phase,
            }),
        )?;
        if let Some(id) = second {
            pass.push(options, Task::Node(id))?;
        }
        return pass.push(specifier, Task::Node(first));
    }
    if node.kind == Kind::Await {
        pass.push(dst, Task::Emit(Instruction::Await { dst, src: dst }))?;
        return pass.push(dst, Task::Node(first()?));
    }
    if node.kind == Kind::YieldStar {
        let kind = if async_generator(pass, node)? {
            IteratorKind::Async
        } else {
            IteratorKind::Sync
        };
        pass.push(dst, Step::Delegate(kind))?;
        let iterable = pass.after(dst)?;
        return pass.push(iterable, Task::Node(first()?));
    }
    if node.kind == Kind::Yield {
        pass.push(dst, Step::Yield)?;
        if async_generator(pass, node)? {
            pass.push(dst, Task::Emit(Instruction::Await { dst, src: dst }))?;
        }
        return if let Some(value) = node.first_child {
            pass.push(dst, Task::Node(value))
        } else {
            pass.load(dst, Constant::Undefined)
        };
    }
    // TODO(anp) lower additional syntax as its runtime operations land.
    Err(Fault::Unsupported)
}

fn primary<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    node: Node,
    token: &str,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    if node.kind == Kind::Number {
        let value = number(pass, token)?;
        return pass.load(dst, Constant::Number(value));
    }
    if node.kind == Kind::BigInt {
        let constant = pass.bigint(token)?;
        pass.emit(Instruction::LoadConstant { dst, constant })?;
        return Ok(());
    }
    if node.kind == Kind::RegExp {
        let body = token.strip_prefix('/').ok_or(Fault::InvalidState)?;
        let slash = body
            .bytes()
            .rposition(|byte| byte == b'/')
            .ok_or(Fault::InvalidState)?;
        let (pattern, suffix) = body.split_at_checked(slash).ok_or(Fault::InvalidState)?;
        let flags = suffix.strip_prefix('/').ok_or(Fault::InvalidState)?;
        let pattern = pass.string(pass.encoding().text(pattern).units())?;
        let flags = pass.string(flags.encode_utf16())?;
        pass.emit(Instruction::RegExp {
            dst,
            pattern,
            flags,
        })?;
        return Ok(());
    }
    if node.kind == Kind::Identifier {
        let name = pass.name(node)?;
        pass.emit(Instruction::LoadName {
            dst,
            name,
            strict: pass.strict_read(node.strict),
        })?;
        return Ok(());
    }
    if matches!(
        node.kind,
        Kind::String | Kind::TemplatePart | Kind::PropertyName
    ) {
        let constant = pass.name(node)?;
        pass.emit(Instruction::LoadConstant { dst, constant })?;
        return Ok(());
    }
    if node.kind == Kind::Null {
        return pass.load(dst, Constant::Null);
    }
    if node.kind == Kind::Boolean {
        return match token {
            "true" => pass.load(dst, Constant::Boolean(true)),
            "false" => pass.load(dst, Constant::Boolean(false)),
            _ => Err(Fault::InvalidState),
        };
    }
    Err(Fault::InvalidState)
}

fn number<W, F>(pass: &mut Pass<'_, W, F>, token: &str) -> Result<f64, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    if pass.sizing() {
        return Ok(0.0);
    }
    let (radix, digits) = jillclimb_lexer::numeric_parts(token);
    jillclimb_number_parse::literal(digits.as_bytes(), radix, || pass.charge(1))?
        .ok_or(Fault::InvalidState)
}

fn operator<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    node: Node,
    token: &str,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    let first = || node.first_child.ok_or(Fault::InvalidState);
    if node.kind == Kind::Unary {
        let mut operand = first()?;
        if token == "typeof" {
            operand = pass.ungroup(operand)?;
            if pass.node(operand)?.kind == Kind::Identifier {
                let id = pass.take(operand)?;
                let name = pass.name(id)?;
                pass.emit(Instruction::TypeofName {
                    dst,
                    name,
                    strict: pass.strict_read(id.strict),
                })?;
                return Ok(());
            }
        }
        let op = match token {
            "+" => UnaryOp::Plus,
            "-" => UnaryOp::Minus,
            "!" => UnaryOp::Not,
            "~" => UnaryOp::BitNot,
            "void" => UnaryOp::Void,
            "typeof" => UnaryOp::Typeof,
            _ => return Err(Fault::Unsupported),
        };
        pass.push(dst, Task::Emit(Instruction::Unary { dst, op, src: dst }))?;
        return pass.push(dst, Task::Node(operand));
    }
    if node.kind == Kind::Binary {
        let left = first()?;
        let id = pass.node(left)?.next.ok_or(Fault::InvalidState)?;
        // A pair of numeric literals cannot trigger an observable ToPrimitive.
        // Consume and meter both nodes in both passes without reassociating.
        if token == "+"
            && pass.node(left)?.kind == Kind::Number
            && pass.node(id)?.kind == Kind::Number
        {
            let a = pass.take(left)?;
            let a = number(pass, pass.token(a)?)?;
            let b = pass.take(id)?;
            let b = number(pass, pass.token(b)?)?;
            return pass.load(dst, Constant::Number(a + b));
        }
        if token == "in" && pass.node(left)?.kind == Kind::PrivateIdentifier {
            let node = pass.take(left)?;
            let name = pass.name(node)?;
            pass.push(
                dst,
                Task::Emit(Instruction::HasPrivate {
                    dst,
                    object: dst,
                    name,
                }),
            )?;
            return pass.push(dst, Task::Node(id));
        }
        if let Some(when) = skip_condition(token) {
            pass.push(dst, Step::ShortCircuit(when, id))?;
        } else {
            let op = binary(token).ok_or(Fault::Unsupported)?;
            let right = pass.after(dst)?;
            pass.push(
                dst,
                Task::Emit(Instruction::Binary {
                    dst,
                    op,
                    left: dst,
                    right,
                }),
            )?;
            pass.push(right, Task::Node(id))?;
        }
        return pass.push(dst, Task::Node(left));
    }
    if node.kind == Kind::Conditional {
        let test = first()?;
        let yes = pass.node(test)?.next.ok_or(Fault::InvalidState)?;
        let no = pass.node(yes)?.next.ok_or(Fault::InvalidState)?;
        pass.push(dst, Step::Consequent(yes, no))?;
        return pass.push(dst, Task::Node(test));
    }
    Err(Fault::InvalidState)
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
    match step {
        Step::Delegate(kind) => {
            let iterator = pass.after(dst)?;
            let next = pass.after(iterator)?;
            let result = pass.after(next)?;
            let callee = pass.after(result)?;
            Protocol::new(pass, iterator, callee)?
                .with_kind(kind)
                .delegate(dst, result)
        }
        Step::Yield => {
            // A normal resume skips the return path. An injected return
            // unwinds all surrounding finally blocks and open iterators.
            let suspend = pass.forward(Forward::Yield { dst, src: dst })?;
            let next = pass.forward(Forward::Jump)?;
            pass.patch(suspend, pass.current())?;
            pass.push(dst, Task::Patch(next))?;
            pass.push(dst, Task::Abrupt(Exit::Return))
        }
        Step::ShortCircuit(when, id) => {
            let branch = pass.forward(Forward::Branch { test: dst, when })?;
            pass.push(dst, Task::Patch(branch))?;
            pass.push(dst, Task::Node(id))
        }
        Step::Consequent(yes, no) => {
            let branch = pass.forward(Forward::Branch {
                test: dst,
                when: Condition::Falsy,
            })?;
            pass.push(dst, Step::Alternate(branch, no))?;
            pass.push(dst, Task::Node(yes))
        }
        Step::Alternate(branch, no) => {
            let jump = pass.forward(Forward::Jump)?;
            pass.patch(branch, pass.current())?;
            pass.push(dst, Task::Patch(jump))?;
            pass.push(dst, Task::Node(no))
        }
    }
}

/// A nested ordinary function has its own return semantics even when
/// enclosed by an asynchronous generator.
pub fn async_generator<W, F>(
    pass: &mut Pass<'_, W, F>,
    mut node: Node,
) -> Result<bool, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    while !node.kind.is_function() {
        pass.charge(1)?;
        node = pass.node(node.parent.ok_or(Fault::InvalidState)?)?;
    }
    Ok(matches!(
        node.kind,
        Kind::AsyncGeneratorExpression | Kind::AsyncGeneratorDeclaration
    ))
}

pub fn skip_condition(token: &str) -> Option<Condition> {
    match token {
        "&&" => Some(Condition::Falsy),
        "||" => Some(Condition::Truthy),
        "??" => Some(Condition::NotNullish),
        _ => None,
    }
}

pub fn binary(token: &str) -> Option<BinaryOp> {
    Some(match token {
        "+" => BinaryOp::Add,
        "-" => BinaryOp::Subtract,
        "*" => BinaryOp::Multiply,
        "/" => BinaryOp::Divide,
        "%" => BinaryOp::Remainder,
        "**" => BinaryOp::Exponentiate,
        "===" => BinaryOp::StrictEqual,
        "!==" => BinaryOp::StrictNotEqual,
        "==" => BinaryOp::Equal,
        "!=" => BinaryOp::NotEqual,
        "<" => BinaryOp::Less,
        "<=" => BinaryOp::LessEqual,
        ">" => BinaryOp::Greater,
        ">=" => BinaryOp::GreaterEqual,
        "&" => BinaryOp::BitAnd,
        "|" => BinaryOp::BitOr,
        "^" => BinaryOp::BitXor,
        "<<" => BinaryOp::LeftShift,
        ">>" => BinaryOp::RightShift,
        ">>>" => BinaryOp::UnsignedRightShift,
        "in" => BinaryOp::In,
        "instanceof" => BinaryOp::InstanceOf,
        _ => return None,
    })
}
