//! Protected regions and shared cleanup paths for abrupt completions.
#![no_std]

use core::convert::Infallible;

use jillclimb_lower_core::{
    BinaryOp, Condition, Constant, Declaration, Emitter, Forward, Handler, Instruction, Jump, Pass,
    PatternMode, Register, ScopeEntry, Slot, Target, Task,
};
use jillclimb_lower_resource::Records;
use jillclimb_policy::Fault;
use jillclimb_syntax::{Id, Kind, Node};

pub use jillclimb_lower_resource::Resources;

#[derive(Clone, Copy)]
pub struct Step(Stage);

impl Step {
    /// Preserve an outward transfer across one enclosing finalizer.
    pub fn unwind<W, F>(
        &mut self,
        pass: &mut Pass<'_, W, F>,
        outer: Register,
        dst: Register,
    ) -> Result<Register, Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        match &mut self.0 {
            Stage::Catch { .. } | Stage::Register { .. } => Ok(dst),
            Stage::Resume { .. } => {
                // An abrupt exit from the finalizer overrides the pending value.
                pass.emit(Instruction::Move {
                    dst: outer,
                    src: dst,
                })?;
                Ok(outer)
            }
            Stage::Finally { exits, .. } => {
                // A generator may return from a higher expression register.
                if outer != dst {
                    pass.emit(Instruction::Move {
                        dst: outer,
                        src: dst,
                    })?;
                }
                let tag = pass.after(outer)?;
                *exits = Some(route(pass, tag, exits.map(Entry::Linked))?);
                Ok(outer)
            }
        }
    }
}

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
#[derive(Clone, Copy, Debug)]
struct Exits {
    enter: Jump,
    dispatch: Target,
}

/// An iteration has an entry even before its first outward transfer.
#[derive(Clone, Copy, Debug)]
pub struct Cleanup {
    entry: Entry,
    path: Register,
}

impl Cleanup {
    pub const fn new(entry: Jump, path: Register) -> Self {
        Self {
            entry: Entry::Reserved(entry),
            path,
        }
    }

    pub const fn entry(self) -> Jump {
        self.entry.jump()
    }

    pub const fn continuation(self) -> Option<(Register, Target)> {
        match self.entry {
            Entry::Reserved(_) => None,
            Entry::Linked(exits) => Some((self.path, exits.dispatch)),
        }
    }

    pub fn route<W, F>(&mut self, pass: &mut Pass<'_, W, F>) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        self.entry = Entry::Linked(route(pass, self.path, Some(self.entry))?);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Entry {
    Reserved(Jump),
    Linked(Exits),
}

impl Entry {
    const fn jump(self) -> Jump {
        match self {
            Self::Reserved(jump) => jump,
            Self::Linked(exits) => exits.enter,
        }
    }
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
        let acquired = pass.edit(index, |pass, mut frame| {
            if let Some((
                _,
                Step(Stage::Finally {
                    body: Finalizer::Dispose(records),
                    ..
                }),
            )) = frame.step::<Step>()
            {
                records.acquire(pass, src, asynchronous)?;
                return Ok(true);
            }
            Ok(false)
        })?;
        if acquired {
            return Ok(());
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
            let exit = pass.enter_scope(ScopeEntry::Catch)?;
            jillclimb_lower_pattern::declare(pass, first, Declaration::Let)?;
            pass.push(dst, Task::Leave(exit))?;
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

fn route<W, F>(
    pass: &mut Pass<'_, W, F>,
    tag: Register,
    entry: Option<Entry>,
) -> Result<Exits, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    // Each instruction ordinal is distinct and exactly representable.
    let path = Constant::Number(f64::from(pass.current().0));
    pass.load(tag, path)?;
    let enter = match entry {
        Some(entry) => {
            let enter = entry.jump();
            pass.emit(Instruction::Jump {
                target: enter.target(),
            })?;
            enter
        }
        None => pass.jump()?,
    };
    let dispatch = pass.current();
    if let Some(Entry::Linked(previous)) = entry {
        jump_unless(pass, tag, path, previous.dispatch)?;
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
