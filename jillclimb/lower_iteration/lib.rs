//! Synchronous for-in and for-of heads, bindings and cleanup.

#![forbid(unsafe_code)]
#![no_std]

use bytecode::{CodeHost, Condition, Constant, Declaration, Instruction, Register, Target};
use lower_core::{Cleanup, Pass, PatternMode, Slot, Task};
use lower_iterator::Protocol;
use policy::Fault;
use syntax::{Id, Kind, Node};

/// The loop head and body awaiting evaluation of the right-hand side.
#[derive(Clone, Copy, Debug)]
pub struct Head {
    target: Id,
    binding: Binding,
    rhs: Id,
    body: Id,
    of: bool,
}

impl Head {
    pub fn new<H, F>(pass: &mut Pass<'_, H, F>, node: Node) -> Result<Self, Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let first = node.first_child.ok_or(Fault::InvalidState)?;
        let lhs = pass.node(first)?;
        let rhs = lhs.next.ok_or(Fault::InvalidState)?;
        let body = pass.node(rhs)?.next.ok_or(Fault::InvalidState)?;
        let of = node.kind == Kind::ForOf;
        let (target, binding) = if matches!(lhs.kind, Kind::Var | Kind::Let | Kind::Const) {
            pass.take(first)?;
            let item = pass.take(lhs.first_child.ok_or(Fault::InvalidState)?)?;
            if item.kind != Kind::Binding || item.next.is_some() {
                return Err(Fault::InvalidState);
            }
            let id = item.first_child.ok_or(Fault::InvalidState)?;
            let target = pass.node(id)?;
            let binding = if let Some(init) = target.next {
                if of
                    || node.strict
                    || lhs.kind != Kind::Var
                    || target.kind != Kind::BindingIdentifier
                {
                    return Err(Fault::InvalidState);
                }
                Binding::Initializer(init)
            } else if lhs.kind == Kind::Let {
                Binding::Lexical(Declaration::Let)
            } else if lhs.kind == Kind::Const {
                Binding::Lexical(Declaration::Const)
            } else {
                Binding::Assign
            };
            (id, binding)
        } else if matches!(lhs.kind, Kind::Using | Kind::AwaitUsing) {
            // TODO(anp) dispose each iteration's resources before closing the iterator.
            return Err(Fault::Unsupported);
        } else {
            (first, Binding::Assign)
        };
        Ok(Self {
            target,
            binding,
            rhs,
            body,
            of,
        })
    }

    /// The lexical names have uninitialized, mutable temporary bindings
    /// while the right-hand expression is evaluated (ECMA-262 §14.7.5).
    pub fn rhs<H, F>(self, pass: &mut Pass<'_, H, F>, dst: Register) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let object = pass.after(dst)?;
        if matches!(self.binding, Binding::Lexical(_)) {
            pass.emit(Instruction::EnterScope)?;
            lower_pattern::declare(pass, self.target, Declaration::Let)?;
            pass.push(dst, Task::Emit(Instruction::LeaveScope))?;
        }
        pass.push(object, Task::Node(self.rhs))?;
        if let Binding::Initializer(init) = self.binding {
            let name = pass.name(pass.node(self.target)?)?;
            // Annex B.3.5 runs the sloppy var initializer before the RHS.
            pass.push(
                dst,
                Task::Emit(Instruction::StoreName {
                    name,
                    src: object,
                    strict: false,
                }),
            )?;
            pass.push(object, Task::Named(init, name))?;
        }
        Ok(())
    }

    /// Install the cleanup marker below the break and continue targets.
    pub fn enter<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
    ) -> Result<Tail, Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let regs = Registers::new(pass, dst)?;
        pass.load(regs.body, Constant::Undefined)?;
        let mut nullish = None;
        if self.of {
            Protocol::new(pass, regs.object, regs.callee)?.open()?;
        } else {
            nullish = Some(pass.emit(Instruction::Branch {
                test: regs.object,
                when: Condition::Nullish,
                target: pass.current(),
            })?);
            pass.emit(Instruction::ForInStart {
                dst: regs.object,
                object: regs.object,
            })?;
        }
        let jump = Instruction::Jump {
            target: pass.current(),
        };
        let entry = pass.emit(jump)?;
        let exit = pass.emit(jump)?;
        if let Some(nullish) = nullish {
            pass.patch(nullish, exit)?;
        }
        let cleanup = if self.of {
            Some(Cleanup {
                entry: pass.emit(jump)?,
                dispatch: None,
                path: regs.value,
            })
        } else {
            None
        };
        let repeat = pass.current();
        pass.patch(entry, repeat)?;
        let (done, handler) = if self.of {
            let mut protocol = Protocol::new(pass, regs.object, regs.callee)?;
            let done = protocol.advance(regs.value)?;
            protocol.value(regs.value)?;
            // An abrupt call to next, or a throwing done/value getter, does
            // not close the iterator. Binding and body evaluation do.
            let scopes = pass.scopes()?;
            let handler = pass.emit(Instruction::Handler {
                target: pass.current(),
                dst,
                scopes,
            })?;
            (done, Some(handler))
        } else {
            pass.emit(Instruction::ForInNext {
                dst: regs.value,
                enumerator: regs.object,
            })?;
            let done = pass.emit(Instruction::Branch {
                test: regs.value,
                when: Condition::Nullish,
                target: pass.current(),
            })?;
            (done, None)
        };
        pass.push(dst, Task::Iteration(cleanup))?;
        Ok(Tail {
            repeat,
            exit,
            done,
            handler,
        })
    }

    /// Bind each retrieved value in a fresh lexical scope or re-evaluate
    /// the assignment target before running the body.
    pub fn body<H, F>(self, pass: &mut Pass<'_, H, F>, dst: Register) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let regs = Registers::new(pass, dst)?;
        let mode = if let Binding::Lexical(kind) = self.binding {
            pass.emit(Instruction::EnterScope)?;
            lower_pattern::declare(pass, self.target, kind)?;
            pass.push(dst, Task::Emit(Instruction::LeaveScope))?;
            PatternMode::Initialize
        } else {
            PatternMode::Assign
        };
        pass.push(regs.body, Task::Node(self.body))?;
        pass.push(regs.value, Task::Pattern(self.target, mode))
    }
}

/// Boundaries of a loop whose body is being lowered.
#[derive(Clone, Copy, Debug)]
pub struct Tail {
    repeat: Target,
    exit: Target,
    done: Target,
    handler: Option<Target>,
}

impl Tail {
    pub const fn repeat(self) -> Target {
        self.repeat
    }
    pub const fn exit(self) -> Target {
        self.exit
    }

    pub fn finish<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let slot = pass.pop()?.ok_or(Fault::InvalidState)?;
        let Some((outer, Task::Iteration(cleanup))) = slot.extract() else {
            return Err(Fault::InvalidState);
        };
        if dst != outer {
            return Err(Fault::InvalidState);
        }
        let regs = Registers::new(pass, dst)?;
        pass.emit(Instruction::Jump {
            target: self.repeat,
        })?;
        if let Some(close) = cleanup {
            let handler = self.handler.ok_or(Fault::InvalidState)?;
            pass.patch(handler, pass.current())?;
            Protocol::new(pass, regs.object, regs.callee)?.close_on_throw(dst)?;

            // An unlabeled break closes and then finishes normally. Outward
            // transfers have a saved path and resume further cleanup instead.
            pass.patch(self.exit, pass.current())?;
            if close.dispatch.is_some() {
                pass.load(close.path, Constant::Null)?;
            }
            pass.patch(close.entry, pass.current())?;
            Protocol::new(pass, regs.object, regs.callee)?.close()?;
            if let Some(target) = close.dispatch {
                pass.emit(Instruction::Branch {
                    test: close.path,
                    when: Condition::NotNullish,
                    target,
                })?;
            }
        } else {
            pass.patch(self.exit, pass.current())?;
        }
        pass.patch(self.done, pass.current())?;
        pass.emit(Instruction::Move {
            dst,
            src: regs.body,
        })?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Binding {
    Assign,
    Initializer(Id),
    Lexical(Declaration),
}

struct Registers {
    object: Register,
    body: Register,
    value: Register,
    callee: Register,
}

impl Registers {
    fn new<H, F>(pass: &mut Pass<'_, H, F>, dst: Register) -> Result<Self, Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        // A body may clobber its completion register and all higher ones.
        // Keep the iterator and its cached next method below that register.
        let object = pass.after(dst)?;
        let next = pass.after(object)?;
        let body = pass.after(next)?;
        let value = pass.after(body)?;
        let callee = pass.after(value)?;
        Ok(Self {
            object,
            body,
            value,
            callee,
        })
    }
}
