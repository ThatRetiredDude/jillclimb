//! Protected regions and shared cleanup paths for abrupt completions.
#![no_std]

use core::convert::Infallible;

use jillclimb_lower_core::{
    BinaryOp, Condition, Constant, Declaration, Emitter, Exit, Forward, Handler, Instruction, Jump,
    Pass, PatternMode, Register, Slot, Target, Task,
};
use jillclimb_lower_resource::Records;
use jillclimb_policy::Fault;
use jillclimb_syntax::{Id, Kind, Node};

pub use jillclimb_lower_resource::Resources;

#[derive(Clone, Copy)]
pub struct Step(Stage);

#[derive(Clone, Copy)]
enum Stage {
    Register {
        asynchronous: bool,
    },
    Catch {
        handler: Handler,
        clause: Id,
    },
    Finally {
        handler: Handler,
        body: Finalizer,
        exits: Option<Exits>,
    },
    Resume {
        dispatch: Option<Target>,
    },
}

#[derive(Clone, Copy)]
enum Finalizer {
    Block(Id),
    Dispose(Records),
}

/// The first abrupt exit provides a forward jump to the finalizer. Each
/// further exit links its continuation to the preceding one for dispatch.
#[derive(Clone, Copy)]
struct Exits {
    enter: Jump,
    dispatch: Target,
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
    let body = node.first_child.ok_or(Fault::InvalidState)?;
    let second = pass.node(body)?.next.ok_or(Fault::InvalidState)?;
    let next = pass.node(second)?;
    let (catch, finally) = if next.kind == Kind::Catch {
        (Some(second), next.next)
    } else {
        (None, Some(second))
    };
    let scopes = pass.scopes()?;
    // Scripts and eval observe UpdateEmpty even after a nonempty statement.
    // A function returns explicitly or through its own implicit epilogue.
    if !pass.in_function() {
        pass.load(dst, Constant::Undefined)?;
    }
    // The outer region includes catch parameter initialization and its body.
    if let Some(body) = finally {
        let handler = pass.handler(dst, scopes)?;
        pass.push(
            dst,
            Step(Stage::Finally {
                handler,
                body: Finalizer::Block(body),
                exits: None,
            }),
        )?;
    }
    if let Some(clause) = catch {
        let handler = pass.handler(dst, scopes)?;
        pass.push(dst, Step(Stage::Catch { handler, clause }))?;
    }
    pass.push(dst, Task::Node(body))
}

/// Enter the protected part of a scope after declaration instantiation.
/// Its finalizer runs before the enclosing environment is left.
pub fn resources<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    declarations: Resources,
) -> Result<Register, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    let records = Records::open(pass, dst, declarations)?;
    let scopes = pass.scopes()?;
    let handler = pass.handler(dst, scopes)?;
    pass.push(
        dst,
        Step(Stage::Finally {
            handler,
            body: Finalizer::Dispose(records),
            exits: None,
        }),
    )?;
    Ok(records.body())
}

/// Schedule method capture between initializer evaluation and binding.
pub fn register<W, F>(
    pass: &mut Pass<'_, W, F>,
    src: Register,
    asynchronous: bool,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    pass.push(src, Step(Stage::Register { asynchronous }))
}

/// Capture a value that is already available. An iteration binding
/// has no pending initializer and needs no extra compiler frame.
pub fn acquire<W, F>(
    pass: &mut Pass<'_, W, F>,
    src: Register,
    asynchronous: bool,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    for index in (0..pass.depth()).rev() {
        if let Some((outer, mut step)) = pass.frame::<Step>(index)?
            && let Stage::Finally {
                body: Finalizer::Dispose(ref mut records),
                ..
            } = step.0
        {
            records.acquire(pass, src, asynchronous)?;
            return pass.replace(index, outer, step);
        }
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
    match step.0 {
        Stage::Register { asynchronous } => acquire(pass, dst, asynchronous),
        Stage::Catch { handler, clause } => {
            let skip = pass.forward(Forward::Jump)?;
            pass.patch(handler, pass.current())?;
            pass.push(dst, Task::Patch(skip))?;
            let first = pass.take(clause)?.first_child.ok_or(Fault::InvalidState)?;
            let binding = pass.node(first)?;
            if binding.kind == Kind::Block {
                if !pass.in_function() {
                    pass.load(dst, Constant::Undefined)?;
                }
                return pass.push(dst, Task::Node(first));
            }
            let body = binding.next.ok_or(Fault::InvalidState)?;
            pass.emit(Instruction::EnterCatchScope)?;
            jillclimb_lower_pattern::declare(pass, first, Declaration::Let)?;
            pass.push(dst, Task::Emit(Instruction::LeaveScope))?;
            pass.push(dst, Task::Node(body))?;
            if !pass.in_function() {
                let constant = pass.constant(Constant::Undefined)?;
                pass.push(dst, Task::Emit(Instruction::LoadConstant { dst, constant }))?;
            }
            pass.push(dst, Task::Pattern(first, PatternMode::Initialize))
        }
        Stage::Finally {
            handler,
            body,
            exits,
        } => {
            // Preserve the pending value in dst and its kind in tag. Null is
            // normal, true is throw, and numbers select abrupt continuations.
            let tag = pass.after(dst)?;
            if let Finalizer::Dispose(records) = body {
                pass.emit(Instruction::Move {
                    dst,
                    src: records.body(),
                })?;
            }
            pass.load(tag, Constant::Null)?;
            let normal = pass.forward(Forward::Jump)?;
            pass.patch(handler, pass.current())?;
            pass.load(tag, Constant::Boolean(true))?;
            pass.patch(normal, pass.current())?;
            if let Some(exits) = exits {
                pass.patch(exits.enter, pass.current())?;
            }
            let dispatch = exits.map(|exits| exits.dispatch);
            pass.push(dst, Step(Stage::Resume { dispatch }))?;
            match body {
                Finalizer::Block(body) => {
                    let inner = pass.after(tag)?;
                    pass.load(inner, Constant::Undefined)?;
                    pass.push(inner, Task::Node(body))
                }
                Finalizer::Dispose(records) => records.dispose(pass, dst),
            }
        }
        Stage::Resume { dispatch } => {
            // A normal finalizer discards its own statement completion.
            let tag = pass.after(dst)?;
            let done = pass.forward(Forward::Branch {
                test: tag,
                when: Condition::Nullish,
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
pub fn unwind<W, F>(
    pass: &mut Pass<'_, W, F>,
    mut dst: Register,
    exit: Exit,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step> + Slot<jillclimb_lower_pattern::Step>,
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
        if let Some((outer, task)) = pass.frame::<Task>(index)? {
            if matches!(task, Task::Emit(Instruction::LeaveScope)) {
                pass.emit(Instruction::LeaveScope)?;
            } else if let Task::Iteration(mut cleanup) = task {
                // Preserve the exit's value below the loop's temporaries.
                pass.emit(Instruction::Move {
                    dst: outer,
                    src: dst,
                })?;
                dst = outer;
                let exits = route(pass, cleanup.path, Some(cleanup.entry), cleanup.dispatch)?;
                cleanup.dispatch = Some(exits.dispatch);
                pass.replace(index, dst, Task::Iteration(cleanup))?;
            }
            continue;
        }
        if matches!(exit, Exit::Return)
            && let Some((_, pattern)) = pass.frame::<jillclimb_lower_pattern::Step>(index)?
        {
            pattern.close_on_return(pass, dst)?;
            continue;
        }
        let Some((outer, step)) = pass.frame::<Step>(index)? else {
            continue;
        };
        match step.0 {
            Stage::Catch { .. } | Stage::Register { .. } => {}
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
                // A generator may return from an expression whose result
                // register is above the statement completion register.
                if outer != dst {
                    pass.emit(Instruction::Move {
                        dst: outer,
                        src: dst,
                    })?;
                    dst = outer;
                }
                let tag = pass.after(dst)?;
                let exits = Some(route(
                    pass,
                    tag,
                    exits.map(|e| e.enter),
                    exits.map(|e| e.dispatch),
                )?);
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

fn route<W, F>(
    pass: &mut Pass<'_, W, F>,
    tag: Register,
    entry: Option<Jump>,
    previous: Option<Target>,
) -> Result<Exits, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    // Each instruction ordinal is distinct and exactly representable.
    let path = Constant::Number(f64::from(pass.current().0));
    pass.load(tag, path)?;
    let enter = if let Some(entry) = entry {
        pass.emit(Instruction::Jump {
            target: entry.target(),
        })?;
        entry
    } else {
        pass.jump()?
    };
    let dispatch = pass.current();
    if let Some(target) = previous {
        jump_unless(pass, tag, path, target)?;
    }
    Ok(Exits { enter, dispatch })
}

fn jump_unless<W, F>(
    pass: &mut Pass<'_, W, F>,
    tag: Register,
    path: Constant,
    target: Target,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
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
