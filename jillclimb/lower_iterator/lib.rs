//! Synchronous iterator protocol expressed in ordinary guest calls.

#![forbid(unsafe_code)]
#![no_std]

use bytecode::{CodeHost, Condition, Instruction, Register, Target};
use lower_core::{Pass, Slot, Task};
use policy::Fault;

/// The iterator and its cached next method occupy two consecutive registers.
/// The caller can keep additional live state below the two call temporaries.
pub struct Protocol<'p, 'a, H: CodeHost, F: Slot<Task>> {
    pass: &'p mut Pass<'a, H, F>,
    iterator: Register,
    next: Register,
    callee: Register,
    receiver: Register,
}

impl<'p, 'a, H: CodeHost, F: Slot<Task>> Protocol<'p, 'a, H, F> {
    pub fn new(
        pass: &'p mut Pass<'a, H, F>,
        iterator: Register,
        callee: Register,
    ) -> Result<Self, Fault<H::Error>> {
        let next = pass.after(iterator)?;
        if callee.0 <= next.0 {
            return Err(Fault::InvalidState);
        }
        let receiver = pass.after(callee)?;
        Ok(Self {
            pass,
            iterator,
            next,
            callee,
            receiver,
        })
    }

    /// Replace the iterable with its iterator and retrieve the next method once.
    pub fn open(&mut self) -> Result<(), Fault<H::Error>> {
        self.pass
            .emit(Instruction::IteratorKey { dst: self.callee })?;
        self.pass.emit(Instruction::GetProperty {
            dst: self.callee,
            object: self.iterator,
            key: self.callee,
        })?;
        self.call(self.iterator)?;
        self.pass
            .emit(Instruction::RequireObject { src: self.iterator })?;
        self.get(self.next, self.iterator, "next")
    }

    /// Leave an iterator result in `result`. Patch the returned branch to
    /// the exhaustion path, which must skip reading the value and closing.
    pub fn advance(&mut self, result: Register) -> Result<Target, Fault<H::Error>> {
        if result.0 <= self.next.0 || result.0 >= self.callee.0 {
            return Err(Fault::InvalidState);
        }
        self.pass.emit(Instruction::Move {
            dst: self.callee,
            src: self.next,
        })?;
        self.call(result)?;
        self.pass.emit(Instruction::RequireObject { src: result })?;
        self.get(self.callee, result, "done")?;
        self.pass.emit(Instruction::Branch {
            test: self.callee,
            when: Condition::Truthy,
            target: self.pass.current(),
        })
    }

    /// Read the value separately so elisions need not invoke its getter.
    pub fn value(&mut self, result: Register) -> Result<(), Fault<H::Error>> {
        self.get(result, result, "value")
    }

    /// Close after a break, continue out of the loop, or return.
    pub fn close(&mut self) -> Result<(), Fault<H::Error>> {
        self.return_call(true)
    }

    /// A pending throw wins over a guest exception from retrieving or calling
    /// return. Host faults and quota exhaustion bypass these guest handlers.
    pub fn close_on_throw(&mut self, thrown: Register) -> Result<(), Fault<H::Error>> {
        let scopes = self.pass.scopes()?;
        let handler = self.pass.emit(Instruction::Handler {
            dst: self.callee,
            target: self.pass.current(),
            scopes,
        })?;
        self.return_call(false)?;
        self.pass.patch(handler, self.pass.current())?;
        self.pass.emit(Instruction::Throw { src: thrown })?;
        Ok(())
    }

    fn return_call(&mut self, check_result: bool) -> Result<(), Fault<H::Error>> {
        self.get(self.callee, self.iterator, "return")?;
        let absent = self.pass.emit(Instruction::Branch {
            test: self.callee,
            when: Condition::Nullish,
            target: self.pass.current(),
        })?;
        self.call(self.callee)?;
        if check_result {
            self.pass
                .emit(Instruction::RequireObject { src: self.callee })?;
        }
        self.pass.patch(absent, self.pass.current())
    }

    fn call(&mut self, dst: Register) -> Result<(), Fault<H::Error>> {
        self.pass.emit(Instruction::Move {
            dst: self.receiver,
            src: self.iterator,
        })?;
        self.pass.emit(Instruction::Call {
            dst,
            callee: self.callee,
            count: 0,
        })?;
        Ok(())
    }

    fn get(&mut self, dst: Register, object: Register, name: &str) -> Result<(), Fault<H::Error>> {
        let constant = self.pass.string(name.encode_utf16())?;
        self.pass.emit(Instruction::LoadConstant {
            dst: self.callee,
            constant,
        })?;
        self.pass.emit(Instruction::GetProperty {
            dst,
            object,
            key: self.callee,
        })?;
        Ok(())
    }
}
