//! For-in, for-of and for-await-of heads, bindings and cleanup.

#![no_std]

use core::convert::Infallible;

use jillclimb_bytecode::{
    CodeHost, Condition, Constant, Declaration, Instruction, Register, Target,
};
use jillclimb_lower_core::{Cleanup, Handler, Jump, Pass, PatternMode, Pending, Slot, Task};
use jillclimb_lower_iterator::{IteratorKind, Protocol};
use jillclimb_lower_try::Resources;
use jillclimb_policy::Fault;
use jillclimb_syntax::{Id, Kind, Node};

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
    pub fn new<H, F>(pass: &mut Pass<'_, H, F>, node: Node) -> Result<Self, Fault<Infallible>>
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
            let id = pass.ungroup(first)?;
            let binding = if pass.node(id)?.kind == Kind::Call {
                Binding::Call
            } else {
                Binding::Assign
            };
            (id, binding)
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
    pub fn rhs<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
    ) -> Result<(), Fault<Infallible>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let object = pass.after(dst)?;
        if matches!(self.binding, Binding::Lexical(_)) {
            pass.emit(Instruction::EnterScope)?;
            jillclimb_lower_pattern::declare(pass, self.target, Declaration::Let)?;
            pass.push(dst, Task::Emit(Instruction::LeaveScope))?;
        }
        pass.push(object, Task::Node(self.rhs))?;
        if let Binding::Initializer(init) = self.binding {
            let name = pass.name(pass.node(self.target)?)?;
            // Annex B.3.5 runs the sloppy var initializer before the RHS.
            let reference = pass.resolve(name)?;
            pass.push(
                dst,
                Task::Emit(Instruction::PutResolved {
                    reference,
                    value: object,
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
    ) -> Result<Tail, Fault<Infallible>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let entry = pass.jump()?;
        let exit = pass.jump()?;
        let call = matches!(self.binding, Binding::Call);
        let protected = if call || self.iterator.is_some() {
            Some(pass.jump()?)
        } else {
            None
        };
        pass.patch(entry, pass.current())?;
        let (repeat, path, iterator) = if let Some(kind) = self.iterator {
            let regs = Registers::new(pass, dst)?;
            pass.load(regs.body, Constant::Undefined)?;
            Protocol::new(pass, regs.object, regs.callee)?
                .with_kind(kind)
                .open()?;
            let repeat = pass.current();
            let mut protocol = Protocol::new(pass, regs.object, regs.callee)?.with_kind(kind);
            let done = protocol.advance(regs.value)?;
            protocol.value(regs.value)?;
            (repeat, regs.value, Some((kind, done)))
        } else {
            let value = pass.after(dst)?;
            let cursor = pass.begin_cursor()?;
            pass.load(dst, Constant::Undefined)?;
            // Skip nullish inputs. Otherwise reuse the input register for
            // each key, keeping the enumerator outside guest registers.
            let done = Instruction::Branch {
                test: value,
                when: Condition::Nullish,
                target: exit.target(),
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
            (repeat, value, None)
        };
        let Some(entry) = protected else {
            return Ok(Tail {
                repeat,
                exit,
                region: None,
            });
        };
        // A throwing next, done or value precedes any treatment of the
        // target. Only failures after retrieving a value enter this region.
        let scopes = pass.scopes()?;
        let handler = pass.handler(dst, scopes)?;
        pass.push(
            dst,
            Task::Iteration(Cleanup {
                entry,
                dispatch: None,
                path,
            }),
        )?;
        let region = if call {
            Region::Call {
                error: entry,
                handler,
                done: iterator.map(|(_, done)| done),
            }
        } else {
            let (kind, done) = iterator.ok_or(Fault::InvalidState)?;
            Region::Iterate {
                kind,
                done,
                handler,
            }
        };
        Ok(Tail {
            repeat,
            exit,
            region: Some(region),
        })
    }

    /// Bind each retrieved value in a fresh lexical scope or re-evaluate
    /// the assignment target before running the body.
    pub fn body<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
        tail: Tail,
    ) -> Result<(), Fault<Infallible>>
    where
        H: CodeHost,
        F: Slot<Task> + Slot<jillclimb_lower_try::Step>,
    {
        let (mut body, value) = if self.iterator.is_some() {
            let regs = Registers::new(pass, dst)?;
            (regs.body, regs.value)
        } else {
            (dst, pass.after(dst)?)
        };
        let mode = if let Binding::Lexical(id) = self.binding {
            let kind = pass.node(id)?.kind;
            let binding = if kind == Kind::Let {
                Declaration::Let
            } else {
                Declaration::Const
            };
            pass.emit(Instruction::EnterScope)?;
            jillclimb_lower_pattern::declare(pass, self.target, binding)?;
            pass.push(dst, Task::Emit(Instruction::LeaveScope))?;
            if matches!(kind, Kind::Using | Kind::AwaitUsing) {
                // Dispose even on a local continue, before leaving the
                // iteration scope or calling the iterator's return method.
                body = jillclimb_lower_try::resources(pass, body, Resources::LoopHead(id))?;
                jillclimb_lower_try::acquire(pass, value, kind == Kind::AwaitUsing)?;
            }
            PatternMode::Initialize
        } else {
            PatternMode::Assign
        };
        pass.push(body, Task::Node(self.body))?;
        if let Some(Region::Call { error, handler, .. }) = tail.region {
            // §14.7.5.7 replaces every guest completion of the call with
            // ReferenceError before IteratorClose, even a generator return.
            pass.push(value, Task::Emit(Instruction::InvalidAssignmentTarget))?;
            pass.push(value, Task::Patch(error.into()))?;
            pass.push(value, Task::Patch(handler.into()))?;
            return pass.push(value, Task::Node(self.target));
        }
        pass.push(value, Task::Pattern(self.target, mode))
    }
}

/// Boundaries of a loop whose body is being lowered.
#[derive(Clone, Copy, Debug)]
pub struct Tail {
    repeat: Target,
    exit: Jump,
    region: Option<Region>,
}

impl Tail {
    pub const fn repeat(self) -> Target {
        self.repeat
    }
    pub const fn exit(self) -> Jump {
        self.exit
    }

    pub fn finish<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
    ) -> Result<(), Fault<Infallible>>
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
        let (kind, done, handler) = match region {
            Region::Call { done, .. } => {
                if let Some(done) = done {
                    pass.patch(done, pass.current())?;
                    pass.load(dst, Constant::Undefined)?;
                } else {
                    pass.end_cursor()?;
                }
                return pass.patch(self.exit, pass.current());
            }
            Region::Iterate {
                kind,
                done,
                handler,
            } => (kind, done, handler),
        };
        let regs = Registers::new(pass, dst)?;
        pass.patch(handler, pass.current())?;
        Protocol::new(pass, regs.object, regs.callee)?
            .with_kind(kind)
            .close_on_throw(dst)?;

        // An unlabeled break closes and then finishes normally. Outward
        // transfers have a saved path and resume further cleanup instead.
        pass.patch(self.exit, pass.current())?;
        if close.dispatch.is_some() {
            pass.load(close.path, Constant::Null)?;
        }
        pass.patch(close.entry, pass.current())?;
        Protocol::new(pass, regs.object, regs.callee)?
            .with_kind(kind)
            .close()?;
        if let Some(target) = close.dispatch {
            pass.emit(Instruction::Branch {
                test: close.path,
                when: Condition::NotNullish,
                target,
            })?;
        }
        pass.patch(done, pass.current())?;
        pass.emit(Instruction::Move {
            dst,
            src: regs.body,
        })?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Region {
    Iterate {
        kind: IteratorKind,
        done: Pending,
        handler: Handler,
    },
    Call {
        done: Option<Pending>,
        error: Jump,
        handler: Handler,
    },
}

#[derive(Clone, Copy, Debug)]
enum Binding {
    Assign,
    Call,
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
    fn new<H, F>(pass: &mut Pass<'_, H, F>, dst: Register) -> Result<Self, Fault<Infallible>>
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
