//! For-in, for-of and for-await-of heads, bindings and cleanup.

#![no_std]

use core::convert::Infallible;

use jillclimb_lower_core::{
    Condition, Constant, Declaration, Emitter, Exhausted, Handler, Instruction, Jump, Pass,
    PatternMode, Register, ScopeEntry, Slot, Target, Task,
};
use jillclimb_lower_iterator::{ForOf, IteratorKind};
use jillclimb_lower_try::{Cleanup, Resources};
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
    pub fn new<W, F>(pass: &mut Pass<'_, W, F>, node: Node) -> Result<Self, Fault<Infallible>>
    where
        W: Emitter,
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
    pub fn rhs<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        dst: Register,
    ) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let object = pass.after(dst)?;
        if matches!(self.binding, Binding::Lexical(_)) {
            let exit = pass.enter_scope(ScopeEntry::Lexical)?;
            jillclimb_lower_pattern::declare(pass, self.target, Declaration::Let)?;
            pass.push(dst, Task::Leave(exit))?;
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
    pub fn enter<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        dst: Register,
    ) -> Result<Tail, Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let entry = pass.jump()?;
        let exit = pass.jump()?;
        let call = matches!(self.binding, Binding::Call);
        let (repeat, region) = if let Some(kind) = self.iterator {
            let close = pass.jump()?;
            pass.patch(entry, pass.current())?;
            let regs = ForOf::new(pass, dst, kind)?;
            let (repeat, done) = regs.enter(pass)?;
            // Only failures after retrieving a value enter this region.
            let scopes = pass.scopes()?;
            let handler = pass.handler(dst, scopes)?;
            let close = Cleanup::new(close, regs.value());
            let region = if call {
                Region::Call {
                    done: Some(done),
                    close,
                    handler,
                }
            } else {
                Region::Iterate {
                    kind,
                    done,
                    close,
                    handler,
                }
            };
            (repeat, Some(region))
        } else {
            let error = if call { Some(pass.jump()?) } else { None };
            pass.patch(entry, pass.current())?;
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
            let region = if let Some(error) = error {
                let scopes = pass.scopes()?;
                let handler = pass.handler(dst, scopes)?;
                Some(Region::Call {
                    done: None,
                    close: Cleanup::new(error, value),
                    handler,
                })
            } else {
                None
            };
            (repeat, region)
        };
        Ok(Tail {
            repeat,
            exit,
            region,
        })
    }

    /// Bind each retrieved value in a fresh lexical scope or re-evaluate
    /// the assignment target before running the body.
    pub fn body<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        dst: Register,
        tail: Tail,
    ) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task> + Slot<jillclimb_lower_try::Step>,
    {
        let (mut body, value) = if let Some(kind) = self.iterator {
            let regs = ForOf::new(pass, dst, kind)?;
            (regs.body(), regs.value())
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
            let exit = pass.enter_scope(ScopeEntry::Lexical)?;
            jillclimb_lower_pattern::declare(pass, self.target, binding)?;
            pass.push(dst, Task::Leave(exit))?;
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
        if let Some(Region::Call { close, handler, .. }) = tail.region {
            // §14.7.5.7 replaces every guest completion of the call with
            // ReferenceError before IteratorClose, even a generator return.
            pass.push(value, Task::Emit(Instruction::InvalidAssignmentTarget))?;
            pass.push(value, Task::Patch(close.entry().into()))?;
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

    /// Preserve the exit's value below the loop's temporaries and route
    /// it through this loop's cleanup. Plain enumeration has no cleanup.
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
        let Some(Region::Iterate { close, .. } | Region::Call { close, .. }) = &mut self.region
        else {
            return Ok(dst);
        };
        pass.emit(Instruction::Move {
            dst: outer,
            src: dst,
        })?;
        close.route(pass)?;
        Ok(outer)
    }

    pub fn finish<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        dst: Register,
    ) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        pass.emit(Instruction::Jump {
            target: self.repeat,
        })?;
        let Some(region) = self.region else {
            pass.end_cursor()?;
            return pass.patch(self.exit, pass.current());
        };
        let (kind, done, handler, close) = match region {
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
                close,
            } => (kind, done, handler, close),
        };
        let regs = ForOf::new(pass, dst, kind)?;
        pass.patch(handler, pass.current())?;
        regs.close_on_throw(pass)?;

        // An unlabeled break closes and then finishes normally. Outward
        // transfers have a saved path and resume further cleanup instead.
        pass.patch(self.exit, pass.current())?;
        if let Some((path, _)) = close.continuation() {
            pass.load(path, Constant::Null)?;
        }
        pass.patch(close.entry(), pass.current())?;
        regs.close(pass)?;
        if let Some((path, target)) = close.continuation() {
            pass.emit(Instruction::Branch {
                test: path,
                when: Condition::NotNullish,
                target,
            })?;
        }
        pass.patch(done, pass.current())?;
        pass.emit(Instruction::Move {
            dst,
            src: regs.body(),
        })?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Region {
    Iterate {
        kind: IteratorKind,
        done: Exhausted,
        close: Cleanup,
        handler: Handler,
    },
    Call {
        done: Option<Exhausted>,
        close: Cleanup,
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
