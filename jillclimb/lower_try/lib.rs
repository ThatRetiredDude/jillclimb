//! Protected regions and abrupt completions in ECMA-262 try statements.
#![forbid(unsafe_code)]
#![no_std]

use bytecode::{
    BinaryOp, CodeHost, Condition, Constant, Declaration, Instruction, Register, Target,
};
use lower_core::{Exit, Pass, Slot, Task};
use policy::Fault;
use syntax::{Id, Kind, Node};

const UNRESOLVED: Target = Target(u32::MAX);

#[derive(Clone, Copy)]
pub struct Step(Stage);

#[derive(Clone, Copy)]
enum Stage {
    Catch {
        handler: Target,
        clause: Id,
    },
    Finally {
        handler: Target,
        body: Id,
        exits: Option<Exits>,
    },
    Resume {
        dispatch: Option<Target>,
    },
}

/// The first abrupt exit provides a forward jump to the finalizer. Each
/// further exit links its continuation to the preceding one for dispatch.
#[derive(Clone, Copy)]
struct Exits {
    enter: Target,
    dispatch: Target,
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
    let body = node.first_child.ok_or(Fault::InvalidState)?;
    let second = pass.node(body)?.next.ok_or(Fault::InvalidState)?;
    let next = pass.node(second)?;
    let (catch, finally) = if next.kind == Kind::Catch {
        (Some(second), next.next)
    } else {
        (None, Some(second))
    };
    let mut scopes = 0u32;
    for index in 0..pass.depth() {
        if matches!(
            pass.frame::<Task>(index)?,
            Some((_, Task::Emit(Instruction::LeaveScope)))
        ) {
            scopes = scopes.checked_add(1).ok_or(Fault::Overflow)?;
        }
    }
    // UpdateEmpty uses undefined, even if a preceding statement had a value.
    pass.load(dst, Constant::Undefined)?;
    let protect = Instruction::Handler {
        target: UNRESOLVED,
        dst,
        scopes,
    };
    // The outer region includes catch parameter initialization and its body.
    if let Some(body) = finally {
        let handler = pass.emit(protect)?;
        pass.push(
            dst,
            Step(Stage::Finally {
                handler,
                body,
                exits: None,
            }),
        )?;
    }
    if let Some(clause) = catch {
        let handler = pass.emit(protect)?;
        pass.push(dst, Step(Stage::Catch { handler, clause }))?;
    }
    pass.push(dst, Task::Node(body))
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
        Stage::Catch { handler, clause } => {
            let skip = pass.emit(Instruction::Jump { target: UNRESOLVED })?;
            pass.patch(handler, pass.current())?;
            pass.push(dst, Task::Patch(skip))?;
            let first = pass.take(clause)?.first_child.ok_or(Fault::InvalidState)?;
            let body = if pass.node(first)?.kind == Kind::Block {
                first
            } else {
                let binding = pass.take(first)?;
                if binding.kind != Kind::BindingIdentifier {
                    // TODO(anp) share destructuring initialization with lexical declarations.
                    return Err(Fault::Unsupported);
                }
                let name = pass.name(binding)?;
                pass.emit(Instruction::EnterScope)?;
                pass.emit(Instruction::Declare {
                    name,
                    kind: Declaration::Let,
                })?;
                pass.emit(Instruction::Initialize { name, src: dst })?;
                pass.push(dst, Task::Emit(Instruction::LeaveScope))?;
                binding.next.ok_or(Fault::InvalidState)?
            };
            pass.load(dst, Constant::Undefined)?;
            pass.push(dst, Task::Node(body))
        }
        Stage::Finally {
            handler,
            body,
            exits,
        } => {
            // Preserve the pending value in dst and its kind in tag. Null is
            // normal, true is throw, and numbers select abrupt continuations.
            let tag = pass.after(dst)?;
            pass.load(tag, Constant::Null)?;
            let normal = pass.emit(Instruction::Jump { target: UNRESOLVED })?;
            pass.patch(handler, pass.current())?;
            pass.load(tag, Constant::Boolean(true))?;
            pass.patch(normal, pass.current())?;
            if let Some(exits) = exits {
                pass.patch(exits.enter, pass.current())?;
            }
            let inner = pass.after(tag)?;
            pass.load(inner, Constant::Undefined)?;
            let dispatch = exits.map(|exits| exits.dispatch);
            pass.push(dst, Step(Stage::Resume { dispatch }))?;
            pass.push(inner, Task::Node(body))
        }
        Stage::Resume { dispatch } => {
            // A normal finalizer discards its own statement completion.
            let tag = pass.after(dst)?;
            let done = pass.emit(Instruction::Branch {
                test: tag,
                when: Condition::Nullish,
                target: UNRESOLVED,
            })?;
            if let Some(target) = dispatch {
                jump_unless(pass, tag, Constant::Boolean(true), target)?;
            }
            pass.emit(Instruction::Throw { src: dst })?;
            pass.patch(done, pass.current())
        }
    }
}

/// Compile a return, break or continue from the innermost statement out.
/// Guest throws instead follow the enclosing regions at execution time.
pub fn unwind<H, F>(
    pass: &mut Pass<'_, H, F>,
    mut dst: Register,
    exit: Exit,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    let start = match exit {
        Exit::Return => 0,
        Exit::Jump { destination, .. } => {
            if destination >= pass.depth() {
                return Err(Fault::InvalidState);
            }
            destination.checked_add(1).ok_or(Fault::Overflow)?
        }
    };
    for index in (start..pass.depth()).rev() {
        if matches!(
            pass.frame::<Task>(index)?,
            Some((_, Task::Emit(Instruction::LeaveScope)))
        ) {
            pass.emit(Instruction::LeaveScope)?;
            continue;
        }
        let Some((outer, step)) = pass.frame::<Step>(index)? else {
            continue;
        };
        match step.0 {
            Stage::Catch { .. } => {}
            Stage::Resume { .. } => {
                // An abrupt exit from the finalizer overrides the pending value.
                pass.emit(Instruction::Move {
                    dst: outer,
                    src: dst,
                })?;
                dst = outer;
            }
            Stage::Finally {
                handler,
                body,
                exits,
            } => {
                if outer != dst {
                    return Err(Fault::InvalidState);
                }
                let tag = pass.after(dst)?;
                // Each instruction ordinal is distinct and exactly representable.
                let path = Constant::Number(f64::from(pass.current().0));
                pass.load(tag, path)?;
                let enter = if let Some(previous) = exits {
                    pass.emit(Instruction::Jump {
                        target: previous.enter,
                    })?;
                    previous.enter
                } else {
                    pass.emit(Instruction::Jump { target: UNRESOLVED })?
                };
                let dispatch = pass.current();
                if let Some(previous) = exits {
                    jump_unless(pass, tag, path, previous.dispatch)?;
                }
                let exits = Some(Exits { enter, dispatch });
                pass.replace(
                    index,
                    dst,
                    Step(Stage::Finally {
                        handler,
                        body,
                        exits,
                    }),
                )?;
            }
        }
    }
    pass.emit(match exit {
        Exit::Return => Instruction::Return { src: dst },
        Exit::Jump { target, .. } => Instruction::Jump { target },
    })?;
    Ok(())
}

fn jump_unless<H, F>(
    pass: &mut Pass<'_, H, F>,
    tag: Register,
    path: Constant,
    target: Target,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    let test = pass.after(tag)?;
    pass.load(test, path)?;
    pass.emit(Instruction::Binary {
        op: BinaryOp::StrictEqual,
        dst: test,
        left: tag,
        right: test,
    })?;
    pass.emit(Instruction::Branch {
        test,
        when: Condition::Falsy,
        target,
    })?;
    Ok(())
}
