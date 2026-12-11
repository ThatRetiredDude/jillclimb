//! Synchronous iterator lifetime during array destructuring.

#![no_std]

use core::convert::Infallible;

use jillclimb_lower_core::{
    Condition, Constant, Emitter, Forward, Handler, Instruction, Pass, Pending, Register, Slot,
    Task, UnaryOp,
};
use jillclimb_lower_iterator::Protocol;
use jillclimb_policy::Fault;

/// The iterator, its cached next method and its [[Done]] flag stay live
/// below all member references, nested patterns and default expressions.
#[derive(Clone, Copy)]
pub struct Elements {
    iterator: Register,
    done: Register,
    handler: Handler,
    start: u32,
    end: u32,
}

impl Elements {
    pub fn open<W, F>(
        pass: &mut Pass<'_, W, F>,
        src: Register,
        start: u32,
        end: u32,
    ) -> Result<Self, Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let iterator = pass.after(src)?;
        let next = pass.after(iterator)?;
        let done = pass.after(next)?;
        let scratch = pass.after(done)?;
        pass.emit(Instruction::Move { dst: iterator, src })?;
        Protocol::new(pass, iterator, scratch)?.pattern().open()?;
        pass.load(done, Constant::Boolean(false))?;
        let scopes = pass.scopes()?;
        let handler = pass.handler(scratch, scopes)?;
        Ok(Self {
            iterator,
            done,
            handler,
            start,
            end,
        })
    }

    pub const fn scratch(self) -> Register {
        self.handler.dst()
    }

    /// An elision takes a step without accessing the result's value.
    pub fn step<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        value: Option<Register>,
    ) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let already_done = self.if_done(pass)?;
        let exhausted = self.advance(pass, value)?;
        if let Some(dst) = value {
            let success = pass.forward(Forward::Jump)?;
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
    pub fn rest<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        dst: Register,
    ) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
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
    pub fn finish<W, F>(self, pass: &mut Pass<'_, W, F>) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let normal = pass.forward(Forward::Jump)?;
        pass.patch(self.handler, pass.current())?;
        let rethrow = self.if_done(pass)?;
        let callee = pass.after(self.scratch())?;
        Protocol::new(pass, self.iterator, callee)?.close_on_throw(self.scratch())?;
        pass.patch(rethrow, pass.current())?;
        pass.emit(Instruction::Throw {
            src: self.scratch(),
        })?;
        pass.patch(normal, pass.current())?;
        let skip = self.if_done(pass)?;
        Protocol::new(pass, self.iterator, self.scratch())?
            .pattern()
            .close()?;
        pass.patch(skip, pass.current())
    }

    /// A generator can return from a yield in the middle of a pattern.
    /// This close runs inside the protected region. Mark the iterator done
    /// first so a throwing return method replaces the pending return once.
    pub fn close_on_return<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        pending: Register,
    ) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let skip = self.if_done(pass)?;
        pass.load(self.done, Constant::Boolean(true))?;
        let callee = pass.after(pending)?;
        Protocol::new(pass, self.iterator, callee)?
            .pattern()
            .close()?;
        pass.patch(skip, pass.current())
    }

    // IteratorStep and IteratorStepValue mark the record done even if
    // next or a result getter throws. Only a successful step reopens it.
    fn advance<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        value: Option<Register>,
    ) -> Result<Pending, Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let result = value.unwrap_or_else(|| self.scratch());
        let callee = pass.after(result)?;
        pass.load(self.done, Constant::Boolean(true))?;
        // Empty patterns acquire and close without checking next. After
        // this point a failed step must not close the iterator again.
        let src = pass.after(self.iterator)?;
        pass.emit(Instruction::PatternNext {
            src,
            start: self.start,
            end: self.end,
        })?;
        let mut protocol = Protocol::new(pass, self.iterator, callee)?.pattern();
        let exhausted = protocol.advance(result)?;
        if value.is_some() {
            protocol.value(result)?;
        }
        pass.load(self.done, Constant::Boolean(false))?;
        Ok(exhausted)
    }

    fn if_done<W, F>(self, pass: &mut Pass<'_, W, F>) -> Result<Pending, Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        pass.forward(Forward::Branch {
            test: self.done,
            when: Condition::Truthy,
        })
    }
}
