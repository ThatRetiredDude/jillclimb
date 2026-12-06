//! Synchronous iterator lifetime during array destructuring.

#![forbid(unsafe_code)]
#![no_std]

use bytecode::{CodeHost, Condition, Constant, Instruction, Register, Target, UnaryOp};
use lower_core::{Pass, Slot, Task};
use lower_iterator::Protocol;
use policy::Fault;

/// The iterator, its cached next method and its [[Done]] flag stay live
/// below all member references, nested patterns and default expressions.
#[derive(Clone, Copy)]
pub struct Elements {
    iterator: Register,
    done: Register,
    scratch: Register,
    handler: Target,
}

impl Elements {
    pub fn open<H, F>(pass: &mut Pass<'_, H, F>, src: Register) -> Result<Self, Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let iterator = pass.after(src)?;
        let next = pass.after(iterator)?;
        let done = pass.after(next)?;
        let scratch = pass.after(done)?;
        pass.emit(Instruction::Move { dst: iterator, src })?;
        Protocol::new(pass, iterator, scratch)?.open()?;
        pass.load(done, Constant::Boolean(false))?;
        let scopes = pass.scopes()?;
        let handler = pass.emit(Instruction::Handler {
            dst: scratch,
            target: pass.current(),
            scopes,
        })?;
        Ok(Self {
            iterator,
            done,
            scratch,
            handler,
        })
    }

    pub const fn scratch(self) -> Register {
        self.scratch
    }

    /// An elision takes a step without accessing the result's value.
    pub fn step<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        value: Option<Register>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let already_done = self.if_done(pass)?;
        let exhausted = self.advance(pass, value)?;
        if let Some(dst) = value {
            let success = pass.emit(Instruction::Jump {
                target: pass.current(),
            })?;
            pass.patch(already_done, pass.current())?;
            pass.patch(exhausted, pass.current())?;
            pass.load(dst, Constant::Undefined)?;
            pass.patch(success, pass.current())
        } else {
            pass.patch(already_done, pass.current())?;
            pass.patch(exhausted, pass.current())
        }
    }

    /// Collect the remaining values before storing or destructuring the new array.
    pub fn rest<H, F>(self, pass: &mut Pass<'_, H, F>, dst: Register) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        pass.emit(Instruction::NewArray { dst })?;
        let already_done = self.if_done(pass)?;
        let index = pass.after(dst)?;
        let value = pass.after(index)?;
        pass.load(index, Constant::Number(0.0))?;
        let head = pass.current();
        let exhausted = self.advance(pass, Some(value))?;
        pass.emit(Instruction::DefineProperty {
            object: dst,
            key: index,
            value,
        })?;
        pass.emit(Instruction::Unary {
            dst: index,
            src: index,
            op: UnaryOp::Increment,
        })?;
        pass.emit(Instruction::Jump { target: head })?;
        pass.patch(already_done, pass.current())?;
        pass.patch(exhausted, pass.current())
    }

    /// Close a live iterator on either completion. Cleanup itself is
    /// outside the protected region, so it cannot attempt a second close.
    pub fn finish<H, F>(self, pass: &mut Pass<'_, H, F>) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let normal = pass.emit(Instruction::Jump {
            target: pass.current(),
        })?;
        pass.patch(self.handler, pass.current())?;
        let rethrow = self.if_done(pass)?;
        let callee = pass.after(self.scratch)?;
        Protocol::new(pass, self.iterator, callee)?.close_on_throw(self.scratch)?;
        pass.patch(rethrow, pass.current())?;
        pass.emit(Instruction::Throw { src: self.scratch })?;
        pass.patch(normal, pass.current())?;
        let skip = self.if_done(pass)?;
        Protocol::new(pass, self.iterator, self.scratch)?.close()?;
        pass.patch(skip, pass.current())
    }

    /// A generator can return from a yield in the middle of a pattern.
    /// This close runs inside the protected region. Mark the iterator done
    /// first so a throwing return method replaces the pending return once.
    pub fn close_on_return<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        pending: Register,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let skip = self.if_done(pass)?;
        pass.load(self.done, Constant::Boolean(true))?;
        let callee = pass.after(pending)?;
        Protocol::new(pass, self.iterator, callee)?.close()?;
        pass.patch(skip, pass.current())
    }

    // IteratorStep and IteratorStepValue mark the record done even if
    // next or a result getter throws. Only a successful step reopens it.
    fn advance<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        value: Option<Register>,
    ) -> Result<Target, Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let result = value.unwrap_or(self.scratch);
        let callee = pass.after(result)?;
        pass.load(self.done, Constant::Boolean(true))?;
        let mut protocol = Protocol::new(pass, self.iterator, callee)?;
        let exhausted = protocol.advance(result)?;
        if value.is_some() {
            protocol.value(result)?;
        }
        pass.load(self.done, Constant::Boolean(false))?;
        Ok(exhausted)
    }

    fn if_done<H, F>(self, pass: &mut Pass<'_, H, F>) -> Result<Target, Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        pass.emit(Instruction::Branch {
            test: self.done,
            when: Condition::Truthy,
            target: pass.current(),
        })
    }
}
