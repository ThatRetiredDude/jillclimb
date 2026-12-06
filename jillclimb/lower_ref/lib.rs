//! Assignment and update of ECMAScript references.
#![forbid(unsafe_code)]
#![no_std]

use bytecode::{
    BinaryOp, CodeHost, Condition, ConstantId, Cursor, Instruction, Register, Target, UnaryOp,
};
use lower_core::{Pass, PatternMode, Slot, Task};
use policy::Fault;
use syntax::{Id, Kind, Node};

/// After evaluating a property base and key, retain both below the operands
/// of the right-hand side. It can then use any higher scratch registers.
#[derive(Clone, Copy)]
pub struct Step {
    action: Action,
    strict: bool,
}

impl Step {
    fn apply<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
        reference: Reference,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let value = match reference {
            Reference::Name { .. } => dst,
            Reference::Property { key, .. } => pass.after(key)?,
        };
        if value != dst {
            pass.push(dst, Task::Emit(Instruction::Move { dst, src: value }))?;
        }
        // Only a read-modify-write performs GetValue before the RHS. It also
        // fixes the property key for the ensuing PutValue (ECMA-262 §6.2.5).
        if !matches!(self.action, Action::Set(_)) {
            if let Reference::Property { object, key } = reference {
                // GetValue throws on a nullish base before ToPropertyKey.
                // Convert once into a stable key reused by the later store.
                let skip = pass.emit(Instruction::Branch {
                    test: object,
                    when: Condition::Nullish,
                    target: Target(u32::MAX),
                })?;
                pass.emit(Instruction::ToPropertyKey { dst: key, src: key })?;
                pass.patch(skip, pass.current())?;
            }
            pass.emit(reference.get(value))?;
        }
        match self.action {
            Action::Set(rhs) | Action::Logical(_, rhs) => {
                if let Action::Logical(when, _) = self.action {
                    let branch = pass.emit(Instruction::Branch {
                        test: value,
                        when,
                        target: Target(u32::MAX),
                    })?;
                    pass.push(dst, Task::Patch(branch))?;
                }
                pass.push(dst, Task::Emit(reference.put(value, self.strict)))?;
                let evaluate = match reference {
                    Reference::Name {
                        inferred: Some(name),
                        ..
                    } => Task::Named(rhs, name),
                    Reference::Property { .. } | Reference::Name { inferred: None, .. } => {
                        Task::Node(rhs)
                    }
                };
                pass.push(value, evaluate)
            }
            Action::Compound(op, rhs) => {
                let right = pass.after(value)?;
                pass.push(dst, Task::Emit(reference.put(value, self.strict)))?;
                pass.push(
                    dst,
                    Task::Emit(Instruction::Binary {
                        dst: value,
                        op,
                        left: value,
                        right,
                    }),
                )?;
                pass.push(right, Task::Node(rhs))
            }
            Action::Update { op, postfix } => {
                let next = if postfix { pass.after(value)? } else { value };
                pass.emit(Instruction::Unary {
                    dst: value,
                    op: UnaryOp::ToNumeric,
                    src: value,
                })?;
                pass.emit(Instruction::Unary {
                    dst: next,
                    op,
                    src: value,
                })?;
                pass.emit(reference.put(next, self.strict))?;
                Ok(())
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum Reference {
    Name {
        reference: Cursor,
        inferred: Option<ConstantId>,
    },
    Property {
        object: Register,
        key: Register,
    },
}

impl Reference {
    const fn get(self, dst: Register) -> Instruction {
        match self {
            Self::Name { reference, .. } => Instruction::GetResolved { dst, reference },
            Self::Property { object, key } => Instruction::GetProperty { dst, object, key },
        }
    }

    pub const fn put(self, value: Register, strict: bool) -> Instruction {
        match self {
            Self::Name { reference, .. } => Instruction::PutResolved {
                reference,
                value,
                strict,
            },
            Self::Property { object, key } => Instruction::SetProperty {
                object,
                key,
                value,
                strict,
            },
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Set(Id),
    Logical(Condition, Id),
    Compound(BinaryOp, Id),
    Update { op: UnaryOp, postfix: bool },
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
    let lhs = node.first_child.ok_or(Fault::InvalidState)?;
    let token = pass.token(node)?;
    let action = if node.kind == Kind::Assignment {
        let rhs = pass.node(lhs)?.next.ok_or(Fault::InvalidState)?;
        let op = token.strip_suffix('=').ok_or(Fault::InvalidState)?;
        if op.is_empty() {
            if matches!(
                pass.node(lhs)?.kind,
                Kind::ArrayPattern | Kind::ObjectPattern
            ) {
                pass.push(dst, Task::Pattern(lhs, PatternMode::Assign))?;
                return pass.push(dst, Task::Node(rhs));
            }
            Action::Set(rhs)
        } else if let Some(when) = lower_expr::skip_condition(op) {
            Action::Logical(when, rhs)
        } else {
            Action::Compound(lower_expr::binary(op).ok_or(Fault::Unsupported)?, rhs)
        }
    } else {
        let op = match token {
            "++" => UnaryOp::Increment,
            "--" => UnaryOp::Decrement,
            _ => return Err(Fault::InvalidState),
        };
        Action::Update {
            op,
            postfix: node.kind == Kind::PostfixUpdate,
        }
    };
    let step = Step {
        action,
        strict: node.strict,
    };
    let id = pass.ungroup(lhs)?;
    let target = pass.take(id)?;
    if target.kind == Kind::Identifier {
        let name = pass.name(target)?;
        let reference = pass.resolve(name)?;
        // IsIdentifierRef excludes a parenthesized left-hand side (§8.4.4).
        let inferred = (id == lhs).then_some(name);
        return step.apply(
            pass,
            dst,
            Reference::Name {
                reference,
                inferred,
            },
        );
    }
    if target.kind == Kind::Member {
        pass.push(dst, step)?;
        return member(pass, dst, target);
    }
    // TODO(anp) support private references.
    Err(Fault::Unsupported)
}

/// Prepare a property reference in two adjacent registers. The eventual
/// read or write performs the nullish check and property key conversion.
pub fn member<H, F>(
    pass: &mut Pass<'_, H, F>,
    object: Register,
    node: Node,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    let base = node.first_child.ok_or(Fault::InvalidState)?;
    let property = pass.node(base)?.next.ok_or(Fault::InvalidState)?;
    let key = pass.after(object)?;
    pass.push(key, Task::Node(property))?;
    pass.push(object, Task::Node(base))
}

pub fn resume<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    step: Step,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    let key = pass.after(dst)?;
    step.apply(pass, dst, Reference::Property { object: dst, key })
}
