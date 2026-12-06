//! Left-to-right evaluation and short-circuiting of expression operands.
#![forbid(unsafe_code)]
#![no_std]

use bytecode::{BinaryOp, CodeHost, Condition, Constant, Instruction, Register, Target, UnaryOp};
use lower_core::{Pass, Slot, Task};
use policy::Fault;
use syntax::{Id, Kind, Node};

#[derive(Clone, Copy)]
pub enum Step {
    ShortCircuit(Condition, Id),
    Consequent(Id, Id),
    Alternate(Target, Id),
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
    let token = pass.token(node)?;
    let first = || node.first_child.ok_or(Fault::InvalidState);
    if node.kind == Kind::Group {
        return pass.push(dst, Task::Node(first()?));
    }
    if node.kind == Kind::Sequence {
        return pass.push(dst, Task::Statements(first()?));
    }
    if node.kind == Kind::Number {
        let value = if pass.sizing() {
            0.0
        } else {
            number(token.as_bytes(), || pass.charge(1))?
        };
        return pass.load(dst, Constant::Number(value));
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
    if node.kind == Kind::Unary {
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
        return pass.push(dst, Task::Node(first()?));
    }
    if node.kind == Kind::Binary {
        let left = first()?;
        let id = pass.node(left)?.next.ok_or(Fault::InvalidState)?;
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
    // TODO(anp) lower additional syntax as its runtime operations land.
    Err(Fault::Unsupported)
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
    let target = Target(u32::MAX);
    match step {
        Step::ShortCircuit(when, id) => {
            let branch = pass.emit(Instruction::Branch {
                test: dst,
                when,
                target,
            })?;
            pass.push(dst, Task::Patch(branch))?;
            pass.push(dst, Task::Node(id))
        }
        Step::Consequent(yes, no) => {
            let branch = pass.emit(Instruction::Branch {
                test: dst,
                when: Condition::Falsy,
                target,
            })?;
            pass.push(dst, Step::Alternate(branch, no))?;
            pass.push(dst, Task::Node(yes))
        }
        Step::Alternate(branch, no) => {
            let jump = pass.emit(Instruction::Jump { target })?;
            pass.patch(branch, pass.current())?;
            pass.push(dst, Task::Patch(jump))?;
            pass.push(dst, Task::Node(no))
        }
    }
}

fn skip_condition(token: &str) -> Option<Condition> {
    match token {
        "&&" => Some(Condition::Falsy),
        "||" => Some(Condition::Truthy),
        "??" => Some(Condition::NotNullish),
        _ => None,
    }
}

fn binary(token: &str) -> Option<BinaryOp> {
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

/// The scanner validates separators and excludes legacy numerals in strict code.
fn number<E>(
    token: &[u8],
    mut charge: impl FnMut() -> Result<(), Fault<E>>,
) -> Result<f64, Fault<E>> {
    let (digits, radix) = match token {
        [b'0', b'x' | b'X', digits @ ..] => (digits, 16),
        [b'0', b'b' | b'B', digits @ ..] => (digits, 2),
        [b'0', b'o' | b'O', digits @ ..] => (digits, 8),
        [b'0', b'0'..=b'7', rest @ ..] => {
            let mut radix = 8;
            for digit in rest {
                charge()?;
                if !matches!(digit, b'0'..=b'7') {
                    radix = 10;
                    break;
                }
            }
            (token, radix)
        }
        _ => (token, 10),
    };
    number_parse::literal(digits, radix, charge)?.ok_or(Fault::InvalidState)
}
