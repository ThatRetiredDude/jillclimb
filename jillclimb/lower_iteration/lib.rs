//! For-in, for-of and for-await-of heads, bindings and cleanup.

#![forbid(unsafe_code)]
#![no_std]

use bytecode::{CodeHost, Condition, Constant, Declaration, Instruction, Register, Target};
use lower_core::{Cleanup, Pass, PatternMode, Slot, Task};
use lower_iterator::{IteratorKind, Protocol};
use lower_try::Resources;
use policy::Fault;
use syntax::{Id, Kind, Node};

/// The loop head and body awaiting evaluation of the right-hand side.
#[derive(Clone, Copy, Debug)]
pub struct Head {
    target: Id,
    binding: Binding,
    rhs: Id,
    body: Id,
    iterator: Option<IteratorKind>,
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
        let iterator = if node.kind == Kind::ForOf {
            Some(IteratorKind::Sync)
        } else if node.kind == Kind::ForAwaitOf {
            Some(IteratorKind::Async)
        } else {
            None
        };
        let (target, binding) = if matches!(
            lhs.kind,
            Kind::Var | Kind::Let | Kind::Const | Kind::Using | Kind::AwaitUsing
        ) {
            pass.take(first)?;
            let item = pass.take(lhs.first_child.ok_or(Fault::InvalidState)?)?;
            if item.kind != Kind::Binding || item.next.is_some() {
                return Err(Fault::InvalidState);
            }
            let id = item.first_child.ok_or(Fault::InvalidState)?;
            let target = pass.node(id)?;
            let binding = if let Some(init) = target.next {
                if iterator.is_some()
                    || node.strict
                    || lhs.kind != Kind::Var
                    || target.kind != Kind::BindingIdentifier
                {
                    return Err(Fault::InvalidState);
                }
                Binding::Initializer(init)
            } else if lhs.kind == Kind::Var {
                Binding::Assign
            } else {
                if matches!(lhs.kind, Kind::Using | Kind::AwaitUsing)
                    && (iterator.is_none() || target.kind != Kind::BindingIdentifier)
                {
                    return Err(Fault::InvalidState);
                }
                Binding::Lexical(first)
            };
            (id, binding)
        } else {
            (first, Binding::Assign)
        };
        Ok(Self {
            target,
            binding,
            rhs,
            body,
            iterator,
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

    /// Set up the private enumerator or the guest iterator and its cleanup.
    pub fn enter<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
    ) -> Result<Tail, Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let jump = Instruction::Jump {
            target: pass.current(),
        };
        let entry = pass.emit(jump)?;
        let exit = pass.emit(jump)?;
        let Some(kind) = self.iterator else {
            pass.patch(entry, pass.current())?;
            let value = pass.after(dst)?;
            let cursor = pass.begin_cursor()?;
            pass.load(dst, Constant::Undefined)?;
            // Skip nullish inputs. Otherwise reuse the input register for
            // each key, keeping the enumerator outside guest registers.
            let done = Instruction::Branch {
                test: value,
                when: Condition::Nullish,
                target: exit,
            };
            pass.emit(done)?;
            pass.emit(Instruction::ForInStart {
                dst: cursor,
                object: value,
            })?;
            let repeat = pass.current();
            pass.emit(Instruction::ForInNext {
                dst: value,
                enumerator: cursor,
            })?;
            pass.emit(done)?;
            return Ok(Tail {
                repeat,
                exit,
                region: None,
            });
        };
        let regs = Registers::new(pass, dst)?;
        let cleanup = Cleanup {
            entry: pass.emit(jump)?,
            dispatch: None,
            path: regs.value,
        };
        pass.patch(entry, pass.current())?;
        pass.load(regs.body, Constant::Undefined)?;
        Protocol::new(pass, regs.object, regs.callee)?
            .with_kind(kind)
            .open()?;
        let repeat = pass.current();
        let mut protocol = Protocol::new(pass, regs.object, regs.callee)?.with_kind(kind);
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
        pass.push(dst, Task::Iteration(cleanup))?;
        Ok(Tail {
            repeat,
            exit,
            region: Some(Region {
                done,
                handler,
                kind,
            }),
        })
    }

    /// Bind each retrieved value in a fresh lexical scope or re-evaluate
    /// the assignment target before running the body.
    pub fn body<H, F>(self, pass: &mut Pass<'_, H, F>, dst: Register) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task> + Slot<lower_try::Step>,
    {
        let (mut body, value) = if self.iterator.is_some() {
            let regs = Registers::new(pass, dst)?;
            (regs.body, regs.value)
        } else {
            (dst, pass.after(dst)?)
        };
        let mut dispose = None;
        let mode = if let Binding::Lexical(id) = self.binding {
            let kind = pass.node(id)?.kind;
            let binding = if kind == Kind::Let {
                Declaration::Let
            } else {
                Declaration::Const
            };
            pass.emit(Instruction::EnterScope)?;
            lower_pattern::declare(pass, self.target, binding)?;
            pass.push(dst, Task::Emit(Instruction::LeaveScope))?;
            if matches!(kind, Kind::Using | Kind::AwaitUsing) {
                // Dispose even on a local continue, before leaving the
                // iteration scope or calling the iterator's return method.
                body = lower_try::resources(pass, body, Resources::LoopHead(id))?;
                dispose = Some(kind == Kind::AwaitUsing);
            }
            PatternMode::Initialize
        } else {
            PatternMode::Assign
        };
        pass.push(body, Task::Node(self.body))?;
        pass.push(value, Task::Pattern(self.target, mode))?;
        if let Some(asynchronous) = dispose {
            lower_try::register(pass, value, asynchronous)?;
        }
        Ok(())
    }
}

/// Boundaries of a loop whose body is being lowered.
#[derive(Clone, Copy, Debug)]
pub struct Tail {
    repeat: Target,
    exit: Target,
    region: Option<Region>,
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
        pass.emit(Instruction::Jump {
            target: self.repeat,
        })?;
        let Some(region) = self.region else {
            pass.end_cursor()?;
            return pass.patch(self.exit, pass.current());
        };
        let slot = pass.pop()?.ok_or(Fault::InvalidState)?;
        let Some((outer, Task::Iteration(close))) = slot.extract() else {
            return Err(Fault::InvalidState);
        };
        if dst != outer {
            return Err(Fault::InvalidState);
        }
        let regs = Registers::new(pass, dst)?;
        pass.patch(region.handler, pass.current())?;
        Protocol::new(pass, regs.object, regs.callee)?
            .with_kind(region.kind)
            .close_on_throw(dst)?;

        // An unlabeled break closes and then finishes normally. Outward
        // transfers have a saved path and resume further cleanup instead.
        pass.patch(self.exit, pass.current())?;
        if close.dispatch.is_some() {
            pass.load(close.path, Constant::Null)?;
        }
        pass.patch(close.entry, pass.current())?;
        Protocol::new(pass, regs.object, regs.callee)?
            .with_kind(region.kind)
            .close()?;
        if let Some(target) = close.dispatch {
            pass.emit(Instruction::Branch {
                test: close.path,
                when: Condition::NotNullish,
                target,
            })?;
        }
        pass.patch(region.done, pass.current())?;
        pass.emit(Instruction::Move {
            dst,
            src: regs.body,
        })?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
struct Region {
    kind: IteratorKind,
    done: Target,
    handler: Target,
}

#[derive(Clone, Copy, Debug)]
enum Binding {
    Assign,
    Initializer(Id),
    Lexical(Id),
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
