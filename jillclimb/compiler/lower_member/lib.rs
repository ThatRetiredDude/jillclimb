//! Property references, call windows, optional chains and template evaluation.

#![no_std]

use core::convert::Infallible;

use jillclimb_bytecode::{
    BinaryOp, CallKind, CodeHost, Condition, Constant, Cursor, Forward, Instruction, Register,
    Target,
};
use jillclimb_lower_core::{Pass, Slot, Task};
use jillclimb_policy::Fault;
use jillclimb_syntax::{Id, Kind, Node};

#[derive(Clone, Copy)]
pub struct Step(Operation);

#[derive(Clone, Copy)]
enum Operation {
    Suffix(Id, Role, Option<Target>),
    Property(Id, Role, Option<Target>),
    Arguments(Arguments),
    List(Option<Id>, Cursor, CallKind, Register),
    Spread(Cursor),
    Template(Id, Register),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Role {
    Value,
    Receiver,
    Delete { strict: bool },
}

#[derive(Clone, Copy)]
struct Arguments {
    invocation: Invocation,
    tagged: bool,
    guard: Option<Target>,
    next: Option<Id>,
    last: Register,
    count: u32,
}

impl Arguments {
    /// Move any already evaluated arguments into the private list. Their
    /// window can then serve as scratch space for the rest of the call.
    fn list<H, F>(self, pass: &mut Pass<'_, H, F>, dst: Register) -> Result<(), Fault<Infallible>>
    where
        H: CodeHost,
        F: Slot<Task> + Slot<Step>,
    {
        let list = pass.begin_cursor()?;
        let kind = match self.invocation {
            Invocation::Function | Invocation::Reference => CallKind::Call,
            Invocation::Construct => CallKind::Construct,
            Invocation::Super => CallKind::Super,
            Invocation::Eval { strict: true } => CallKind::StrictEval,
            Invocation::Eval { strict: false } => CallKind::Eval,
        };
        let mut previous = if matches!(kind, CallKind::Construct | CallKind::Super) {
            dst
        } else {
            pass.after(dst)?
        };
        let value = pass.after(previous)?;
        pass.emit(Instruction::StartList { list })?;
        for _ in 0..self.count {
            pass.charge(1)?;
            previous = pass.after(previous)?;
            pass.emit(Instruction::AppendList {
                list,
                value: previous,
            })?;
        }
        pass.push(dst, Step(Operation::List(self.next, list, kind, value)))
    }

    /// Store interleaved cooked and raw constants before lowering substitutions.
    /// Only substitutions appear in the argument window after the template object.
    fn template<H, F>(&mut self, pass: &mut Pass<'_, H, F>) -> Result<(), Fault<Infallible>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let node = pass.take(self.next.ok_or(Fault::InvalidState)?)?;
        if node.kind != Kind::Template {
            return Err(Fault::InvalidState);
        }
        let mut part = node.first_child.ok_or(Fault::InvalidState)?;
        let mut first = None;
        let mut count = 0u32;
        loop {
            let node = pass.take(part)?;
            if node.kind != Kind::TemplatePart {
                return Err(Fault::InvalidState);
            }
            let token = pass.token(node)?;
            pass.charge(token.len())?;
            let literal = jillclimb_literal::scan(token).map_err(|_| Fault::InvalidState)?;
            let cooked = match literal.cooked() {
                Some(units) => pass.string(units)?,
                None => pass.constant(Constant::Undefined)?,
            };
            pass.string(literal.template_raw().ok_or(Fault::InvalidState)?)?;
            if first.is_none() {
                first = Some(cooked);
                self.next = node.next;
            }
            count = count.checked_add(1).ok_or(Fault::Overflow)?;
            let Some(expression) = node.next else {
                break;
            };
            part = pass.node(expression)?.next.ok_or(Fault::InvalidState)?;
        }
        self.last = pass.after(self.last)?;
        pass.emit(Instruction::Template {
            dst: self.last,
            first: first.ok_or(Fault::InvalidState)?,
            count,
        })?;
        self.count = 1;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Invocation {
    Function,
    Eval { strict: bool },
    Reference,
    Construct,
    Super,
}

pub fn start<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
) -> Result<(), Fault<Infallible>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    if node.kind == Kind::Template {
        let part = node.first_child.ok_or(Fault::InvalidState)?;
        if pass.node(part)?.next.is_some() {
            pass.push(dst, Step(Operation::Template(part, dst)))?;
        }
        return pass.push(dst, Task::Node(part));
    }
    if node.kind == Kind::Unary && pass.token(node)? == "delete" {
        let id = pass.ungroup(node.first_child.ok_or(Fault::InvalidState)?)?;
        let operand = pass.node(id)?;
        if operand.kind == Kind::Identifier {
            if node.strict {
                return Err(Fault::InvalidState);
            }
            pass.take(id)?;
            let name = pass.name(operand)?;
            pass.emit(Instruction::DeleteName { dst, name })?;
            return Ok(());
        }
        if property(pass, operand)? {
            let role = Role::Delete {
                strict: node.strict,
            };
            return pass.push(dst, Step(Operation::Suffix(id, role, None)));
        }
        // A value operand still evaluates for effects before returning true.
        let constant = pass.constant(Constant::Boolean(true))?;
        pass.push(dst, Task::Emit(Instruction::LoadConstant { dst, constant }))?;
        return pass.push(dst, Task::Node(id));
    }
    suffix(pass, dst, node, Role::Value, None)
}

/// Capture a callable and its receiver at the point the reference is
/// evaluated. Class decorators invoke the pair only after element definition.
pub fn capture<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    id: Id,
) -> Result<(), Fault<Infallible>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    let id = pass.ungroup(id)?;
    let node = pass.node(id)?;
    let receiver = pass.after(dst)?;
    if node.kind == Kind::Identifier {
        return named_reference(pass, dst, receiver, id);
    }
    if property(pass, node)? {
        return pass.push(dst, Step(Operation::Suffix(id, Role::Receiver, None)));
    }
    // Value expressions may clobber the entire suffix, including the
    // receiver register. Clear it after the expression has finished.
    let constant = pass.constant(Constant::Undefined)?;
    pass.push(
        dst,
        Task::Emit(Instruction::LoadConstant {
            dst: receiver,
            constant,
        }),
    )?;
    pass.push(dst, Task::Node(id))
}

pub fn resume<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    step: Step,
) -> Result<(), Fault<Infallible>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    match step.0 {
        Operation::Suffix(id, role, short) => {
            let node = pass.node(id)?;
            if matches!(
                node.kind,
                Kind::Member | Kind::OptionalMember | Kind::Call | Kind::OptionalCall | Kind::Chain
            ) {
                pass.take(id)?;
                suffix(pass, dst, node, role, short)
            } else {
                pass.push(dst, Task::Node(id))
            }
        }
        Operation::Property(id, role, guard) => {
            branch(pass, dst, guard)?;
            let mut last = dst;
            if role == Role::Receiver {
                last = pass.after(dst)?;
                pass.emit(Instruction::Move {
                    dst: last,
                    src: dst,
                })?;
            }
            if pass.node(id)?.kind == Kind::PrivateIdentifier {
                if matches!(role, Role::Delete { .. }) {
                    return Err(Fault::InvalidState);
                }
                let node = pass.take(id)?;
                let name = pass.name(node)?;
                pass.emit(Instruction::GetPrivate {
                    dst,
                    object: dst,
                    name,
                })?;
                return Ok(());
            }
            let key = pass.after(last)?;
            let instruction = if let Role::Delete { strict } = role {
                Instruction::DeleteProperty {
                    dst,
                    object: dst,
                    key,
                    strict,
                }
            } else {
                Instruction::GetProperty {
                    dst,
                    object: dst,
                    key,
                }
            };
            pass.push(dst, Task::Emit(instruction))?;
            pass.push(key, Task::Node(id))
        }
        Operation::Template(id, src) => {
            let node = pass.node(id)?;
            if src != dst {
                // ToString must precede evaluation of the next substitution.
                // Binary addition alone would use the default primitive hint.
                if node.kind != Kind::TemplatePart {
                    pass.emit(Instruction::ToString { dst: src, src })?;
                }
                pass.emit(Instruction::Binary {
                    dst,
                    left: dst,
                    right: src,
                    op: BinaryOp::Add,
                })?;
            }
            if let Some(next) = node.next {
                let src = pass.after(dst)?;
                pass.push(dst, Step(Operation::Template(next, src)))?;
                pass.push(src, Task::Node(next))?;
            }
            Ok(())
        }
        Operation::List(next, list, kind, value) => {
            let Some(id) = next else {
                pass.emit(Instruction::CallList {
                    dst,
                    callee: dst,
                    list,
                    kind,
                })?;
                return pass.end_cursor();
            };
            let node = pass.node(id)?;
            pass.push(dst, Step(Operation::List(node.next, list, kind, value)))?;
            if node.kind == Kind::Spread {
                let operand = pass.take(id)?.first_child.ok_or(Fault::InvalidState)?;
                pass.push(value, Step(Operation::Spread(list)))?;
                pass.push(value, Task::Node(operand))
            } else {
                pass.push(value, Task::Emit(Instruction::AppendList { list, value }))?;
                pass.push(value, Task::Node(id))
            }
        }
        Operation::Spread(list) => jillclimb_lower_iterator::spread(pass, dst, |pass, value| {
            pass.emit(Instruction::AppendList { list, value })?;
            Ok(())
        }),
        Operation::Arguments(mut args) => {
            branch(pass, dst, args.guard.take())?;
            if args.count == 0 {
                if matches!(args.invocation, Invocation::Function) {
                    pass.load(args.last, Constant::Undefined)?;
                }
                if args.tagged {
                    args.template(pass)?;
                }
            }
            if let Some(id) = args.next {
                let argument = pass.node(id)?;
                if argument.kind == Kind::Spread {
                    return args.list(pass, dst);
                }
                args.next = if args.tagged {
                    pass.node(argument.next.ok_or(Fault::InvalidState)?)?.next
                } else {
                    argument.next
                };
                args.count = args.count.checked_add(1).ok_or(Fault::Overflow)?;
                args.last = pass.after(args.last)?;
                pass.push(dst, Step(Operation::Arguments(args)))?;
                return pass.push(args.last, Task::Node(id));
            }
            let count = args.count;
            pass.emit(match args.invocation {
                Invocation::Construct => Instruction::Construct {
                    dst,
                    callee: dst,
                    count,
                },
                Invocation::Super => Instruction::ConstructSuper {
                    dst,
                    callee: dst,
                    count,
                },
                Invocation::Eval { strict } => Instruction::CallEval {
                    dst,
                    callee: dst,
                    count,
                    strict,
                },
                Invocation::Function | Invocation::Reference => Instruction::Call {
                    dst,
                    callee: dst,
                    count,
                },
            })?;
            Ok(())
        }
    }
}

fn suffix<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
    role: Role,
    short: Option<Target>,
) -> Result<(), Fault<Infallible>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    let first = node.first_child.ok_or(Fault::InvalidState)?;
    if node.kind == Kind::Chain {
        // One exit for the entire chain. A nullish guard skips all remaining
        // property keys and arguments without allocating a branch fixup list.
        let enter = pass.forward(Forward::Jump)?;
        let exit = pass.current();
        let skipped = match role {
            Role::Value | Role::Receiver => Constant::Undefined,
            Role::Delete { .. } => Constant::Boolean(true),
        };
        pass.load(dst, skipped)?;
        if role == Role::Receiver {
            let receiver = pass.after(dst)?;
            pass.emit(Instruction::Move {
                dst: receiver,
                src: dst,
            })?;
        }
        let end = pass.forward(Forward::Jump)?;
        pass.patch(enter, pass.current())?;
        pass.push(dst, Task::Patch(end))?;
        return pass.push(dst, Step(Operation::Suffix(first, role, Some(exit))));
    }
    let guard = if matches!(node.kind, Kind::OptionalCall | Kind::OptionalMember) {
        Some(short.ok_or(Fault::InvalidState)?)
    } else {
        None
    };
    let next = pass.node(first)?.next;
    if matches!(node.kind, Kind::Member | Kind::OptionalMember) {
        if pass.node(first)?.kind == Kind::Super {
            let receiver = if role == Role::Receiver {
                pass.after(dst)?
            } else {
                dst
            };
            return jillclimb_lower_ref::member(pass, receiver, node, |reference| {
                Task::Emit(if matches!(role, Role::Delete { .. }) {
                    Instruction::DeleteSuper
                } else {
                    reference.get(dst)
                })
            });
        }
        let key = next.ok_or(Fault::InvalidState)?;
        pass.push(dst, Step(Operation::Property(key, role, guard)))?;
        return pass.push(dst, Step(Operation::Suffix(first, Role::Value, short)));
    }
    if !matches!(
        node.kind,
        Kind::New | Kind::Call | Kind::OptionalCall | Kind::TaggedTemplate
    ) {
        return Err(Fault::Unsupported);
    }

    // Parentheses preserve a method's receiver but end optional chaining.
    // A comma, conditional or other value expression loses the receiver.
    let callee = pass.ungroup(first)?;
    let short = if callee == first { short } else { None };
    let reference = pass.node(callee)?;
    let named = node.kind != Kind::New && reference.kind == Kind::Identifier;
    let (invocation, role, last) = if reference.kind == Kind::Super {
        if node.kind != Kind::Call || callee != first {
            return Err(Fault::InvalidState);
        }
        (Invocation::Super, Role::Value, dst)
    } else if node.kind == Kind::New {
        (Invocation::Construct, Role::Value, dst)
    } else if property(pass, reference)? {
        (Invocation::Reference, Role::Receiver, pass.after(dst)?)
    } else if named {
        let mut invocation = Invocation::Reference;
        if node.kind == Kind::Call {
            let token = pass.token(reference)?;
            pass.charge(token.len())?;
            if jillclimb_lexer::identifier_chars(token).eq("eval".chars()) {
                // Execution must also check the callee's intrinsic identity.
                invocation = Invocation::Eval {
                    strict: node.strict,
                };
            }
        }
        (invocation, Role::Value, pass.after(dst)?)
    } else {
        (Invocation::Function, Role::Value, pass.after(dst)?)
    };
    let args = Arguments {
        invocation,
        tagged: node.kind == Kind::TaggedTemplate,
        guard,
        next,
        last,
        count: 0,
    };
    if matches!(invocation, Invocation::Super) {
        // Capture the superclass before arguments can change it. Both
        // argument paths bind this immediately after successful construction.
        pass.take(callee)?;
        pass.emit(Instruction::SuperConstructor { dst })?;
        pass.push(dst, Task::Emit(Instruction::BindThis { src: dst }))?;
        return pass.push(dst, Step(Operation::Arguments(args)));
    }
    pass.push(dst, Step(Operation::Arguments(args)))?;
    if named {
        return named_reference(pass, dst, last, callee);
    }
    pass.push(dst, Step(Operation::Suffix(callee, role, short)))
}

/// Resolve once. A getter or @@unscopables hook can change the property
/// or its visibility without changing this call's base.
fn named_reference<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    receiver: Register,
    id: Id,
) -> Result<(), Fault<Infallible>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    let node = pass.take(id)?;
    let name = pass.name(node)?;
    let reference = pass.resolve(name)?;
    pass.emit(Instruction::GetResolved { dst, reference })?;
    pass.emit(Instruction::WithBase {
        dst: receiver,
        reference,
    })?;
    pass.end_reference(reference)
}

fn property<H, F>(pass: &Pass<'_, H, F>, mut node: Node) -> Result<bool, Fault<Infallible>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    if node.kind == Kind::Chain {
        node = pass.node(node.first_child.ok_or(Fault::InvalidState)?)?;
    }
    Ok(matches!(node.kind, Kind::Member | Kind::OptionalMember))
}

fn branch<H, F>(
    pass: &mut Pass<'_, H, F>,
    test: Register,
    guard: Option<Target>,
) -> Result<(), Fault<Infallible>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    if let Some(target) = guard {
        pass.emit(Instruction::Branch {
            test,
            when: Condition::Nullish,
            target,
        })?;
    }
    Ok(())
}
