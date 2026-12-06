//! Resource records live in guest registers until lexical scope exit.
#![forbid(unsafe_code)]
#![no_std]

use bytecode::{BinaryOp, CodeHost, Condition, Constant, Instruction, Register};
use lower_core::{Pass, Slot, Task};
use policy::Fault;
use syntax::{Id, Kind};

/// A block can have several declarations. A loop head has exactly one
/// declaration, followed by children which belong to the loop itself.
#[derive(Clone, Copy)]
pub enum Resources {
    Statements(Id),
    LoopHead(Id),
}

/// Adjacent method and receiver registers form a zero-argument call
/// window. The statement body can use any register above the records.
#[derive(Clone, Copy)]
pub struct Records {
    next: Register,
    body: Register,
}

impl Records {
    pub fn open<H, F>(
        pass: &mut Pass<'_, H, F>,
        dst: Register,
        declarations: Resources,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let tag = pass.after(dst)?;
        let next = pass.after(tag)?;
        let mut body = next;
        let (Resources::Statements(first) | Resources::LoopHead(first)) = declarations;
        let mut item = Some(first);
        while let Some(id) = item {
            pass.charge(1)?;
            let statement = pass.node(id)?;
            if statement.kind == Kind::AwaitUsing {
                // TODO(anp) track deferred awaits and asynchronous disposal.
                return Err(Fault::Unsupported);
            }
            if statement.kind == Kind::Using {
                let mut binding = statement.first_child;
                while let Some(id) = binding {
                    pass.charge(1)?;
                    // Reset the method on every entry. A later declaration
                    // might never be reached, or its initializer might throw.
                    pass.load(body, Constant::Undefined)?;
                    let value = pass.after(body)?;
                    body = pass.after(value)?;
                    binding = pass.node(id)?.next;
                }
            }
            if matches!(declarations, Resources::LoopHead(_)) {
                break;
            }
            item = statement.next;
        }
        if next == body {
            return Err(Fault::InvalidState);
        }
        pass.emit(Instruction::Move {
            dst: body,
            src: dst,
        })?;
        Ok(Self { next, body })
    }

    pub const fn body(self) -> Register {
        self.body
    }

    /// Capture the method once, while the binding is still uninitialized.
    /// A failed lookup or callable check leaves this record inactive.
    pub fn acquire<H, F>(
        &mut self,
        pass: &mut Pass<'_, H, F>,
        src: Register,
        asynchronous: bool,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        if asynchronous || self.next.0 >= self.body.0 {
            return Err(Fault::InvalidState);
        }
        let method = self.next;
        let value = pass.after(method)?;
        self.next = pass.after(value)?;
        let skip = pass.emit(Instruction::Branch {
            test: src,
            when: Condition::Nullish,
            target: pass.current(),
        })?;
        pass.emit(Instruction::RequireObject { src })?;
        let temp = pass.after(Register(self.body.0.max(src.0)))?;
        pass.emit(Instruction::DisposeKey {
            dst: temp,
            asynchronous,
        })?;
        pass.emit(Instruction::GetProperty {
            dst: temp,
            object: src,
            key: temp,
        })?;
        pass.emit(Instruction::RequireCallable { src: temp })?;
        pass.emit(Instruction::Move { dst: value, src })?;
        pass.emit(Instruction::Move {
            dst: method,
            src: temp,
        })?;
        pass.patch(skip, pass.current())
    }

    /// Dispose in reverse order, accumulating errors even after a
    /// disposer throws. Only a pending throw needs a `SuppressedError`.
    pub fn dispose<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        if self.next != self.body {
            return Err(Fault::InvalidState);
        }
        let tag = pass.after(dst)?;
        let first = pass.after(tag)?;
        let scopes = pass.scopes()?;
        let error = self.body;
        let test = pass.after(error)?;
        let mut callee = self.body;
        while callee != first {
            pass.charge(1)?;
            callee.0 = callee.0.checked_sub(2).ok_or(Fault::InvalidState)?;
            let absent = pass.emit(Instruction::Branch {
                test: callee,
                when: Condition::Nullish,
                target: pass.current(),
            })?;
            let handler = pass.emit(Instruction::Handler {
                dst: error,
                scopes,
                target: pass.current(),
            })?;
            pass.emit(Instruction::Call {
                dst: error,
                callee,
                count: 0,
            })?;
            let success = pass.emit(Instruction::Jump {
                target: pass.current(),
            })?;
            pass.patch(handler, pass.current())?;
            pass.load(test, Constant::Boolean(true))?;
            pass.emit(Instruction::Binary {
                dst: test,
                op: BinaryOp::StrictEqual,
                left: tag,
                right: test,
            })?;
            let first_error = pass.emit(Instruction::Branch {
                test,
                when: Condition::Falsy,
                target: pass.current(),
            })?;
            pass.emit(Instruction::SuppressedError {
                dst: error,
                error,
                suppressed: dst,
            })?;
            pass.patch(first_error, pass.current())?;
            pass.emit(Instruction::Move { dst, src: error })?;
            pass.load(tag, Constant::Boolean(true))?;
            pass.patch(success, pass.current())?;
            pass.patch(absent, pass.current())?;
        }
        Ok(())
    }
}
